# tmux-mcp 安装与客户端配置指南

本指南覆盖本地 tmux-mcp 服务安装、两份 Skill 的分发、Claude Code / Codex 客户端配置、诊断、升级与清理。

## 二进制内置帮助与安装

安装后的 `tmux-mcp-server` 已内嵌两份 Skill（`tmux-mcp`、`tmux-mcp-dev`）和配置写入逻辑，不依赖源码目录或 Python：

```bash
tmux-mcp-server help                    # 完整说明服务配置、Skill 与客户端路径
tmux-mcp-server install --help          # 安装选项

tmux-mcp-server install --global --client all --skill all
tmux-mcp-server install --dir ./my-project --client claude --skill all
tmux-mcp-server install --dir . --client all --mcp-json ./mcp.json
tmux-mcp-server install --skills-dir /opt/tmux-skills --skill all --no-config
```

- 默认作用域为 `--global`；`--dir DIR` 必须指向已存在目录；`--skills-dir DIR` 直接写入 `DIR/<skill-name>/`。
- `--dir` 会写入 `<DIR>/.claude/skills/`、`<DIR>/.agents/skills/`、`<DIR>/.mcp.json`、`<DIR>/.codex/config.toml`。
- `--mcp-json FILE` 额外写入/合并标准 `{"mcpServers": {"tmux": {"type": "http", "url": ...}}}` JSON。
- 同 URL 的已有注册会复用；同名 `tmux` 指向不同 URL 会停止且不覆盖；`--dry-run` 只预览不写入。
- 仓库侧 `./install.sh skills` 继续提供 update / doctor / uninstall 与安装清单管理。

## 依赖

| 操作 | 必需依赖 |
|---|---|
| 仅安装/更新/卸载 Skill | Bash、Python 3.11+（标准库） |
| `--configure` 客户端注册 | 上述依赖；Codex 使用配置文件，Claude 项目写 `.mcp.json`，Claude 全局需要 `claude` CLI |
| `--full` / 旧服务安装入口 | `tmux`、`curl`；从源码构建需要 Rust/Cargo（使用 `--binary` 或 `--skip-build` 时不需要构建） |
| 诊断 `doctor` | Python 3.11+；检查客户端可见性时使用已安装的 `claude` / `codex` CLI |

`tomlkit` 不是强制依赖：存在时用于保留 Codex TOML 的复杂布局与注释；未安装时内置编辑器同样支持标准 `[mcp_servers.<name>]` 表并保留注释。安装脚本不会自动 `pip install` 或修改系统 Python 环境。

## 本地服务安装（兼容旧入口）

```bash
# 从源码构建并安装用户级服务（macOS launchd / Linux systemd）
./install.sh

# 使用已有二进制
./install.sh --binary ./target/release/tmux-mcp-server

# 二进制已在安装目录，只配置服务
./install.sh --skip-build

# 自定义回环绑定地址与参数
./install.sh --bind 127.0.0.1:3000 --max-cmd 500 --ttl 300

# 卸载服务
./install.sh --uninstall
```

服务安装脚本在写入二进制或修改服务前，先向 `http://<bind>/mcp` 发送有界的 MCP `POST initialize` 请求：

- **兼容的 `tmux-mcp-server` 服务**：直接复用，不重启，不重新部署二进制。
- **端口空闲**：沿用原有构建、二进制安装和服务管理流程。
- **陌生监听者或身份不明**：停止并报告 `lsof` 检查命令，**不会**按端口强杀任何 PID。
- 自动配置只接受回环地址（`127.0.0.1`、`localhost`、`::1`）。
- 验证阶段使用 `POST initialize`、`POST notifications/initialized`（要求 202 空响应）与 `POST tools/list`；不会用 GET 探测，以免把 SSE 流或错误页误判为健康。

旧服务安装入口保持仅依赖 shell/curl，不需要新的 Python Skills 流程。`./install.sh skills` 在旧参数解析和构建检查之前分流；仅安装 Skill 时不需要 Rust、tmux 或运行中的服务。

## Skills 与客户端配置

仓库为不同用户维护两份独立 Skill：

- `skills/tmux-mcp/`：使用者 Skill，覆盖目标确认、有限输出读取、`run-command` 退出码/超时/截断处理、`execute-command`/`get-command-result` 有界轮询、`snapshot-pane`、`capture-since`、等待工具与交互操作；参考 `references/workflows.md`。
- `skills/tmux-mcp-dev/`：贡献者 Skill，确认目标包是 `tmux-mcp-server` 后，沿 `src/mcp/registry.rs`、`src/mcp/handlers/`、`src/tmux/`、`src/state/`、`src/transport/http.rs` 定位改动，并更新 `tests/tool_contract.rs`、`tests/command_lifecycle.rs`、`tests/streamable_http.rs` 等契约测试。普通 Rust 项目不会触发。

### 作用域与客户端路径

`--global` 与 `--project DIR` 必须二选一；`--client claude|codex|all` 必须显式指定。`--project` 相对路径以调用者当前工作目录为基准。

| 客户端 | 全局 Skill | 项目 Skill | 全局 MCP | 项目 MCP |
|---|---|---|---|---|
| Codex | `~/.agents/skills/` | `.agents/skills/` | `${CODEX_HOME:-~/.codex}/config.toml` | `.codex/config.toml` |
| Claude Code | `~/.claude/skills/` | `.claude/skills/` | Claude CLI `user` 作用域 | `.mcp.json` |

同时存在同名全局与项目 Skill 时，安装与诊断会报告两个路径；不要假设客户端会自动合并。

### 安装、更新与卸载

