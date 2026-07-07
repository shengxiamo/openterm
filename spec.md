# OpenTerm Specification (v1.0 - MVP)

## 1. 执行摘要 (Executive Summary)
**OpenTerm** 是一个基于 Rust 构建的原生持久化 PTY（伪终端）框架，专为 LLM Agent 与复杂交互式终端程序的深度集成而设计。
本项目旨在解决现有 LLM CLI 工具“无状态、无 TTY、无法交互”的致命缺陷，为 GDB 调试、Python REPL、长驻进程监控等**特定高阶场景**提供比传统批处理更优的交互底座。MVP 阶段聚焦于核心 PTY 生命周期管理、ANSI 上下文清洗与标准 OpenAI Function Call 链路的打通。

## 2. 设计哲学与核心原则 (Design Principles)
1. **透传优先，交互增强 (Passthrough First, Interaction Enhanced)**：默认情况下，OpenTerm 是一个极简的终端透传器。Agent 面对简单场景（如 `ls`, `cat`）应直接下发命令并读取输出；仅在需要状态驻留（如 `python3`, `gdb`）时，才启用完整的 LLM 交互推理链路。
2. **状态即上下文 (State as Context)**：终端的持久化状态（目录、变量、断点）是核心资产。LLM 通过“终端快照”感知状态，而非通过隐式的 API 查询。
3. **极简控制面 (Minimal Control Plane)**：拒绝复杂的 TUI 和状态机。用户与 AI 的切换仅通过单一前缀（`#ai`）实现，保持心智负担最低。
4. **安全与资源隔离 (Safety & Resource Isolation)**：所有子进程必须被严格追踪，确保主程序退出时资源 100% 回收，杜绝僵尸进程。

## 3. MVP 范围界定 (MVP Scope)

| 维度 | 必须实现 (In-Scope) | 明确禁止 (Out-of-Scope for MVP) |
| :--- | :--- | :--- |
| **终端管理** | 原生 PTY 创建、多会话池、SIGINT 转发、窗口大小同步 | 复杂权限沙箱 (seccomp/landlock)、非 Linux 平台支持 |
| **上下文处理** | ANSI 转义码清洗、基于字节长度的滑动窗口截断 | 语义级日志过滤、多轮对话历史持久化到磁盘 |
| **LLM 交互** | 标准 OpenAI Chat+Tools 协议、基础/场景双层 Prompt | 自动代码分析、流式打字机效果输出、MCP 协议 |
| **用户界面** | 纯 CLI REPL、`#ai` 前缀触发、基础 `#` 管理指令 | TUI 图形分屏 (ratatui)、鼠标支持、富文本渲染 |

## 4. 核心架构与模块规范 (Module Specifications)

### 4.1 目录结构 (Directory Layout)
```text
openterm/
├── Cargo.toml
├── .env.example
├── spec.md
├── README.md
└── src/
    ├── main.rs          # 异步运行时入口、REPL 事件循环、指令分发
    ├── config.rs        # 环境变量加载与全局配置单例
    ├── pty/
    │   ├── mod.rs
    │   ├── session.rs   # 核心：单 PTY 会话封装 (基于 nix::pty)
    │   └── pool.rs      # 核心：会话池管理 (Arc<RwLock<HashMap>>)
    ├── context/
    │   ├── mod.rs
    │   ├── sanitizer.rs # ANSI 转义码状态机清洗器
    │   └── window.rs    # 滑动窗口截断策略
    └── llm/
        ├── mod.rs
        ├── client.rs    # reqwest 异步 HTTP 客户端封装
        ├── prompt.rs    # 提示词常量与上下文组装器
        └── tools.rs     # Function Call JSON Schema 定义与反序列化
```

### 4.2 PTY 层 (`src/pty`)
**核心挑战**：处理 POSIX 伪终端的底层细节，确保异步 IO 与信号的正确传递。

*   **`PtySession` (session.rs)**
    ```rust
    // 核心接口定义
    pub struct PtySession {
        id: String,
        master_fd: RawFd,
        child_pid: Pid,
        output_buffer: Arc<Mutex<Vec<u8>>>, // 原始输出缓存
    }

    impl PtySession {
        pub fn spawn(id: &str, cmd: &[&str], cols: u16, rows: u16) -> Result<Self>;
        pub async fn read_async(&self, buf: &mut [u8]) -> Result<usize>; // 异步读取
        pub fn write_stdin(&self, data: &[u8]) -> Result<()>;
        pub fn send_signal(&self, sig: Signal) -> Result<()>; // 转发 SIGINT 等
        pub fn resize(&self, cols: u16, rows: u16) -> Result<()>; // 处理 SIGWINCH
        pub fn terminate(&self) -> Result<()>; // kill + waitpid
    }
    ```
