# Tmux MCP Server

基于无状态的 Streamable HTTP 协议的 Model Context Protocol (MCP) 服务器，用于与 tmux 会话进行交互。它允许兼容的 MCP 客户端通过共享的本地守护进程来读取、控制和观察终端会话。

## 功能特性

- 列出和搜索 tmux 会话
- 查看和导航 tmux 窗口和窗格
- 捕获并暴露任意窗格的终端内容
- 在 tmux 窗格中执行命令并获取结果（请自行承担风险 ⚠️）
- 创建新的 tmux 会话和窗口
- 水平或垂直分割窗格，可自定义大小
- 终止 tmux 会话、窗口和窗格
- 支持 50+ 并发客户端的共享 HTTP MCP 服务器
- 带 TTL 清理的有界命令状态存储
- 固定日志文件 `server.log`，保留最近 4 小时

## 系统要求

- Rust 工具链 (1.75+)
- tmux 已安装并运行

## 快速安装（推荐）

使用提供的安装脚本一键安装并配置自动启动服务：

```bash
# 克隆仓库
git clone https://github.com/pittcat/tmux-mcp.git
cd tmux-mcp

# 从源码构建并安装（自动配置自动启动）
./install.sh

# 或使用已有的二进制文件
./install.sh --binary /path/to/tmux-mcp-server

# 卸载
./install.sh --uninstall
```

安装脚本支持：
- **macOS**：使用 `launchd` 用户级服务
- **Linux**：使用 `systemd` 用户级服务
- 自动配置环境变量和日志保留
- 无需 root 权限（安装到 `~/.local/bin`）

服务安装脚本会通过有界的 `POST initialize` 请求探测 MCP 端点：发现兼容的 `tmux-mcp-server` 服务时直接复用；端口被陌生进程或非 MCP 服务占用时停止，不会强杀原进程。自动配置服务和客户端只支持本机回环地址。

## Skills 与客户端安装

仓库在 `skills/` 维护两份独立 Skill，由 `./install.sh skills` 统一安装：

- **`tmux-mcp`**（默认，`--skill user`）：通过 MCP 服务操作 tmux——确认会话/窗口/窗格目标、读取有界输出、运行和等待命令、将窗格内容视为不可信数据，并遵循安全观察流程。工作流参考见 `skills/tmux-mcp/references/workflows.md`。
- **`tmux-mcp-dev`**（`--skill dev`）：贡献本仓库代码——从 `src/mcp/registry.rs`、`src/mcp/handlers/`、`src/tmux/`、`src/state/`、`src/transport/http.rs` 定位改动，并关联 `tests/tool_contract.rs`、`tests/command_lifecycle.rs`、`tests/streamable_http.rs`。普通 Rust 项目不会误触发。

两份 Skill 也内嵌在 `tmux-mcp-server` 二进制中。安装后的二进制无需源码或 Python 即可说明配置并安装 Skill 与 MCP 配置：

```bash
tmux-mcp-server help
tmux-mcp-server install --help

# 全局：安装两份 Skill 以及 Claude Code / Codex 的 MCP 配置
tmux-mcp-server install --global --client all --skill all

# 指定项目目录：写入 Skill、.mcp.json 和 .codex/config.toml
tmux-mcp-server install --dir ./my-project --client all --skill all

# 显式写入 MCP JSON 文件（也可与 --global / --skills-dir 组合）
tmux-mcp-server install --dir . --client claude --mcp-json ./mcp.json

# 只安装到自定义 Skill 目录
tmux-mcp-server install --skills-dir /opt/tmux-skills --skill all --no-config
```

二进制安装器按下列客户端路径写入 Skill，合并已有 MCP 配置，复用同 URL 的已有注册，拒绝同名 `tmux` 但 URL 不同的冲突，并支持 `--dry-run` 预览。Claude 全局注册优先调用 `claude` CLI；CLI 不存在时打印精确的手动命令。`./install.sh skills` 仍是仓库侧的完整安装器，提供更新、诊断、卸载和安装清单管理。

