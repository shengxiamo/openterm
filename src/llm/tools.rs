use anyhow::Context;
use nix::sys::signal::Signal;
use serde_json::json;

use crate::context::window::ContextWindow;
use crate::llm::client::ToolCall;
use crate::pty::pool::SessionPool;

/// Return the JSON Schema definitions for all five MVP tools.
pub fn get_tool_definitions() -> Vec<serde_json::Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "create_session",
                "description": "Create a new terminal session running the given command (e.g., /bin/bash, python3, gdb).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sid": {
                            "type": "string",
                            "description": "Unique session identifier"
                        },
                        "cmd": {
                            "type": "string",
                            "description": "Command to execute in the new PTY session"
                        }
                    },
                    "required": ["sid", "cmd"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_to_terminal",
                "description": "Write content (usually a command + newline) to a session's stdin.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sid": {
                            "type": "string",
                            "description": "Target session ID"
                        },
                        "content": {
                            "type": "string",
                            "description": "Content to write — include a trailing newline for commands"
                        }
                    },
                    "required": ["sid", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_terminal_snapshot",
                "description": "Get a cleaned, truncated view of a session's terminal output. ANSI escape codes are stripped.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sid": {
                            "type": "string",
                            "description": "Target session ID"
                        }
                    },
                    "required": ["sid"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "send_sigint",
                "description": "Send SIGINT (Ctrl+C) to a session — useful for stopping a running program inside a debugger or shell.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sid": {
                            "type": "string",
                            "description": "Target session ID"
                        }
                    },
                    "required": ["sid"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "kill_session",
                "description": "Permanently terminate a terminal session.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sid": {
                            "type": "string",
                            "description": "Session ID to kill"
                        }
                    },
                    "required": ["sid"]
                }
            }
        }),
    ]
}

/// Execute a single tool call and return the result string.
pub async fn execute_tool(
    pool: &SessionPool,
    max_context_bytes: usize,
    call: &ToolCall,
) -> anyhow::Result<String> {
    let args: serde_json::Value =
        serde_json::from_str(&call.arguments).context("failed to parse tool arguments")?;

    match call.name.as_str() {
        "create_session" => {
            let sid = args["sid"]
                .as_str()
                .context("missing 'sid'")?;
            let cmd = args["cmd"]
                .as_str()
                .context("missing 'cmd'")?;

            let (cols, rows) = get_terminal_size();
            match pool.create(sid, cmd, cols, rows).await {
                Ok(()) => Ok(format!("Session '{}' created successfully running: {}", sid, cmd)),
                Err(e) => Ok(format!("Failed to create session '{}': {}", sid, e)),
            }
        }

        "write_to_terminal" => {
            let sid = args["sid"]
                .as_str()
                .context("missing 'sid'")?;
            let mut content = args["content"]
                .as_str()
                .context("missing 'content'")?
                .to_string();

            // Auto-append newline if the content doesn't end with one.
            // Prevents commands from hanging in REPLs (python, gdb, etc.).
            if !content.ends_with('\n') {
                content.push('\n');
            }

            match pool.get(sid).await {
                Some(session) => match session.write_stdin(content.as_bytes()) {
                    Ok(n) => {
                        // Give the PTY a moment to process the input and
                        // produce output before the next snapshot is taken.
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        Ok(format!(
                            "Wrote {} bytes to session '{}'",
                            n, sid
                        ))
                    }
                    Err(e) => Ok(format!("Write failed: {}", e)),
                },
                None => Ok(format!("Session '{}' not found", sid)),
            }
        }

        "get_terminal_snapshot" => {
            let sid = args["sid"]
                .as_str()
                .context("missing 'sid'")?;

            match pool.get(sid).await {
                Some(session) => {
                    let window = ContextWindow::new(max_context_bytes);
                    let snapshot = session.get_snapshot(&window);
                    Ok(snapshot)
                }
                None => Ok(format!("Session '{}' not found", sid)),
            }
        }

        "send_sigint" => {
            let sid = args["sid"]
                .as_str()
                .context("missing 'sid'")?;

            match pool.get(sid).await {
                Some(session) => match session.send_signal(Signal::SIGINT) {
                    Ok(()) => Ok(format!("SIGINT sent to session '{}'", sid)),
                    Err(e) => Ok(format!("Failed to send SIGINT: {}", e)),
                },
                None => Ok(format!("Session '{}' not found", sid)),
            }
        }

        "kill_session" => {
            let sid = args["sid"]
                .as_str()
                .context("missing 'sid'")?;

            if pool.remove(sid).await {
                Ok(format!("Session '{}' terminated", sid))
            } else {
                Ok(format!("Session '{}' not found", sid))
            }
        }

        other => Ok(format!("Unknown tool: {}", other)),
    }
}

/// Get the current terminal window size via TIOCGWINSZ on stdout.
fn get_terminal_size() -> (u16, u16) {
    let mut winsize = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };

    unsafe {
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut winsize) == 0 {
            (winsize.ws_col, winsize.ws_row)
        } else {
            (80, 24) // fallback defaults
        }
    }
}