*   **`SessionPool` (pool.rs)**
    使用 `tokio::sync::RwLock` 管理多个 `PtySession`。提供 `create`, `get`, `remove`, `list` 方法。

### 4.3 上下文清洗层 (`src/context`)
**核心挑战**：终端输出包含大量不可见字符，直接投喂 LLM 会浪费 Token 并引发幻觉。

*   **`Sanitizer` (sanitizer.rs)**
    实现一个基于状态机的 VT100/ANSI 解析器。
    *   过滤所有 CSI (Control Sequence Introducer) 序列（如 `\x1b[...m` 颜色，`\x1b[...H` 光标）。
    *   处理退格键 (`\x08`) 和回车符 (`\r`)，在内存中模拟简单的行覆盖，还原人类可读的最终文本状态。
*   **`ContextWindow` (window.rs)**
    ```rust
    pub struct ContextWindow {
        max_bytes: usize,
    }
    impl ContextWindow {
        // 从尾部向前截取，确保不超过 max_bytes，并在截断处添加 "[... older output truncated ...]" 标记
        pub fn truncate(&self, raw_text: &str) -> String; 
    }
    ```

### 4.4 LLM 交互层 (`src/llm`)
**核心挑战**：标准化提示词，让 LLM 理解“何时该批处理，何时该交互”。

*   **提示词工程 (`prompt.rs`)**
    *   **BASE_SYSTEM_PROMPT**: 定义 OpenTerm 的身份、工具能力边界、以及**批处理与交互处理的决策逻辑**。
        > *关键补充规则*：“对于简单的文件操作或状态查询（如 ls, cat, pwd），请直接使用 TerminalWrite 下发命令，等待输出即可，无需过度分析。仅当进入交互式环境（python, gdb, node）或遇到需要多步状态维持的复杂任务时，才使用 GetTerminalSnapshot 获取上下文并进行多轮推理。”
    *   **SCENE_PROMPTS**: 提供 `SHELL`, `PYTHON_REPL`, `GDB_DEBUG` 等场景的追加 Prompt。
*   **工具定义 (`tools.rs`)**
    严格遵循 OpenAI JSON Schema。MVP 仅需 5 个工具：
    1.  `create_session(sid, cmd)`
    2.  `write_to_terminal(sid, content)`
    3.  `get_terminal_snapshot(sid)` -> 返回清洗并截断后的文本
    4.  `send_sigint(sid)`
    5.  `kill_session(sid)`

### 4.5 主入口与 REPL (`src/main.rs`)
**核心挑战**：协调用户输入、PTY 异步输出、LLM 阻塞请求三者之间的并发。

*   **并发模型设计**：
    1.  **Main Task (REPL)**：阻塞读取 `stdin`。
        *   若以 `#ai` 开头：挂起 stdin 读取，触发 LLM 推理链路，打印结果，恢复 stdin。
        *   若以 `#new`, `#switch` 等开头：执行本地会话管理。
        *   否则：直接调用 `default_session.write_stdin()`。
    2.  **PTY Reader Task (Per Session)**：每个 Session 启动时 spawn 一个 tokio task，持续 `read_async`，将数据追加到 `output_buffer`，并同时 `tokio::io::stdout().write_all()` 实时打印给用户。
    3.  **LLM Task**：在 `#ai` 触发时运行，构建 Context -> 请求 API -> 解析 Tool Calls -> 执行 Tool -> 循环直到 LLM 返回最终文本。

## 5. 错误处理与资源管理 (Error & Resource Management)

1.  **统一错误类型**：全项目使用 `anyhow::Result<T>`。在底层 PTY 操作时，使用 `nix::Error` 并转换为 `anyhow::Error` 附带上下文（如 `context("Failed to forkpty")`）。
2.  **优雅退出 (Graceful Shutdown)**：
    *   捕获 `SIGTERM` 和 `SIGINT` (针对主程序)。
    *   触发 `SessionPool::terminate_all()`，向所有子进程发送 `SIGTERM`，等待 2 秒后发送 `SIGKILL`。
    *   确保所有 `master_fd` 被正确 `close`。