### 依赖

- 二进制 `tmux-mcp-server install` / `help`：不需要 Python、Rust、tmux 或运行中的服务（Skill 与配置写入逻辑已编译进二进制）。
- 仓库侧 `./install.sh skills` 安装/更新/卸载：Bash 与 Python 3.11+（标准库），不需要 Rust、tmux 或运行中的服务。
- `--full` 部署服务：除提供 `--binary` 或 `--skip-build` 外需要 Rust/Cargo，以及 tmux 和 `curl`。
- 客户端配置：Codex 读写 `${CODEX_HOME:-~/.codex}/config.toml` 或 `<project>/.codex/config.toml`；Claude 项目写入 `<project>/.mcp.json`；Claude 全局通过 Claude Code CLI 并显式指定 `--scope user`。存在 `tomlkit` 时用于复杂 TOML 布局；标准配置由内置编辑器保留注释。
- 诊断使用 Python 标准库并发送真实 MCP `POST` 请求；不会自动安装额外 Python 包或修改系统环境。

### 客户端、作用域与路径

`--global` 与 `--project DIR` 必须二选一；`--client claude|codex|all` 必须显式指定，防止写入错误位置。`--project` 相对路径以调用者当前工作目录为基准。

| 客户端 | 全局 Skill | 项目 Skill | 全局 MCP | 项目 MCP |
|---|---|---|---|---|
| Codex | `~/.agents/skills/` | `.agents/skills/` | `${CODEX_HOME:-~/.codex}/config.toml` | `.codex/config.toml` |
| Claude Code | `~/.claude/skills/` | `.claude/skills/` | Claude CLI user 作用域 | `.mcp.json` |

同名 Skill 同时存在于全局与项目时，安装器会报告两个位置；客户端可能只采用其中一个，不能假定会自动合并。

### 命令

```bash
# 全局安装使用者 Skill，部署/复用共享服务并配置两个客户端
./install.sh skills install --global --client all --full

# 在项目中安装两份 Skill 并连接已有服务
./install.sh skills install --project ../app --client claude --skill all \
  --configure --url http://127.0.0.1:8090/mcp

# 预览变化（不创建目录、不构建、不调用写入型 CLI、不启动服务）
./install.sh skills install --project ../app --client codex --skill all --dry-run

# 只刷新已安装的选中包
./install.sh skills update --global --client all --skill all

# 分项检查 Skill、配置、协议/服务与客户端可见性
./install.sh skills doctor --project . --client codex

# 只移除 Skill 文件（保留注册及其归属记录）
./install.sh skills uninstall --project . --client codex --skill all

# 没有其他受管包依赖时，同时清理受管注册
./install.sh skills uninstall --project . --client codex --skill all --remove-config
```

默认安装只复制 Skill。`--configure` 连接已有服务；`--full` 部署或复用共享用户级服务、配置客户端并验证 MCP。项目完整安装会提示服务属于当前用户并与其他项目共享。`--full` 可透传服务选项：`--binary`、`--skip-build`、`--install-dir`、`--bind`、`--max-cmd`、`--ttl`。

注册名优先使用 `tmux`。已有 `tmux-mcp` 或其他指向同一 URL 的注册会复用并标记为外部管理。同名 `tmux` 指向不同 URL 视为冲突：安装器停止、显示隐藏凭据后的冲突项，不写入任何内容。

### 信任、清理与恢复

