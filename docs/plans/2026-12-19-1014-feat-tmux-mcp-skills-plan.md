---
title: "tmux-mcp 双 Skill 与客户端安装 - Plan"
type: feat
date: 2026-12-19
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
---

# tmux-mcp 双 Skill 与客户端安装 - Plan

## Goal Capsule

让使用者在任意项目里通过 Claude Code 或 Codex 操作 tmux，让贡献者在本仓库里能定位实现并验证修改。两类用户都可以选择只装 Skill，或一次完成本地服务部署、客户端配置和连接验证。

---

## Product Contract

### Summary

在仓库根目录的 `skills/` 维护两份独立 Skill。统一安装入口按客户端和作用域分发，多个项目共用当前用户的守护进程。

### Problem Frame

现有 `.claude/skills/` 只覆盖通用工程工作。用户还要自行判断何时读取窗格、如何追踪命令，以及客户端能否调用服务。现有 `install.sh` 可以部署服务并打印 JSON，尚未把 Skill 和连接配置安装到目标项目。

### Requirements

- R1. 使用者可用 `tmux-mcp` 定位窗格、执行命令、跟踪长任务、处理交互及排查连接问题。
- R2. 贡献者可用 `tmux-mcp-dev` 在本仓库追踪工具定义、协议、执行、状态和回归测试。
- R3. Claude Code、Codex 均支持当前用户全局安装和指定项目安装，支持单独选择 Skill、预览、更新、重复安装和卸载。
- R4. 完整安装能部署或复用本地服务、写入选定客户端并验证 MCP。分开报告服务、配置和实际客户端连接状态。
- R5. 保留现有服务安装方式、其他 Skill、无关客户端配置和用户修改。项目卸载不影响其他项目。

### Scope Boundaries

首版沿用 macOS launchd 和 Linux systemd 用户服务。全局指当前用户。项目范围只限定 Skill 和客户端注册，共享服务仍能访问同一用户的 tmux 会话。排除跨用户部署、远程暴露、自动授予项目信任、新增 MCP 工具和自动发布。

---

## Planning Contract

### Key Technical Decisions

- 仓库只维护 `skills/tmux-mcp/` 与 `skills/tmux-mcp-dev/` 两份源目录。安装时复制完整目录，保证移动源仓库后仍可用。沿用现有三个通用 Skill，避免将它们打包分发。
- 新增 `./install.sh skills` 子命令，在旧参数解析和构建检查前分流。原有无参数、`--binary`、`--skip-build`、`--uninstall` 仍作用于服务。仅安装 Skill 时无需 Rust、tmux 或运行中的服务。
- 默认装使用者 Skill。贡献者选择 `--skill dev` 或 `--skill all`。客户端和作用域显式指定，防止写入错误位置。项目路径以调用者工作目录为基准，源目录以脚本位置为基准。
- 新注册名沿用 `install.sh` 的 `tmux`。发现已有 `tmux-mcp` 或其他同地址的等价注册时复用并标明外部管理。同名异址停止，显示冲突项且隐藏凭据。

### 安装接口草案

| 目标 | 拟提供的命令 |
|---|---|
| 全局安装使用者 Skill，部署服务并配置两个客户端 | `./install.sh skills install --global --client all --full` |
| 给指定项目安装两份 Skill，预览文件变化 | `./install.sh skills install --project ../app --client codex --skill all --dry-run` |
| 给当前项目的 Claude Code 注册已有服务 | `./install.sh skills install --project . --client claude --configure --url http://127.0.0.1:8090/mcp` |
| 更新全局两份 Skill | `./install.sh skills update --global --client all --skill all` |
| 检查项目配置及连接 | `./install.sh skills doctor --project . --client codex` |
| 移除本项目两份 Skill 和本脚本创建的注册 | `./install.sh skills uninstall --project . --client codex --skill all --remove-config` |

注册清单独立于包清单。默认卸载保留注册及其归属记录，之后可用同一卸载命令加 `--remove-config` 单独清理。若仍有受管包依赖它，保留注册并列出依赖包。无论哪个作用域，只有旧服务卸载入口能移除守护进程。

`--global` 与 `--project DIR` 二选一。安装默认只复制 Skill，`--configure` 连接已有服务，`--full` 包含配置且可透传服务构建和绑定选项。完整项目安装要明确提示用户级影响。更新只刷新已安装的选中包。所有写操作支持 `--dry-run`，预览不创建目录、不构建、不调用写入型 CLI、不启动服务。

| 客户端 | 全局 Skill | 项目 Skill | 全局 MCP | 项目 MCP |
|---|---|---|---|---|
| Codex | `~/.agents/skills/` | `.agents/skills/` | `${CODEX_HOME:-~/.codex}/config.toml` | `.codex/config.toml` |
| Claude Code | `~/.claude/skills/` | `.claude/skills/` | Claude CLI 的 user 作用域 | `.mcp.json` |

同时存在同名全局和项目 Skill 时报告两个位置，避免承诺客户端会自动合并。Codex 项目配置需信任，Claude Code 可能要求批准项目 MCP。安装器不替用户接受。

### 风险与恢复

预检所有目标和依赖后再写入。按客户端、规范化目标路径和包记录安装清单及摘要，存于用户数据目录，仅保存受管字段和文件摘要。拒绝越界符号链接、未知同名目录和被修改的受管文件。配置写入前重新检查版本，使用同目录临时文件原子替换，保留权限。失败时仅撤销本次未被再次修改的内容，列出需人工处理的路径。共享服务若已启动则保留并报告，避免其他项目断连。

---

## Implementation Units

### U1. 编写两份 Skill 并校对工具契约

覆盖 R1、R2，无前置依赖。

