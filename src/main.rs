mod config;
mod context;
mod llm;
mod pty;

use std::io::Write;

use anyhow::Context;
use nix::sys::signal::Signal;
use tokio::io::AsyncBufReadExt;
use tokio::signal::unix::{signal, SignalKind};

use config::Config;
use context::window::ContextWindow;
use llm::{
    client::{ChatMessage, LlmClient, LlmResponse},
    prompt::BASE_SYSTEM_PROMPT,
    tools,
};
use pty::pool::SessionPool;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    // Load configuration
    let config = Config::from_env().context("failed to load configuration")?;
    tracing::info!("OpenTerm starting — model: {}", config.openai_model);

    // Create session pool
    let pool = SessionPool::new();

    // Create default shell session
    let (cols, rows) = get_terminal_size();
    pool.create("default", &config.default_shell, cols, rows)
        .await
        .context("failed to create default shell session")?;
    tracing::info!("Default shell session created");

    // Create LLM client
    let llm_client = LlmClient::new(&config);

    // Set up signal handlers
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigwinch = signal(SignalKind::window_change())?;

    // Set up stdin line reader
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();

    // Print welcome banner
    println!("╔══════════════════════════════════════════╗");
    println!("║         OpenTerm v0.1.0 (MVP)            ║");
    println!("║  Type #help for commands                 ║");
    println!("║  Type #ai <query> for LLM assistance     ║");
    println!("╚══════════════════════════════════════════╝");
    println!();

    print_prompt(&pool).await;

    // === Main REPL loop ===
    loop {
        tokio::select! {
            // --- stdin line ---
            result = lines.next_line() => {
                match result {
                    Ok(Some(line)) => {
                        if let Err(e) = handle_line(
                            &pool,
                            &llm_client,
                            &config,
                            &line,
                        ).await {
                            eprintln!("Error: {e}");
                        }
                        print_prompt(&pool).await;
                    }
                    Ok(None) => {
                        // EOF
                        tracing::info!("stdin closed, shutting down");
                        break;
                    }
                    Err(e) => {
                        tracing::error!("stdin read error: {e}");
                        break;
                    }
                }
            }

            // --- SIGINT: forward to active session ---
            _ = sigint.recv() => {
                if let Some(session) = pool.get_active().await {
                    tracing::info!("Forwarding SIGINT to active session");
                    let _ = session.send_signal(Signal::SIGINT);
                }
            }

            // --- SIGTERM: graceful shutdown ---
            _ = sigterm.recv() => {
                tracing::info!("Received SIGTERM, shutting down...");
                shutdown(&pool).await;
                break;
            }

            // --- SIGWINCH: resize active session ---
            _ = sigwinch.recv() => {
                let (cols, rows) = get_terminal_size();
                if let Some(session) = pool.get_active().await {
                    let _ = session.resize(cols, rows);
                    tracing::debug!("Resized to {}x{}", cols, rows);
                }
            }
        }
    }

    shutdown(&pool).await;
    println!("\nGoodbye.");
    Ok(())
}

/// Dispatch a single REPL line.
async fn handle_line(
    pool: &SessionPool,
    llm: &LlmClient,
    config: &Config,
    line: &str,
) -> anyhow::Result<()> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    // --- Management commands ---
    if trimmed == "#quit" || trimmed == "#exit" {
        shutdown(pool).await;
        println!("Goodbye.");
        std::process::exit(0);
    }

    if trimmed == "#list" {
        let sessions = pool.list().await;
        if sessions.is_empty() {
            println!("  (no sessions)");
        } else {
            for (id, cmd, is_active) in &sessions {
                let marker = if *is_active { "*" } else { " " };
                println!("  {marker} {id}  ({cmd})");
            }
        }
        return Ok(());
    }

    if trimmed == "#help" || trimmed == "#?" {
        print_help();
        return Ok(());
    }

    if let Some(rest) = trimmed.strip_prefix("#new ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        if parts.len() < 2 {
            println!("Usage: #new <sid> <cmd>");
            return Ok(());
        }
        let sid = parts[0];
        let cmd = parts[1];
        let (cols, rows) = get_terminal_size();
        match pool.create(sid, cmd, cols, rows).await {
            Ok(()) => println!("Session '{sid}' created: {cmd}"),
            Err(e) => println!("Failed to create session: {e}"),
        }
        return Ok(());
    }

    if let Some(sid) = trimmed.strip_prefix("#switch ") {
        let sid = sid.trim();
        if pool.set_active(sid).await {
            println!("Switched to session '{sid}'.");
        } else {
            println!("Session '{sid}' not found.");
        }
        return Ok(());
    }

    if let Some(sid) = trimmed.strip_prefix("#kill ") {
        let sid = sid.trim();
        if pool.remove(sid).await {
            println!("Session '{sid}' killed.");
        } else {
            println!("Session '{sid}' not found.");
        }
        return Ok(());
    }

    // --- AI mode ---
    if let Some(query) = trimmed.strip_prefix("#ai ") {
        run_llm_reasoning(pool, llm, config, query.trim()).await?;
        return Ok(());
    }

    if trimmed == "#ai" {
        println!("Usage: #ai <your question or request>");
        return Ok(());
    }

    // --- Passthrough: send to active session ---
    if let Some(session) = pool.get_active().await {
        let to_send = format!("{line}\n");
        session
            .write_stdin(to_send.as_bytes())
            .context("failed to write to active session")?;
    } else {
        println!("No active session. Create one with: #new <name> <cmd>");
    }

    Ok(())
}

