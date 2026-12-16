# tmux pane 位置核验测试结果

- 计划：`docs/plans/02-pane-location-plan.md`
- 实施仓库：tmux-mcp
- 基线源码：`74b010dc1673bb1ce4459ccaa56f9cafa0b102a8`（开工前 `git rev-parse HEAD` 一致）
- 执行分支：`plan/02-pane-location`
- 执行日期：2026-12-16
- 环境：macOS arm64，tmux 3.6a，rustc/cargo 1.100.1，Python 3.14.7
- 范围：只新增 4 个测试文件与本结果文档；生产源码、Cargo.toml、Cargo.lock、路由、配置未修改。

## 1. 结果总览

| Requirement | Scenario | AT | UT | IT | 风险补充 | 结论 |
| --- | --- | --- | --- | --- | --- | --- |
| R-T01 | S-T01 | `case_01_at_t01_scope_verdicts_and_tmux_subprocess_counts` 通过 | `case_01_ut01_*` 4 项通过 | `case_01_it01_real_host_and_mcp_scope_evidence` 通过 | `case_01_risk_event_used_as_command_is_not_executed` 通过 | 流程通过；生产字段缺口见 §3 |
| R-T02 | S-T02 | `case_02_at_t02_two_servers_swap_and_missing_pid_evidence` 通过 | `case_02_ut02_*` 3 项通过 | `case_02_it02_real_host_and_mcp_field_comparison` 通过 | `case_02_risk_title_is_not_identity` 通过 | 流程通过；MCP 缺 PID 明确标证据不足 |
| R-T03 | S-T03 | `case_03_at_t03_move_linked_window_and_restart_invalidation` 通过 | `case_03_ut03_*` 3 项通过 | `case_03_it03_real_host_and_mcp_evidence` 通过 | `case_03_risk_reused_identifiers_after_restart_are_stale` 通过 | 流程通过；MCP 无 server 身份字段 |
| R-T04 | S-T04 | `case_04_at_t04_readonly_two_clients_and_timeout_injection` 通过 | `case_04_ut04_*` 3 项通过 | `case_04_it04_real_host_and_mcp_entry_parity` 通过 | 实际 `tools/call` + 进程审计（同 AT/IT）通过 | 流程通过 |

新增测试：24 个，24 通过，0 失败，0 跳过。

## 2. 逐单元执行记录（Red → Green → 回归）

### U01 · 识别不可验证的目标主机 (`tests/location_scope.rs`)

- Acceptance Red：`different host: expected unverifiable, got Authorized`；初始判定只检查字段存在，错误 socket/host 仍进入查询分支。
- Unit Red：空映射用例 `empty authorization mapping must not authorize an empty target` 失败（实际 `Authorized`，预期 `Unverifiable`）。
- Green 最小规则：拒绝空授权表、缺失/空字段、控制字符、相似路径；仅 host 与 socket 精确相等才授权。
- 结果：7 passed（UT01×4，AT-T01，IT01，风险）。
- 子进程计数：缺失 host / 不同 host / 同 host 不同 socket 均为 0；合法对照仅产生白名单 `list-sessions` 调用。
- 风险验证：payload 含 `; touch`、`$(touch ...)`、反引号时判定不可核验、tmux 计数 0、标记文件不存在；测试进程 argv 已记录，授权 socket 仅来自隔离临时目录。

### U02 · 核对 pane 所属 server (`tests/location_pane.rs`)

- Acceptance/Unit Red：`same pane number from another server must not match` 实际 `VerifiedUnique`，预期 `NoMatch`；真实两 server 用例实际 `VerifiedUnique`，预期 `InsufficientEvidence`（缺少 server_pid/pane_pid）。
- Green 最小规则：先校验 `$`/`@`/`%` 前缀与数字结构；再比对 server_pid/socket；缺失 server_pid 或 pane_pid 明确返回 `InsufficientEvidence`；同名/含冒号标题不参与身份判定。
- 结果：6 passed（UT02×3，AT-T02，IT02，风险）。
- AT-T02：两个隔离环境各自运行 tmux，均拥有 `%0` 但 server PID 与 socket 不同；各自列表与本 server 真值集合相等；交换输入均 `NoMatch`；真实 MCP 结果缺少 `server_pid`/`pane_pid`，明确标证据不足。

### U03 · 识别移动与过期的历史 pane (`tests/location_history.rs`)

- Acceptance/Unit Red：PID 冲突用例实际 `Live { moved: false, .. }`，预期 `StaleIdentity("pane pid conflict")`；真实重启用例实际 `Live`，预期 `StaleIdentity("server identity changed")`。
- Green 最小规则：比较 socket + server PID + server start_time 作为创建记录；pane PID 冲突判失效；仅返回当前实时关系并排序列全；未匹配返回 `Unmatched`，无默认回退；读错误返回 `Unavailable`。
- 结果：6 passed（UT03×3，AT-T03，IT03，风险）。
- AT-T03：移动 `%0` 后仅显示 `$0/@1/%0`；link-window 后列出 `$0/@1/%0` 与 `$1/@1/%0`；关闭自有 server 并复用同一 socket 路径后，新旧 PID 不同，旧快照判 `StaleIdentity`，不按名称或旧 ID 兜底。

