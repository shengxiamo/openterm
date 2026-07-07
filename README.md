# OpenTerm

[![Rust](https://img.shields.io/badge/rust-2021%20edition-orange.svg)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

基于 Rust 构建的原生持久化 PTY（伪终端）框架，专为 LLM Agent 与交互式终端程序的深度集成而设计。

> 解决现有 LLM CLI 工具「无状态、无 TTY、无法交互」的问题，支持 GDB 调试、Python REPL、长驻进程监控等高阶场景。

---

## 架构

```
openterm/
├── src/
│   ├── main.rs          # 异步 REPL 入口、信号处理、指令分发、LLM 推理循环
│   ├── config.rs        # 环境变量 → 全局配置
│   ├── pty/
│   │   ├── session.rs   # PTY 会话封装 (forkpty, 信号转发, resize, 快照)
│   │   └── pool.rs      # 会话池管理 (Arc<RwLock<HashMap>>)
│   ├── context/
│   │   ├── sanitizer.rs # ANSI 转义码状态机清洗器
│   │   └── window.rs    # 字节级滑动窗口截断
│   └── llm/
│       ├── client.rs    # OpenAI Chat+Tools 协议客户端 (reqwest)
│       ├── prompt.rs    # 系统 Prompt + Python/GDB 场景 Prompt
│       └── tools.rs     # 5 个 Function Call 工具定义与调度
```

## 快速开始

### 1. 编译

```bash
cargo build --release
```

### 2. 配置

```bash
cp .env.example .env
```

编辑 `.env`：

```env
OPENAI_API_KEY=sk-your-key-here
OPENAI_BASE_URL=https://api.openai.com/v1    # OpenAI 兼容 API 地址
OPENAI_MODEL=gpt-4o                           # 模型名称
MAX_CONTEXT_BYTES=32000                       # 终端快照最大字节数
LLM_TIMEOUT_SECS=60                           # LLM 请求超时 (秒)
MAX_TOOL_CALLS=25                             # 最大工具调用次数
DEFAULT_SHELL=/bin/bash                       # 默认 Shell
```

### 3. 启动

```bash
cargo run --release
```

```
╔══════════════════════════════════════════╗
║         OpenTerm v0.1.0 (MVP)            ║
║  Type #help for commands                 ║
║  Type #ai <query> for LLM assistance     ║
╚══════════════════════════════════════════╝

[default]>
```

## 使用指南

### REPL 命令

| 命令 | 说明 |
|------|------|
| `#ai <query>` | 调用 LLM 处理复杂任务 |
| `#new <sid> <cmd>` | 创建新会话 (如 `#new py python3`) |
| `#switch <sid>` | 切换活跃会话 |
| `#list` | 列出所有会话 (`*` = 当前活跃) |
| `#kill <sid>` | 终止会话 |
| `#help` / `#?` | 显示帮助 |
| `#quit` / `#exit` | 退出 |
| **直接输入** | 透传到当前活跃会话 |

### 使用场景

**基础终端透传**（无需 LLM）：

```bash
ls -la
cat README.md
python3 -c "print(1+1)"
```

**LLM 辅助任务**：

```bash
#ai 用 python 计算斐波那契数列第 10 项
```

**Python REPL 交互**：

```bash
#new py python3
#switch py
#ai 帮我写一个快速排序函数并测试
```

**GDB 调试**：

```bash
#new gdb gdb ./my_program
#switch gdb
#ai 在 main 函数设置断点，运行，崩溃后分析栈帧
```

**多会话管理**：

```bash
#list                # 查看所有会话
#switch default      # 切回默认 shell
#kill gdb            # 关闭 GDB 会话
```

## 核心特性

### PTY 层
- **原生伪终端**：基于 `forkpty` 创建真正的 PTY，子进程感知 TTY 环境
- **信号转发**：Ctrl+C → SIGINT 精准传递给 PTY 内进程
- **窗口同步**：终端 resize 自动通过 `TIOCSWINSZ` 同步到子进程
- **优雅退出**：SIGTERM → 等待 2s → SIGKILL + waitpid，零僵尸进程
- **异步非阻塞读取**：每会话独立 tokio 任务持续读取输出，实时回显到 stdout

### 上下文清洗
- **ANSI 清洗器**：状态机过滤 CSI/OSC 转义序列，模拟 `\x08` 行覆盖和 `\r` 回车
- **滑动窗口**：从尾部截断，保留最后 N 字节，加截断标记

### LLM 交互
- **OpenAI Function Calling**：5 个工具 (create_session / write_to_terminal / get_terminal_snapshot / send_sigint / kill_session)
- **双层 Prompt**：BASE_SYSTEM_PROMPT 定义决策逻辑 + SCENE_PROMPTS (SHELL/PYTHON/GDB)
- **防死循环**：硬编码最大工具调用次数限制
- **超时保护**：可配置 LLM 请求超时
- **自动换行**：`write_to_terminal` 自动补 `\n`，写完后等待 300ms 积累输出

## 依赖

| 库 | 用途 |
|----|------|
| [tokio](https://tokio.rs/) | 异步运行时 |
| [nix](https://crates.io/crates/nix) | POSIX PTY、信号、ioctl |
| [reqwest](https://crates.io/crates/reqwest) | HTTP 客户端 (OpenAI API) |
| [serde](https://serde.rs/) | JSON 序列化 |
| [anyhow](https://crates.io/crates/anyhow) | 错误处理 |
| [tracing](https://crates.io/crates/tracing) | 结构化日志 |
| [dotenvy](https://crates.io/crates/dotenvy) | `.env` 加载 |

## 许可

MIT

