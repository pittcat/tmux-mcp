# 历史 tmux pane 核验结果

2026-12-16 复核。对应本地计划 `02-pane-location-plan.md`。远端基线为 `4c25a46`，原始实现为 `0007682`，发布分支仅移植 pane 相关变更。复测工作目录为发布分支仓库根目录。环境为 macOS arm64、tmux 3.6a、rustc 和 Cargo 1.100.1、Python 3.14.7。

**隔离核验测试 PASS，实际历史目标身份核验 BLOCKED。** 生产接口没有提供完整身份。三个列表缺少 server PID，pane 列表还缺少 pane PID。独立 tmux 对照可以证明夹具中的移动和进程更替，不能补写到 MCP 响应中。未执行跨仓产品联调或用户客户端切换。

## 1. 本轮验证

| 需求 | 验收与集成测试 | 反例和边界 | 结果 |
| --- | --- | --- | --- |
| R-T01 | `case_01_at_t01_*`、`case_01_it01_*` | 事件版本、字段类型、PID 范围、主机和 socket 严格匹配、恶意字符串 | 8 通过 |
| R-T02 | `case_02_at_t02_*`、`case_02_it02_*` | 双 server 同号交换、同名和含冒号标题、缺失 socket、PID 溢出、重复候选 | 6 通过 |
| R-T03 | `case_03_at_t03_*`、`case_03_it03_*` | 两入口查询移动、链接、断开和复用路径，缺少历史 PID 或历史关系时停止 | 7 通过 |
| R-T04 | `case_04_at_t04_*`、`case_04_it04_*` | 两个 PTY 客户端、恶意标题、焦点、双入口超时、空审计和额外参数 | 5 通过 |

四套用例沿用 `tests/location_*.rs`。复核后将共用隔离环境、进程管理、HTTP 请求和审计提取到 `tests/support/location.rs`。生产源码、配置、依赖、路由及锁文件均未变更。

### 复现条件

- 使用 Unix 环境，安装 tmux 和 Python 3，提供 `xterm-256color` 的 terminfo。原用例在 `TERM=dumb` 时无法连接两个客户端。现在仅在 PTY 子进程设置 TERM，定向复测的父进程仍使用 `TERM=dumb`。
- 清除继承的 TMUX 与 TMUX_PANE，每轮 Cargo 命令使用独立的 TMUX_TMPDIR。真实夹具为每个环境另建临时 HOME 和 socket 目录。先获取本地真值，再使用隔离 MCP 二进制的两个只读入口进行核对。
- 每次 HTTP 请求的 15 秒截止包含读取响应体。启动等待和三层列表遍历另有整体截止。连接失败、响应格式错误或外部截止均使测试失败。挂起注入要求两个入口在 10 秒至不足 15 秒间返回服务端超时消息，并分别核对 JSON-RPC 错误码 -32000 和 HTTP 400。
- 审计覆盖通过测试 PATH 调用的 tmux 与 ssh。逐条保存 JSON argv，检查完整参数、格式串、目标 ID 和调用次数。缺日志、读失败或正例空审计均失败。该方法不提供系统级进程追踪。测试结束回收独立 MCP 进程组、PTY 子进程及本次私有 server。

## 2. 脱敏证据

| 输入变化 | 允许的访问 | 独立真值 | 现有工具输出 | 通过条件 | 不得宣称 |
| --- | --- | --- | --- | --- | --- |
| 未知版本、身份残缺、主机或 socket 不符 | 无目标查询 | 授权表只含隔离主机和私有 socket | 无调用 | 被拒绝的探测新增 tmux 调用为 0 | 已验证目标 |
| 同号跨 server | 仅各自私有环境 | 两边均有 %0，PID 与 socket 不同 | 结构化 ID 一致，缺进程证据 | 交换输入为 NoMatch，本地 MCP 证据为 InsufficientEvidence | ID 一致即可命中 |
| 移动和 linked window | 白名单列表 | %0 从 @0 移至 @1，随后关联 $0 与 $1 | 两入口均返回当前关系集合 | 去序后与独立真值相等，保留全部关联 | 多候选中自动选一个 |
| socket 不可达 | 每入口一次 list-sessions | 自有 server 已停止 | 两入口均返回错误 | 无结果、无额外查询 | 自动回退 |
| 路径复用 | 白名单列表 | 同 socket、新 server PID、复用 %0 | 当前关系可见，缺身份字段 | 独立核验为 StaleIdentity，MCP 单独核验仍为 InsufficientEvidence | 旧目标仍有效 |
| 挂起、恶意标题 | 每入口一次 list-panes | 两客户端查询前后焦点一致 | 正常列表或服务端超时 | 各阶段两条完整 argv，SSH 审计为空，标记文件不存在 | 超时等于查询成功 |

现有 `src/tmux/parser.rs` 对含冒号标题会截断。本轮保留这一特征测试，标题不参与身份判定。

## 3. 最终回归命令

定向命令中的 `TERM=dumb` 用于回归此前复现的失败。工作区测试包含定向测试，数量不累加。唯一忽略项为既有 `tmux_integration::test_create_and_kill_session`。Cargo 报告既有清单未用依赖警告。

| 命令 | 退出码 | 耗时（秒） | 通过 / 失败 / 忽略 |
| --- | ---: | ---: | --- |
| `TERM=dumb cargo test --locked --test location_scope --test location_pane --test location_history --test location_readonly` | 0 | 20.8 | 26 / 0 / 0 |
| `cargo fmt --all --check` | 0 | 0.27 | — |
| `cargo check --locked --workspace --all-targets` | 0 | 2.04 | — |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | 0 | 1.54 | — |
| `cargo test --locked --test tmux_integration` | 0 | 0.87 | 4 / 0 / 1 |
| `cargo test --locked --test protocol_parity` | 0 | 0.95 | 3 / 0 / 0 |
| `cargo test --locked --test streamable_http` | 0 | 1.61 | 16 / 0 / 0 |
| `cargo test --locked --workspace` | 0 | 32.26 | 195 / 0 / 1 |
| `cargo build --release --locked` | 0 | 6.47 | — |

## 4. 首次实施记录（历史资料）

以下保留原实施报告的摘要。首次开发的逐阶段原始日志未随提交保存，无法独立复核 Red、Green 及重构的先后顺序。旧版只给 HTTP 入口注入超时，链接和重启主要依靠独立真值，旧记录中的计数与行为仅适用于当时版本。当前结论以第 1 至 3 节的复测为准。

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