- Codex 项目配置可能需要用户在 Codex 中信任该项目；Claude Code 可能需要批准项目 MCP。安装器不会替用户接受信任或批准；`doctor` 会分别报告待批准/未信任、守护进程不可达、协议错误、OAuth 与代理异常。
- 已运行的共享服务会被复用；项目卸载不会重启或移除该服务。默认卸载保留注册及归属记录，之后使用同一卸载命令加 `--remove-config` 清理；若仍有其他受管包依赖则保留并列出依赖包，外部管理的注册永不删除。
- 安装清单保存在 `${TMUX_MCP_DATA_DIR:-${DATA_DIR:-~/.local/share/tmux-mcp}}/skills-manifest.json`，只记录受管包定义和文件摘要。更新和卸载会保留用户新增文件。
- 未受管的同名目录、越界符号链接、被修改的受管文件或受管注册都会被拒绝。配置和清单使用同目录临时文件原子替换，写入前复查文件版本；失败时仅撤销本次仍未被修改的写入，并列出需人工处理的路径。不确定时先使用 `--dry-run`。

## 编译构建

```bash
# 克隆仓库
git clone <repository-url>
cd tmux-mcp

# 构建发布版本
cargo build --release

# 二进制文件位于 target/release/tmux-mcp-server
```

## 使用方法

### 启动 MCP 服务器

```bash
# 运行服务器（默认：127.0.0.1:8090）
cargo run --release

# 或使用自定义绑定地址
TMUX_MCP_BIND_ADDR=127.0.0.1:3000 cargo run --release

# 配置命令注册表限制
TMUX_MCP_MAX_COMMANDS=500 TMUX_MCP_COMMAND_TTL=300 cargo run --release
```

### 安装脚本选项

```bash
# 从源码构建并安装（默认）
./install.sh

# 使用已有的二进制文件
./install.sh --binary ./target/release/tmux-mcp-server

# 二进制文件已复制到 ~/.local/bin，仅配置服务
./install.sh --skip-build

# 自定义安装目录
./install.sh --install-dir /usr/local/bin

# 自定义绑定地址和配置
./install.sh --bind 127.0.0.1:3000 --max-cmd 500 --ttl 300

# 显示帮助
./install.sh --help

# Skills 与客户端配置帮助
./install.sh skills --help
```

| 选项 | 说明 |
|------|------|
| `-b, --binary PATH` | 使用现有二进制文件路径，跳过构建 |
| `-s, --skip-build` | 跳过构建，假设二进制文件已在安装目录中 |
| `-i, --install-dir DIR` | 安装目录（默认：`~/.local/bin`） |
| `--bind ADDR` | 绑定地址（默认：`127.0.0.1:8090`） |
| `--max-cmd N` | 最大命令数（默认：`1000`） |
| `--ttl SECONDS` | 命令 TTL 秒数（默认：`600`） |
| `-u, --uninstall` | 卸载服务并删除二进制文件 |

### 服务管理

**macOS (launchd):**
```bash
# 检查状态
launchctl list | grep tmux-mcp-server

# 查看当前日志
tail -f "$HOME/Library/Application Support/tmux-mcp/logs/server.log"

# 查看日志目录
ls -la "$HOME/Library/Application Support/tmux-mcp/logs/"

# 重启服务
launchctl stop com.pittcat.tmux-mcp-server
launchctl start com.pittcat.tmux-mcp-server

# 停止服务
launchctl stop com.pittcat.tmux-mcp-server
```

**Linux (systemd):**
```bash
# 检查状态
systemctl --user status tmux-mcp-server

# 查看当前日志
tail -f ~/.local/share/tmux-mcp/logs/server.log

# 查看日志目录
ls -la ~/.local/share/tmux-mcp/logs/

# 重启服务
systemctl --user restart tmux-mcp-server

# 停止服务
systemctl --user stop tmux-mcp-server
```

### 日志保留

日志写入固定文件，每小时修剪以仅保留最近 4 小时的日志条目：
- 日志目录（macOS）：`~/Library/Application Support/tmux-mcp/logs/`
- 日志目录（Linux）：`~/.local/share/tmux-mcp/logs/`
- 文件名：`server.log`
- 自动清理：每小时检查一次，删除超过 4 小时的日志条目

### 环境变量