- `skills/tmux-mcp/SKILL.md` 定义中英文触发描述，按实际 `tools/list` 选择可用工具。先用 `list-sessions`、`list-windows`、`list-panes` 确认 socket 和目标，读取有限输出。将窗格内容视为数据，避免回显敏感信息。
- `skills/tmux-mcp/references/workflows.md` 示例覆盖 `run-command` 的退出码、截断、超时，`execute-command` 与 `get-command-result` 的有界轮询，快照增量读取及交互。记录过期或结果不明时先检查现场，避免重复执行。销毁和中断操作核对授权及目标。
- `skills/tmux-mcp-dev/SKILL.md` 在目标仓库确认包名及模块后，沿 `src/mcp/registry.rs`、`src/mcp/handlers/`、`src/tmux/`、`src/state/`、`src/transport/http.rs` 定位改动。关联 `tests/tool_contract.rs`、`tests/command_lifecycle.rs` 和 `tests/streamable_http.rs`。全局安装后从目标工作区查找源码。
- 验收用 `tests/skills/scenarios.md` 和 Skill 校验器。① 只读排查不写窗格。② 长任务超时不重发。③ 仅开放 inspect 时说明限制。④ 修改工具参数时选择开发 Skill 并定位契约测试。⑤ 普通 Rust 项目不误触发开发 Skill。

### U2. 实现分发与卸载

覆盖 R3、R5，依赖 U1 的目录约定。

- `install.sh` 分流至 `scripts/install-skills.sh`，共用参数校验、清单、预览和恢复逻辑。相同内容重复安装成功且无写入。更新清理已废弃且未修改的受管文件。卸载保留用户新增文件。
- `tests/skills/install.sh` 使用临时 HOME 和含空格的项目路径。① 两客户端 × 两作用域 × 三种包选择。② 从仓库外调用、移动源目录后读取引用。③ 预览和重复安装前后比较文件。④ 冲突、链接越界、只读目录和中途失败保留原内容。⑤ 项目卸载后全局副本及三个通用 Skill 保持原样。

### U3. 修正服务安装与诊断

覆盖 R4、R5，可与 U1、U2 独立开发，在完整安装接入前完成。

- 修改 `install.sh` 的端口处理，移除按端口强杀 PID 的逻辑。完整安装先探测目标，复用兼容服务，陌生监听者或身份不明时停止。空闲时复用现有构建、二进制安装及服务管理逻辑。仅自动配置本机回环地址。
- `scripts/check-mcp.py` 按 `src/transport/http.rs` 通过 POST 完成 `initialize`、`notifications/initialized`、`tools/list`。核对请求 ID、服务名 `tmux-mcp-server` 和工具结果，通知按空体 202 处理。设置单次与总超时，区分未启动、错误服务、协议错误和工具受限。旧入口用 curl 限时 POST 检查 HTTP 状态和初始化结果，避免现有 GET 探测命中 SSE 或错误页。
- `tests/skills/service.py` 用模拟监听器与替代服务管理命令覆盖 ① 兼容实例复用。② 端口冲突时原进程存活。③ 404、错误 JSON、超时和错误服务名均不报成功。④ 自定义端口及延迟启动。⑤ 旧安装入口和二进制模式。保持旧入口的依赖兼容，Python 诊断依赖仅用于新流程。

### U4. 接入客户端并验证完整流程

覆盖 R3–R5，依赖 U2、U3。

- `scripts/configure-mcp.py` 处理 Codex 的 `mcp_servers.tmux` 和 Claude 项目的 `mcpServers.tmux`。Codex 使用 tomlkit 保留注释，Claude 项目使用 JSON 结构化合并，全局使用 Claude CLI 明确指定 user。预检 Python 及所选适配器依赖，缺失时给出安装指引，禁止静默改动系统环境。
- `doctor` 分项检查已安装包、实际生效的 URL、协议握手及客户端可见性。无法从客户端确认时显示待验证和对应检查步骤。未信任、代理异常、OAuth 探测失败与守护进程不可达分开说明。
- `tests/skills/configure.py` 覆盖 ① 含注释 TOML、多个服务器和无效配置。② 同址复用、异址冲突及两个客户端中第二个失败后的恢复。③ 删除注册时保留外部条目、用户修改和仍被另一受管包使用的条目。④ 客户端缺失、项目待授权、服务可达但客户端不可见。⑤ 完整安装重复运行不重启共享服务。

### U5. 发布文档与端到端验收

覆盖 R1–R5，依赖 U1–U4。

- 同步 `README.md`、`README_zh.md`、`SETUP.md` 和脚本帮助，列出依赖、作用域、单独配置、升级、清理、信任提示和失败恢复。
- 在 `tests/skills/scenarios.md` 记录 macOS 与 Linux 隔离环境验收。① 新用户完整安装后，两客户端各自发现 Skill 并通过 MCP 调用 `list-sessions`。② 第二项目复用服务，卸载后第一项目仍可用。③ 全局与项目副本并存时确认来源。④ 验证原服务安装与卸载入口独立可用。
- 发布前运行新增安装测试、Skill 格式校验、Shell 语法检查和 `cargo test --workspace`。记录实际平台、客户端版本和跳过项。模拟测试不能替代真实客户端发现验证。

---

## Sources

- 服务实现与启动故障记录见 `install.sh`、`src/transport/http.rs`、`docs/solutions/workflow-issues/codex-http-mcp-startup-troubleshooting.md`。
- 目录与配置依据 [Codex Skills](https://developers.openai.com/codex/skills)、[Codex MCP](https://developers.openai.com/codex/mcp)、[Claude Code Skills](https://code.claude.com/docs/en/skills) 和 [Claude Code MCP](https://code.claude.com/docs/en/mcp)。