```bash
# 全局安装默认使用者 Skill，部署/复用服务并配置两个客户端
./install.sh skills install --global --client all --full

# 项目安装两份 Skill，并配置已有服务
./install.sh skills install --project ../app --client claude --skill all \
  --configure --url http://127.0.0.1:8090/mcp

# 安装贡献者 Skill 到项目，仅复制文件
./install.sh skills install --project . --client codex --skill dev

# 预览所有写入（不创建目录、不构建、不调用写入型 CLI、不启动服务）
./install.sh skills install --project ../app --client codex --skill all --dry-run

# 更新已安装的选中包（只刷新已安装包）
./install.sh skills update --global --client all --skill all

# 卸载 Skill 文件，默认保留注册与归属记录
./install.sh skills uninstall --project . --client codex --skill all

# 同时清理受管注册（若仍有其他受管包依赖则保留并列出依赖包）
./install.sh skills uninstall --project . --client codex --skill all --remove-config
```

`--skill` 取值：`user`/`tmux-mcp`（默认）、`dev`/`tmux-mcp-dev`、`all`。

- 默认安装只复制 Skill，不部署服务，也不写客户端配置。
- `--configure` 连接已有服务：验证端点后写入客户端注册。
- `--full` 包含配置并部署或复用共享用户级服务；可透传 `--binary`、`--skip-build`、`--install-dir`、`--config-dir`、`--bind`、`--max-cmd`、`--ttl`。
- 项目 `--full` 安装会提示服务属于当前用户并与其他项目共享。
- `--full` 在已有兼容服务时直接复用，不重启服务；第二次完整安装不会重复写入配置或重启共享服务。

### 注册复用、冲突与凭据

注册名优先为 `tmux`。安装前会读取目标客户端配置：

- 已有 `tmux-mcp` 或其他名称指向同一 URL（规范化后比较）：复用该注册并标记为**外部管理**；不会修改该配置，也不会在卸载时删除它。
- 同名 `tmux` 指向不同 URL：判定为冲突，停止安装并显示冲突项；输出中的 URL 会隐藏 userinfo 与查询参数值。
- 无等价注册：新增 `tmux` 注册，并记录为受管注册。

### 信任与待批准提示

- Codex 项目配置（`.codex/config.toml`）可能需要用户在 Codex 中信任该项目。
- Claude Code 项目配置（`.mcp.json`）可能需要用户在 Claude Code 中批准项目 MCP 服务器。
- 安装器**不会**替用户接受信任、批准或 OAuth。

## 诊断

```bash
./install.sh skills doctor --global --client all
./install.sh skills doctor --project . --client codex
./install.sh skills doctor --project . --client claude --url http://127.0.0.1:8090/mcp

# 单独检查协议（JSON 输出便于脚本消费）
python3 scripts/check-mcp.py --url http://127.0.0.1:8090/mcp --json
```

`doctor` 分项报告，不把“服务可达”等同于“客户端已连接”：

1. **Skill 包**：清单记录、文件摘要、缺失/修改、用户新增文件；全局与项目重复位置。
2. **客户端注册**：配置文件解析、URL 是否与预期一致、受管注册是否被修改、是否外部管理。
3. **服务与 MCP 协议**：`initialize` 服务名、通知 202 空响应、`tools/list` 工具结果。
4. **客户端可见性**：Claude Code 的 Connected / Pending approval / 未信任 / 未检查 / 健康检查失败；Codex 配置是否被 CLI 列出。
5. **异常分类**：守护进程未启动、超时、HTTP 404、错误 JSON、错误服务名、工具为空（tool-limited）、OAuth/认证、代理异常、项目待批准/未信任分别说明。

无法从客户端确认时显示待验证状态和下一步检查步骤。退出码在有明确失败时为非零；待批准/未信任等提示以 `[WARN]` 输出并给出处理指引。`scripts/check-mcp.py` 的退出码：`ok`/`tool_limited` 为 0，其余状态为非零。

## 清理与失败恢复

- **清单**：`${TMUX_MCP_DATA_DIR:-${DATA_DIR:-~/.local/share/tmux-mcp}}/skills-manifest.json`，按客户端、规范化的作用域目标路径与包记录受管文件摘要；不保存源目录或凭据。
- **安全拒绝**：未受管的同名 Skill 目录、越界符号链接、被修改的受管文件、被修改的受管注册都会被拒绝，原内容保持不变。
- **保留用户文件**：更新只处理受管文件；卸载删除未修改的受管文件并清理空目录，保留用户新增文件。默认卸载保留注册与归属记录，使用 `--remove-config` 单独清理。
- **原子写入**：客户端配置与清单使用同目录临时文件原子替换并保留权限；写入前复查文件版本，若并发修改则停止。
- **失败回滚**：多客户端安装/卸载中途失败时，仅撤销本次写入且当前内容仍与写入一致的路径；被其他修改覆盖的路径会列入手工处理清单。已经部署或复用的共享服务不会因后续失败被移除，以免其他项目断连。
- **端口冲突**：安装停止并保留原监听进程；使用 `lsof -nP -iTCP:<port> -sTCP:LISTEN` 人工确认。

## 发布前验证

```bash
python3 scripts/validate-skills.py
python3 tests/skills/test_skills.py
bash -n install.sh scripts/install-skills.sh tests/skills/install.sh
bash tests/skills/install.sh
python3 tests/skills/service.py
python3 tests/skills/configure.py
cargo test --workspace
```

端到端验收记录见 `tests/skills/scenarios.md`。模拟测试覆盖协议、安装、冲突和恢复，但不能替代真实客户端对 Skill 的发现与调用验证。