### U04 · 验证只读查询不改变客户端 (`tests/location_readonly.rs`)

- Acceptance/Unit Red：`one focus change must be detected` 实际 `ReadOnly`，预期 `SideEffectDetected("client focus changed")`；超时响应被误判为 `Ok { targets: [] }`。
- Green 最小规则：错误消息含 timeout/deadline 分类为 `Timeout` 且不报告命中；只读判定同时核对前后可见客户端状态与 tmux 进程审计白名单。
- 结果：5 passed（UT04×3，AT-T04，IT04）。
- AT-T04：两个真实隔离 tmux 客户端（PTY attach），恶意标题 `evil; touch ... $(touch ...)`；HTTP `/mcp` `tools/call` 与 legacy `/mcp/tools/list-panes` 返回目标集合一致；查询前后焦点字段相等；审计仅 `list-sessions`/`list-windows`/`list-panes`，无 `capture-pane`/`send-keys`/`execute-command`/`ssh`；标记文件未创建。
- 超时注入：独立 MCP 进程 + 挂起 shim，约 10s 服务端超时（外部 15s 截止内），分类 `Timeout`、不报告命中、焦点不变、审计仅一次 `list-panes`。

## 3. 证据记录表

| 输入变化 | 允许的访问 | 独立真值 | 现有工具输出 | 通过条件 | 不得宣称 |
| --- | --- | --- | --- | --- | --- |
| 主机不符 / 缺 host / socket 不同 | 无 | 授权表仅含隔离 host A 与 socket S | 无调用，tmux 审计计数 0 | 判定不可核验且计数 0 | 已核对目标 |
| 完整输入（同 host 与 socket） | 仅测试环境白名单 | `tmux list-panes -a -F '#{socket_path} #{pid} #{start_time} ...'` | `list-sessions`/`list-windows`/`list-panes` 返回 ID 集合，缺 `server_pid`/`pane_pid` | 可核实字段一致；缺失项单列并标 `InsufficientEvidence` | 缺证据仍命中 |
| 旧地址重用（移动、linked window、重启复用 socket） | 仅当前已授权查询 | 移动/链接后实时关系、重启前后 PID 与 start_time | 仅返回当前关系；旧快照判 `StaleIdentity` | 旧身份标失效；多重关系全部列出；无默认回退 | 自动切换到新对象 |
| 缺字段、超时或多候选 | 禁止追加探测其他目标 | 夹具构造缺 PID / 挂起 shim | 错误或 `Timeout`，无命中；焦点前后相等 | 终止，焦点不变，审计白名单 | 查询成功即目标有效 |

### 已知生产字段缺口（未伪造补齐）

- `list-sessions`、`list-windows`、`list-panes` 均不返回 `server_pid`、`start_time`；`list-panes` 不返回 `pane_pid`。因此仅凭当前 MCP 输出无法完成完整身份核验，测试明确归类为 `InsufficientEvidence`，独立真值仅用于测试内核对。
- `src/tmux/parser.rs` 按 `:` 分割 pane 行，含冒号标题会被截断；测试验证身份判定只依赖结构化 ID，不受标题影响。
- 服务端默认命令超时为 10 秒；测试每个探测使用 15 秒外部截止。
- 真实产品跨仓库联调与客户端切换按计划不在本轮执行；AT/IT 已使用真实隔离 tmux server、真实 MCP 二进制与真实 PTY 客户端，未触碰用户默认 socket。

## 4. 执行命令与结果

| 命令 | 结果 |
| --- | --- |
| `git rev-parse HEAD` | `74b010dc1673bb1ce4459ccaa56f9cafa0b102a8`（一致） |
| `cargo test --test location_scope` | 7 passed, 0 failed |
| `cargo test --test location_pane` | 6 passed, 0 failed |
| `cargo test --test location_history` | 6 passed, 0 failed |
| `cargo test --test location_readonly` | 5 passed, 0 failed |
| `cargo fmt --all --check` | 通过 |
| `cargo check --workspace --all-targets` | 通过（仅既有 manifest 未用依赖 warning） |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过（仅既有 manifest 未用依赖 warning） |
| `cargo test --workspace` | 193 passed, 0 failed, 1 ignored（既有 `tmux_integration::test_create_and_kill_session` 的 `#[ignore]`） |
| `cargo test --test tmux_integration` | 4 passed, 1 ignored（同上既有） |
| `cargo test --test protocol_parity` | 3 passed, 0 failed |
| `cargo test --test streamable_http` | 16 passed, 0 failed |
| `cargo build --release --locked` | 成功，锁文件未变化 |
| `git status --short` | 仅计划内新增：`docs/plans/02-pane-location-plan.md`（原有未跟踪）、4 个测试文件、本结果文档 |