3.  **防阻塞机制**：LLM 请求必须设置超时（如 60s）。PTY 写入如果发生阻塞（如子进程挂起），需设置写入超时或分片写入。

## 6. 验收标准 (Acceptance Criteria)
### 6.1 编译与规范
cargo build --release 零警告 (Zero Warnings)。
cargo clippy 零警告。
严格遵循 Cargo.toml 中的依赖版本，不引入额外未声明依赖。
### 6.2 核心功能 (Functional)
基础终端与透传
持久化验证：启动 python3，定义变量 a=1，退出 OpenTerm 前不关闭，重启 OpenTerm（或切换会话再切回），print(a) 依然输出 1。
透传验证：直接输入 ls -la，终端实时、彩色、带格式输出，无延迟，无 ANSI 乱码。
资源回收验证：在 OpenTerm 中启动 5 个 sleep 1000 会话，直接 Ctrl+C 杀掉 OpenTerm 主进程。使用 ps -ef | grep sleep 验证无僵尸/残留进程。
上下文与 AI 链路
上下文清洗验证：运行 htop 或 vim 后退出，调用 get_terminal_snapshot，返回的文本中不包含 \x1b[... 等控制符，且长度被成功截断在 MAX_CONTEXT_BYTES 以内。
AI 链路验证：输入 #ai 帮我写个死循环，LLM 调用 write_to_terminal 写入代码，终端开始狂刷输出。输入 #ai 停止它，LLM 调用 send_sigint，终端停止输出。
GDB 深度调试验证（核心高阶场景）
GDB 驻留与多步交互：
手动输入 gdb ./test_app 启动调试器。
依次输入 b main (设断点)、r (运行)、n (单步)、info reg (查寄存器)。
验收点：GDB 会话全程保持，变量和断点状态不丢失，无需每次重新加载二进制。
GDB 信号转发验证：
在 GDB 中运行一个死循环程序 (r)。
在 OpenTerm 中按下 Ctrl+C。
验收点：SIGINT 必须精准传递给 GDB 内部运行的目标程序（使其暂停并返回 GDB 提示符 (gdb)），绝对不能导致 GDB 退出，也不能导致 OpenTerm 主进程退出。
AI 辅助崩溃分析验证：
运行一个会触发段错误 (Segmentation fault) 的程序。
输入 #ai 程序崩溃了，帮我分析原因并查看崩溃时的栈帧。
验收点：LLM 能够自动调用 get_terminal_snapshot 获取包含 (gdb) 提示符和崩溃日志的干净文本，准确识别出段错误，并自动调用 write_to_terminal 下发 bt (backtrace) 或 info frame 命令，最终向用户输出准确的崩溃原因分析。
### 6.3 代码规范与架构 (Architecture & Code Quality)
PTY 异步非阻塞：PTY 的读取必须使用 tokio::io::unix::AsyncFd 或类似机制包装，严禁在 tokio runtime 中直接阻塞读取 master fd。
状态隔离：SessionPool 必须使用 tokio::sync::RwLock 或 Mutex 保护，多会话并发读写时不得出现 Panic 或数据竞争。
防死循环机制：LLM 工具调用链路必须硬编码最大调用次数限制（如 Max 10 次），防止 LLM 陷入“调用工具 -> 获取快照 -> 再次调用”的死循环。
提示词集中管理：所有 Prompt 字符串必须且只能定义在 src/llm/prompt.rs 中，禁止在业务逻辑中硬编码散落的提示词。

## 7. 未来演进预留 (Future Work - Post-MVP)
*以下功能在 MVP 中**绝对不实现**，但架构设计需为其预留扩展点：*
1.  **隐式状态感知**：增加 `get_cwd()`, `get_env()` 等无需解析终端输出的底层状态查询工具。
2.  **安全沙箱**：集成 `landlock` 限制 PTY 内进程的文件系统访问权限。
3.  **多模态/富文本**：支持终端输出的截图或结构化 JSON 解析。
4.  **会话快照导出**：将 PTY 的原始输出流（包含 ANSI）保存为 `.cast` (asciinema) 格式以供回放。

***