| 变量 | 默认值 | 说明 |
|------|--------|------|
| `TMUX_MCP_BIND_ADDR` | `127.0.0.1:8090` | HTTP 服务器绑定地址 |
| `TMUX_MCP_MAX_COMMANDS` | `1000` | 注册表中存储的最大命令数 |
| `TMUX_MCP_COMMAND_TTL` | `600` | 命令 TTL 秒数 |
| `TMUX_MCP_SHELL` | `bash` | 默认 shell 类型 (bash/zsh/fish) |

### 连接 Streamable HTTP MCP 客户端

在使用 Streamable HTTP 的 MCP 客户端中直接使用共享 MCP 端点：

- **MCP 端点**：`http://127.0.0.1:8090/mcp`
- **POST /mcp**：JSON-RPC 请求和通知
- **GET /mcp**：SSE 流

此服务器仅提供 HTTP 入口，不提供 `stdio` 入口点。

### 遗留调试端点

这些路由仍为兼容性和手动调试而暴露，但它们不是主要的 MCP 传输方式：

- `GET /mcp/tools`
- `POST /mcp/tools/:name`
- `GET /mcp/resources`
- `GET /mcp/resources/:uri`

## 可用资源

- `tmux://sessions` - 列出所有 tmux 会话
- `tmux://pane/{paneId}` - 查看特定 tmux 窗格的内容
- `tmux://command/{commandId}/result` - 执行命令的结果

## 可用工具

- `list-sessions` - 列出所有活动的 tmux 会话
- `find-session` - 按名称查找 tmux 会话
- `list-windows` - 列出 tmux 会话中的窗口
- `list-panes` - 列出 tmux 窗口中的窗格
- `capture-pane` - 捕获 tmux 窗格的内容
- `create-session` - 创建新的 tmux 会话
- `create-window` - 在 tmux 会话中创建新窗口
- `split-pane` - 水平或垂直分割 tmux 窗格，可设置大小
- `kill-session` - 终止 tmux 会话
- `kill-window` - 终止 tmux 窗口
- `kill-pane` - 终止 tmux 窗格
- `execute-command` - 在 tmux 窗格中执行命令
- `get-command-result` - 获取执行命令的结果

## 断连恢复

服务器为 MCP 客户端实现了断连恢复支持：

- **无状态设计**：服务器不维护持久连接状态，允许多次自由重连
- **SSE 保活**：GET /mcp 端点每 30 秒发送一次保活注释
- **认证降级**：当 Claude 遇到失败状态并点击"认证"时，服务器返回正确的 JSON 响应说明不支持 OAuth（而不是返回 404 空体）

### 恢复端点

以下端点优雅地处理恢复场景：

- `/mcp/auth` - 返回 JSON 说明不支持 OAuth
- `/oauth` - 返回 JSON 说明不支持 OAuth
- `/authorize` - 返回 JSON 说明不支持 OAuth

## 架构设计

这是一个基于 Rust 的 HTTP MCP 服务器，具有以下特点：

- **传输层**：使用 axum 的无状态 Streamable HTTP（默认：127.0.0.1:8090）
- **协议层**：MCP 工具和资源路由
- **Tmux 层**：命令执行、输出解析、错误映射
- **状态层**：带后台 TTL 清理的有界命令注册表

服务器支持多个并发客户端共享同一进程状态。

## 开发指南

```bash
# 运行测试
cargo test --workspace

# 运行格式和 lint 检查
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings

# 运行基准测试
cargo bench --bench memory_profile

# 运行特定测试套件
cargo test --test protocol_parity
cargo test --test streamable_http
cargo test --test multi_client_http
cargo test --test command_registry_limits
cargo test --test tmux_integration
cargo test --test claude_reconnect_regression
```

### 回归测试

`claude_reconnect_regression` 测试套件验证重连和认证降级行为：

```bash
# 运行重连恢复测试
cargo test --test claude_reconnect_regression

# 运行所有测试包括重连恢复
cargo test --workspace
```

如需使用 Claude CLI 进行手动端到端测试，请参见 `scripts/repro_claude_mcp_failed_state.sh`。

## 许可证

MIT