/// Run the LLM reasoning loop: build context → send to API → execute tool calls → repeat.
async fn run_llm_reasoning(
    pool: &SessionPool,
    llm: &LlmClient,
    config: &Config,
    query: &str,
) -> anyhow::Result<()> {
    let active_id = pool
        .active_id()
        .await
        .unwrap_or_else(|| "default".to_string());

    // Build initial snapshot
    let snapshot = if let Some(session) = pool.get(&active_id).await {
        let window = ContextWindow::new(config.max_context_bytes);
        session.get_snapshot(&window)
    } else {
        "(no active session)".to_string()
    };

    // Build message history
    let mut messages = vec![
        ChatMessage::system(BASE_SYSTEM_PROMPT),
        ChatMessage::user(format!(
            "{query}\n\n--- Current terminal snapshot (session: {active_id}) ---\n{snapshot}\n--- end snapshot ---"
        )),
    ];

    let tool_defs = tools::get_tool_definitions();

    for iteration in 0..config.max_tool_calls {
        match llm
            .chat(&messages, &tool_defs, config.llm_timeout_secs)
            .await
        {
            Ok(LlmResponse::Text(text)) => {
                println!("\n🤖 {text}\n");
                return Ok(());
            }
            Ok(LlmResponse::ToolCalls(tool_calls)) => {
                tracing::info!(
                    iteration = iteration + 1,
                    count = tool_calls.len(),
                    "LLM requested tool calls"
                );

                // Record assistant message with tool calls
                messages.push(ChatMessage::assistant_tool_calls(&tool_calls));

                // Execute each tool call
                for tc in &tool_calls {
                    println!("  🔧 {} …", tc.name);
                    let result = tools::execute_tool(pool, config.max_context_bytes, tc).await?;
                    messages.push(ChatMessage::tool(tc.id.clone(), result));
                }
            }
            Err(e) => {
                eprintln!("LLM error: {e}");
                return Ok(());
            }
        }
    }

    println!("\n⚠️  Maximum tool-call iterations ({}) reached.", config.max_tool_calls);
    Ok(())
}

/// Print the REPL prompt showing the active session.
async fn print_prompt(pool: &SessionPool) {
    let active = pool.active_id().await.unwrap_or_else(|| "?".to_string());
    print!("[{active}]> ");
    let _ = std::io::stdout().flush();
}

/// Print help text.
fn print_help() {
    println!(
        r#"
OpenTerm Commands
─────────────────
  #ai <query>       Ask the LLM to help with a task
  #new <sid> <cmd>  Create a new session (e.g., #new py python3)
  #switch <sid>     Switch active session
  #list             List all sessions (* = active)
  #kill <sid>       Terminate a session
  #quit / #exit     Exit OpenTerm
  #help / #?        Show this help

Passthrough
─────────────────
  Anything not starting with '#' is sent directly to the active
  session's stdin (with a trailing newline appended).
"#
    );
}

/// Get current terminal size via TIOCSWINSZ.
fn get_terminal_size() -> (u16, u16) {
    let mut winsize = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe {
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCSWINSZ, &mut winsize) == 0 {
            (winsize.ws_col, winsize.ws_row)
        } else {
            (80, 24)
        }
    }
}

/// Gracefully shut down all sessions.
async fn shutdown(pool: &SessionPool) {
    tracing::info!("Shutting down all sessions...");
    pool.terminate_all().await;
}
