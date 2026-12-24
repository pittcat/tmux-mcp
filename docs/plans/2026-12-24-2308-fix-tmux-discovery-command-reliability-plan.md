---
title: "tmux 会话发现、目标选择与命令回执修复 - Plan"
type: fix
date: 2026-12-24
product_contract_source: ce-plan-bootstrap
---

# tmux 会话发现、目标选择与命令回执修复 - Plan

## 目标与范围

以仓库 `ed62eca` 为审查基线。用户已经关闭目标会话。本计划仅依据现场描述、代码和文档，未访问真实 server，也未运行复现。实施时先核对安装二进制、运行版本、工具 schema 和源码版本。所有复现使用合成数据。

R1. 同一 socket 下，MCP 与独立 CLI 的 session、window、pane 集合及归属一致。只有完整、有效的枚举才能作出“没有”判断。

R2. 发现结果可直接用于后续请求。请求中的目标冲突、身份变更或解析失败时停止写入，绝不改投其他 server 或首个 pane。

R3. 快照内容与元数据属于同一 pane 实例。同步、异步命令各自有可验证的完成信号，超时后不自动重发。

R4. 保留默认工具权限。使用者能区分工具关闭、目标不存在、连接失败、格式损坏和命令结果未知。

## 根因判断与证伪

**优先排查格式输出。** 观察值 `default_5249_1798123752_3.6a` 恰好符合 `socket_path␞pid␞start_time␞version` 的三个边界同时被替换。若输入确实如此，现有解析器足以解释问题 1、2、5。仅仅切换到另一个 socket 很难解释路径里出现版本号。[tmux 手册的环境说明](https://man.openbsd.org/tmux#ENVIRONMENT)记录了非 UTF-8 输出时的下划线替换。它在现场版本、管道输出及 launchd 环境中是否发生，仍须实测。`install.sh:396` 生成的 plist 设置 PATH，未显式指定 locale。

| 证据与风险 | 代码位置 | 应验证的结果 |
|---|---|---|
| 全部或部分坏行被丢弃，坏计数变 0。按名称查找复用这个列表 | `src/tmux/parser.rs:4–119`、`src/tmux/service.rs:30–102` | 一坏七好也不可给出完整列表或 found=false |
| 首列吃掉整行，其余列补空或零。扫描忽略探测错误，每个候选可串行等待 2 秒 | `src/mcp/handlers/session_window.rs:18–146` | 分开报告候选路径、已验证身份、失败和扫描不完整 |
| 28 列快照缺列仍成功，标题中的分隔符可推移后续字段。元数据和抓屏分两次读取 | `src/tmux/pane_state.rs:13–36,128–194` | 检查完整 ID，不能只看前缀。源码快照展开字段为 id，现场称 pane_id，核对原始 structuredContent |
| 请求只支持 socketName，始终映射 -L。配置路径才走 -S。未指定时子进程继承环境 | `src/config.rs:202`、`src/tmux/client.rs:39–53,96–103`、`src/mcp/registry.rs:70` | 路径传给名称造成重复拼接是独立问题。传 default 也不会修复坏行 |
| 显式 ID 优先，其他约束可能被忽略。无 active 时回退首项 | `src/mcp/handlers/mod.rs:197–274` | 显式 paneId 能绕过枚举，不证明发现成功 |
| 创建后按名字反查，重名窗口可能返回旧 ID。split 和 rename 也可能写成功后读失败 | `src/tmux/service.rs:123–168,232–263`、`src/mcp/handlers/session_window.rs:200–248` | 客户端能区分未提交与已提交但未确认，禁止自动再创建 |
| 资源枚举遇错跳过子树。抓取统一 trim，行首缩进和尾部空行会丢失 | `src/mcp/resources.rs:62–90`、`src/tmux/client.rs`、`src/tmux/pane_state.rs` | resources、capture-since、wait、search 与普通工具对同一数据解释一致 |
| bash 和 zsh 共用括号拼接，shell 取全局配置。文字和 Enter 分两次发，回执依赖 pane 内的 tmux 命令 | `src/tmux/command.rs:29–159`、`src/tmux/service.rs:393–422` | 仅切换 shell 配置不足以判定修复。现场原命令、编辑行和 shell 选项未知，嵌套 zsh 只能解释 exit 层级 |
| 同步读取可见屏并按子串删行。异步使用固定标记、最后一次匹配和 1000 行窗口，发送前已登记 Pending | `src/tmux/command.rs:159–285`、`src/tmux/parser.rs` | 连续命令、旧屏内容、滚屏、发送失败均不得串单或伪报成功 |
| teardown 受配置控制。自保护读取 daemon 环境，部分查询失败直接放行，session 检查未显式枚举所有窗口 | `src/config.rs:139–199`、`src/tmux/safety.rs` | 保持默认关闭。区分 daemon 所在 pane 与远端调用者，验证非活动窗口保护 |

## 实施顺序与验收

### U0 · P0 建立隔离复现和对照组（R1–R4）

- 先替换 `tests/tmux_integration.rs` 中直接调用默认 server、按前缀清理的路径。统一 `tests/support/`，每条真实调用含临时目录的 -S 或唯一 -L，清除继承的 TMUX、TMUX_TMPDIR，测试显式设置独立根目录时只用测试值。只清理自建 socket，保留 stderr 和原始退出码。默认选择分支用 fake tmux 记录 argv，不让真实命令回落到用户环境。
- macOS tmux 3.6a 优先，Linux 作对照。建 A、B 两个 server，A 含 8 个 session，含 agent、带空格的 claude 4ec7b86cbf、中文、下划线及近似名称。B 有同名对象和重复数字 ID，使用不同内容标识。用单字段 CLI 查询与 display-message、capture-pane 保存独立期望值。
- 固定 A，改变客户端 locale（清空、C、有效 UTF-8）及 -u 开关，分别采集原始字节、退出码、行列数、MCP 响应。再固定 locale 切换 A/B。把字段替换、半行损坏、部分坏行固化为 fake fixture。若原始分隔符完好，逐层比较二进制、服务环境、实际路径、解码和序列化，禁止直接归因 launchd。
- 通过条件为每个问题都有失败样本或明确的未复现记录。仅在合成 fixture 中保留原文。

### U1 · P0 修复共用格式和快照（依赖 U0，R1、R3）

- 在 TmuxClient 统一处理 UTF-8 输出选项，覆盖普通、限时、stdin 分支。以 U0 数据确认 -u 效果。结构化输出严格解码，抓屏保留原有空白，仅移除协议行尾。不要以设置 plist 或按下划线拆分作为修复。
- 用集中格式定义替换固定 Unicode 分隔符。每次请求生成 ASCII 边界，精确校验列数、ID 类型、布尔值、计数、尺寸和必填身份。自由文本含旧分隔符、管道符、空白均需往返。边界冲突或异常换行返回格式错误。可选字段按版本列明空值语义，合法 0 与缺失分开。
- 列表、split、server、pane info、pane state 和 history limit 全部返回可传播的解析错误。非空坏行整次失败。结构化错误携带操作、行号、期望与实际列数、修复建议，避免记录标题、命令或屏幕原文。资源枚举不得静默跳过损坏数据。
- 快照前后复核 server 身份、pane ID、PID、窗口归属和尺寸。变化时仅对读取有限重试，仍变化则报快照不稳定。保留现有 id，若需 pane_id 作为兼容别名须断言两者相等。检查 capture-since 和 wait 在空行、软换行、resize、respawn 下的锚点，避免把合并后的逻辑行当物理行。
- 验收以同 socket 的 8 个 ID 全等、名称精确匹配、逐个窗口和 pane 归属一致为准。快照宽高、active、PID 与独立查询逐项一致，坏数据不得产生伪空值。

### U2 · P0 让 socket 与目标可验证（依赖 U1，R1、R2）

- 在共享 schema 和所有手写 schema 同步增加 socketPath，与 socketName 互斥。名称拒绝路径并提示正确参数，路径要求绝对路径且属于允许的当前用户 socket 目录或显式配置。保留请求覆盖配置、配置路径优先于配置名的顺序。默认兼容已继承的有效 TMUX，再用默认目录。显式或继承目标失效要报错，不能静默切换。
- list-servers 限定当前用户目录和配置目标，加入继承的目标，校验文件类型、归属及实际 server 身份。用规范路径去重，兼容 /tmp 与 /private/tmp。保留合法下划线。返回可直接复用的目标参数。限制总时间和并发，部分成功标明失败数和原因，全部探测失败与零候选分开。验证零会话存活 server，身份查询与列表计数解耦。
- 所有目标通过同一解析器。请求内固定路径和 server PID、启动时间。显式 ID 校验语法，多重约束校验归属，只有唯一活动项可隐式选中。保留 list-panes 未给 windowId 时全局枚举的既有契约，拒绝不支持的范围参数。写入前再检查目标。创建使用 tmux 直接返回的新 ID，读回失败标记写入结果未知。
- 命令登记、回执和增量游标绑定同一 server 实例。游标升级版本，旧游标提供重新采集提示。覆盖资源默认范围、batch 子调用、重启后的同路径同 ID、链接窗口和相同名字。验收要求 A 的请求对 B 零写入，身份冲突时两边均零写入。

### U3 · P0 修复命令投递和回执（U0 后可复现，合入依赖 U2，R2、R3）

- 先分别复现干净 zsh、加载配置的交互 zsh、登录及嵌套 zsh、bash、fish。记录投递前状态、实际收到的合成文本、语法结果、状态写入和通知。覆盖尾部分号、注释、括号、引号、管道、非零退出、空格路径及无效语法。用相同命令直接输入作对照，区分原命令错误、包装错误和回执失败。
- 按 shell 生成固定外层语句，将命令作为独立引用参数交给匹配的解释器执行，隔离用户语法与状态回传。保留同步单行限制。先锁定 cwd、环境、别名、函数、历史与退出语义的兼容测试，子解释器不能保留的能力须明确标注并提供兼容路径。拒绝未知 shell、明显非 shell 前台或不适用模式，不能宣称可可靠检测所有待编辑输入。
- 按 server 实例和 pane 串行化 MCP 投递，避免正文与 Enter 被其他写入插入。回执用唯一请求 ID、已验证的可执行文件及明确 -S 路径。状态和通知分开核验，处理先完成后等待、通知缺失和迟到。统一截止时间覆盖发送、等待、状态读取、清理和抓屏。预算到期明确结果未知，禁止自动补发、exit 或 Ctrl-C。限制迟到状态和锁的保留期。
- 异步执行使用独立标记和完整行匹配，发送失败结束登记，raw/noEnter 保留无状态语义。同步输出按本次边界采集，标记丢失或超出历史时显式标为不完整，保留用户输出中的同名子串。退出码独立于屏幕文本。保持原字段，新增诊断信息须同步 schema。
- 验收覆盖快速完成、退出码 0/7、语法失败、超时后完成、回执不可用、双客户端同 pane、不同 pane 并发、超过 1000 行、pane 消失。每个请求最多投递一次，超时不能推断命令未执行，不能把其他请求输出归给本次。

### U4 · P1 工具可见性与关闭保护（依赖 U2，R2、R4）

- 复用 is_tool_enabled 判定，明确排除项优先、单工具显式启用、工具集默认值。检查 initialize、tools/list、直接调用、batch、旧 REST 的一致性。文档举例只开放 kill-session，说明服务重载和客户端刷新。默认不开放四个 kill 工具。
- 修复 session 保护范围，检查全部窗口和非活动 pane。守护进程在 tmux 内且无法核实保护对象时拒绝操作。launchd 环境不能据 daemon 环境识别远程客户端 pane，文档明确保护范围。禁用时提供配置说明，禁止把连续发送 exit 当成关闭会话的自动方案。
- 在专用 fixture 显式启用单项，验证只删除目标 session，其余 7 个和 B 完整保留。覆盖禁用、显式排除、保护检查失败及同 ID 不同 server。更新 README.md、README_zh.md、仓库技能和安装说明。

## 发布门槛与回退

1. U0 合入后才运行真实集成测试。先跑 parser_contract、service_contract、agent_unit、agent_tools、command_lifecycle、config_env，再跑 tool_contract、resource_contract、protocol_parity、streamable_http、multi_client_http 和 tmux_timeout_regression。单独执行已隔离的 ignored 用例，记录系统、tmux 与 shell 版本和跳过原因。
2. 执行 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace`。用临时 launchd 用户服务和独立端口重复 R1–R4，确保测试进程只连临时 socket。对比直接 CLI、MCP 结构化结果和资源列表，验证限长后仍可辨认错误。
3. 分批发布格式修复、目标解析、命令与工具配置。观察解析失败、探测超时、身份冲突、结果未知和迟到清理计数。出现错目标、重复执行、错误退出码或假空列表即暂停发布。回退对应版本并保留原配置，结果不明的写入不重放，新旧游标不混用。

## 假设与边界

本计划选择严格拒绝损坏的枚举、增加 socketPath、保留 teardown 默认关闭。前两项会让部分原先成功的调用显式报错，发布说明须给出迁移示例。外部用户和其他 tmux 客户端仍能并发操作，进程内串行化无法保证全局原子性。现场 zsh 原命令和实际 locale 未留存，复现结果决定具体修复分支。此次不修改部署、不操作用户会话、不承诺恢复已经消失的现场。

## 实施验证记录

### U0（基线 ed62eca，macOS 27.3.1 arm64 / tmux 3.6a / zsh 5.9 / bash 3.2.57）

- 隔离夹具 `tests/support/isolated_tmux.rs` 统一清除 `TMUX`/`TMUX_PANE`，每条真实 CLI 调用带临时 `TMUX_TMPDIR` 下的 `-S` 或 `-L`；清理只针对测试创建的 socket 并输出保留 stderr/退出码的失败诊断。原默认 server 前缀清理逻辑已移除。
- 根因已实测复现：客户端 locale 无 UTF-8（`LC_ALL=C` 或 `LC_ALL`/`LC_CTYPE`/`LANG` 全空）且未传 `-u` 时，tmux 3.6a 客户端把 `␞` 和中文名称字节都替换为 `_`（如 `$1_agent`、`$0_____ ____`）。传 `-u` 或使用 `C.UTF-8`/`en_US.UTF-8` 时原始字节完整。因此不是 launchd 单独导致，而是客户端 locale/`-u` 与固定非 ASCII 分隔符共同触发；launchd plist 未设置 locale 只是提高了进入非 UTF-8 locale 的概率。
- A/B 双 server 对照（A 8 个含空格/中文/下划线/近似名 session，B 3 个同名及重复数字 ID 对象）与单字段 CLI 独立期望一致。
- 已固化的失败样本（`#[ignore]` 在对应单元解除并转绿）：
  - `mcp_under_c_locale_returns_all_8_sessions_without_replacing_delimiters`：U0 下 `LC_ALL=C` 的 MCP `list-sessions` 返回 0 条（期望 8）。
  - `one_bad_line_among_eight_fails_list_and_find_session`：U0 下 7 好 1 坏 fixture 返回 7 条成功结果（期望格式错误），`find-session` 同样复用该不完整列表。

### U1

- `TmuxClient` 在 `build_argv` 统一注入全局 `-u`（普通、限时、stdin 及 pane 内回执命令共用），显式 socket 时清除子进程 `TMUX`/`TMUX_PANE`；stdout 按严格 UTF-8 解码且不再 `.trim()`。抓屏加 `-N` 保留行尾空白，`parse_capture_output` 仅去掉协议末尾换行对应的空元素。
- 固定 `␞` 分隔符替换为每次请求生成的随机 ASCII 边界（`~tmx<hex>~`），集中字段定义。列表、split、pane info、pane state、history limit、server identity 全部返回结构化 `tmux_format_error`（`_meta` 带 `operation`、`line`、`expectedFields`、`actualFields`、`suggestion`，不记录标题/命令/屏幕原文）。布尔只接受 `0/1`，ID 校验 `$N/@N/%N` 完整形态，`pane_mode` 与 `scroll_position` 空值语义单独说明处理，合法 `0` 与缺列区分。
- `read_pane_snapshot` 前后复核 server 身份（socket/pid/start_time/version）与 pane ID/PID/窗口/session/尺寸/存活状态，不一致重试 3 次后返回 `snapshot_unstable`；保留 `id` 并增加相等断言约束的 `pane_id` 别名。server identity 改用 `display-message -p`（支持零会话 server），`session_count` 由严格 `list-sessions` 独立得出。资源枚举改为整次读取并传播格式错误，仅服务器未运行（`TmuxNotAvailable`）保留基础资源项。
- 顺带修复 U0 发现的 `tests/agent_tools.rs` 依赖裸 `TMUX_TMPDIR` 未显式指定 socket 的问题（改为显式 `-S` 与 `TMUX_MCP_SOCKET_PATH`），以及 `wait-for-text` 入口基线读取占用等待预算和循环末尾超 deadline 误报错误的问题。`location_*` 审计夹具改为兼容 `-u` 与动态分隔符。
- 验证：两个 U1 `#[ignore]` 失败样本已解除并转绿；`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；`cargo test --workspace` 全绿。

### U2

- 所有手写工具 schema 与共享 `target_props` 增加 `socketPath`，并加 `allOf.not.required([socketName,socketPath])` 互斥；`TargetArgs` 同步校验互斥、ID 语法（`$N/@N/%N`）以及 `socketName` 非路径。`Config::resolve_target_checked` 顺序：请求 `socketPath`/`socketName` > 配置 `socket_path` > 配置 `socket_name` > 有效继承 `TMUX` socket > 默认目录；显式/继承目标失效报错不回退。
- `socketPath` 要求绝对路径且位于当前用户 socket 目录（规范化比较兼容 `/tmp` 与 `/private/tmp`）或等于显式 `TMUX_MCP_SOCKET_PATH`（继承 `TMUX` 路径亦允许）。`list-servers` 限定当前用户目录及配置/继承目标，校验 socket 文件类型与属主 UID，并发上限 8、单候选 1.8s、总预算 8s，返回 `socketPath` 与可直接复用的 `target.socketPath`，按规范路径和 `(pid,start_time)` 去重；返回 `candidates/failed/failures/incomplete/all_failed` 区分部分失败、全部失败和零候选。server 身份改用 `display-message -p` 与 `list-sessions` 计数解耦，支持零会话存活 server。
- 统一 `resolve_session/resolve_window/resolve_pane`：显式 ID 校验语法并在目标 socket 上核实存在/归属；多约束冲突返回 `target_conflict`（HTTP 409），写入前停止；隐式窗口/pane 仅当恰有一个 active 时选中，不再回退首项；保留全局 `list-panes`（无 windowId）契约并对链接/grouped 窗口的重复枚举去重，拒绝 `list-panes` 不支持的 session 范围参数。`create-session`/`create-window` 改用 `-P -F` 直接取新 ID，split 亦复用确认输出；`-P` 解析/读回失败映射 `write_outcome_unknown`（`_meta.writeOutcome="unknown"`, `retrySafe=false`），rename 读回失败同样标记。`TargetConflict`/`WriteOutcomeUnknown` 新增错误类型。
- `capture-since` 游标升级 v2（`capture-since-v2:`），绑定规范 socket_path、server_pid、start_time、pane_pid；v1 与 server 重启/换实例游标报错并明确提示不带游标重新采集。`CommandExecution` 增加 `server_pid/server_start_time/server_socket`，登记时读取 server 身份，状态读取前核对实例。默认目标与资源/batch 子调用共用 `resolve_target_checked`。
- 新增隔离验收覆盖 A/B 目标冲突两边零写入、非法/陈旧 `socketPath` 不静默回退、重名窗口返回新 ID、伪造确认输出不自动重建、同 socket 重启后同 `%0` 游标失效。全量 `cargo test --workspace` 与 clippy 通过。

### U3

- 投递改为按 pane 前台检测解释器（`bash`/`sh`/`zsh`/`fish`），未知 shell、非 shell 前台、`pane_dead` 和 alternate-screen TUI 在包装模式下明确 `invalid_parameter` 拒绝（`rawMode`/`noEnter` 仍允许交互目标）。用户命令经外层 shell 专用单引号转义（POSIX `'\''` 与 fish `\'` 分别实现）后作为唯一参数传给子解释器 `-c` 执行；尾分号、注释、括号、引号、管道、空格路径、嵌套语法错误均隔离在子解释器内，退出码来自子进程状态而非屏幕文本。外层 `cd`、别名/函数修改和 shell history 不回传，已在 `compatibility` 字段说明（cwd/环境继承与退出码语义有测试锁定）。`TMUX_MCP_SHELL` 未知值启动报错，`ShellType::parse` 改为 `Option`。
- 回执命令使用已解析验证的可执行 tmux 绝对路径、server 返回的规范 socket 路径（显式 `-S`）与 `-u`，选项名/通道名/起止标记带每次请求 20 位随机 ID。状态和 `wait-for` 通知分离核验：先查 option（处理先完成后等待），再用 `wait-for` 与 100ms 轮询 `select!` 竞争兜底通知缺失。退出码用 `show-options -p -v`（不加 `-q` 避免吞掉 pane 不存在错误；未设 option 的 `invalid option` 映射为 None）独立获取，输出用完整滚屏 `-S -` 按精确整行相等匹配本次起止标记截取，去掉分隔产生的至多一个尾部空行以保留原始空行/缩进；同名子串不删行，标记丢失显式 `output_complete=false`。
- 每个 server socket/pane 串行投递（进程内锁 map 超 256 清理无引用项；同步 `run-command` 全程持锁），覆盖正文与 Enter 原子发送。统一 deadline 覆盖预检、发送、等待；超时仅标记 `timed_out=true`/`exit_status=null`/`receipt_source="timeout_unconfirmed"`，不补发、不发 Ctrl-C/exit，迟到状态在 60s 后做一次有界清理。`send-keys` 文本失败直接返回错误，Enter 阶段失败返回 `write_outcome_unknown`。
- 异步 `execute-command` 非 raw 复用上述包装与 option 退出码，独立起止标记+整行匹配；仅发送成功后才登记 `Pending`，发送失败登记立即落为 `Error` 并返回错误。`check_command_status` 绑定 server PID/start_time/socket 实例：实例变更、pane 消失/pane dead、server 不可达均终止为 `Error` 并注明 `outcome unknown`，`exit_code=null`。保留 `rawMode/noEnter` 无状态跟踪语义。`RunCommandResult` 新增 `output_complete/receipt_source/compatibility` 并同步 `outputSchema`；清理废弃固定标记函数（`get_end_marker_text`、`exit_code_var`、`parse_command_output`）及测试。
- 测试：`tests/command_reliability.rs` 覆盖 bash/zsh/fish 矩阵、带 `.zshrc` 交互 zsh、尾分号/注释/引号/括号/管道/语法错误、空格路径、cwd/env 继承、>1000 行滚屏输出、超时后完成单次投递不污染下一请求、回执不可用单次执行、非 shell 拒绝、异步 0/7/语法/旧屏不串单、send 失败无 Pending 残留、pane 消失与同路径重启结果未知、双客户端同 pane 无串单与不同 pane 真并发。全量 `cargo test --workspace`、clippy 与 bin 零警告构建通过。

### U4

- 所有工具入口（MCP `tools/list`、直接 `tools/call`、batch、旧 REST `GET/POST /mcp/tools`）原本已共用 `Config::is_tool_enabled`，本单元统一测试验证其一致性并补上 `initialize.enabledToolCount`（与 `tools/list` 长度一致）。判定保持显式排除 > 单工具显式 `tools` > `toolsets` 默认值，四个 kill 工具默认关闭。
- `src/tmux/safety.rs` 改为失败关闭：`caller.inside_tmux` 时先核实目标 socket（失败即拒绝），规范化 socket 路径比较区分守护进程所在 server 与其他 server（去掉同名 basename 回退），daemon pane 缺失即拒绝。session 保护显式 `list-windows` 枚举全部窗口并逐窗口 `list-panes` 检查全部 pane（含非活动窗口与非活动 pane），window 保护列出窗口内全部 pane；查询失败、坏 ID 行均拒绝不跳过。
- 隔离测试 `tests/teardown_and_visibility.rs` 覆盖：仅 `TMUX_MCP_TOOLS=kill-session` 时只删 A 目标 session、A 其余 7 个及 B 全部 8 个（含同 ID 同名称）完整保留，REST 直接调用与 batch 一致；排除优先级与 MCP/REST/batch/initialize 一致；非活动窗口内非活动 pane 自保护、同 ID 不同 server 不误伤；`list-windows`/`display-message`/`list-panes` 失败及缺 `TMUX_PANE` 时拒绝。另加规范化 socket 单测。
- 文档更新：`README.md`、`README_zh.md`（含只开放 kill-session 示例、服务重启与客户端 `tools/list` 刷新说明、launchd 远程 pane 不可识别边界、禁止反复 `exit` 关会话、`socketPath`/`socketName`、严格解析与游标 v2 迁移示例、子解释器兼容说明）、`install.sh` 帮助与 unit/plist 注释、`src/cli/help.rs`、`skills/tmux-mcp`（含 workflows v2 示例）和 `skills/tmux-mcp-dev`（修正 `toolset.rs` 路径与共享判定）。`validate-skills.py`、pytest 技能测试、clippy 和全量 `cargo test --workspace` 通过。

### 发布门槛实测结果（macOS 27.3.1 arm64 / tmux 3.6a / zsh 5.9 / bash 3.2.57 / fish 4.5.0）

- 顺序定向套件全部通过：`parser_contract`+`service_contract`+`agent_unit`+`agent_tools`+`command_lifecycle`+`config_env`，以及 `tool_contract`+`resource_contract`+`protocol_parity`+`streamable_http`+`multi_client_http`+`tmux_timeout_regression`。
- `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过（Cargo.toml 原有未直接引用依赖 warning 非 rustc/clippy lint）；`cargo build --release` 通过；`cargo test --workspace` 全量通过（29 个测试目标全 ok）。
- 当前仓库 `#[ignore]` 用例数为 0（U0 的两个复现样本已在 U1 解除并纳入常规套件）；执行 `cargo test --workspace -- --ignored` 通过，实际执行 ignored 用例 0 个，无跳过项。
- 临时 launchd 用户服务（独立 label `local.tmux-mcp.gate.<pid>`、独立空闲端口、`TMUX_TMPDIR` 临时目录、`TMUX_MCP_SOCKET_PATH` 固定 A socket、`LC_ALL=C` 服务环境）完成 R1–R4 与重载后复验，验收后 `launchctl bootout` 与临时 socket `kill-server` 全部清理：
  - R1：A 的 MCP `list-sessions` 与直接 CLI 单字段查询的 ID 集合与精确名称一致，MCP `resources/list` 的 pane 集合与 A 的 CLI pane 集合一致（只含 A，无 B）。
  - R2：`list-servers` 返回的 `target.socketPath` 可直接复用；`sessionId`+冲突 `sessionName` 返回 `target_conflict` 且 A/B 零写入；对 A 建窗口后 B 窗口数不变。
  - R3：`run-command` 退出码 7 与输出确认，`snapshot-pane` 的 `id`/`pane_id`/宽/高/PID 与独立 CLI 一致，异步 `execute-command` 回执退出码 7。
  - R4：默认四个 kill 工具在 `tools/list` 不可见且直接调用返回 `-32601`（工具关闭），与 `session_not_found`（目标不存在）区分。服务重载 `TMUX_MCP_TOOLS=kill-session` 后新客户端 `tools/list` 只多开放 `kill-session`；设置 `TMUX_MCP_MAX_RESPONSE_BYTES=600` 后长错误文本被截断至 413 字节，且 `_meta["tmuxMcp/errorType"]="session_not_found"` 仍完整保留。
- 顺带修复门槛暴露的两处测试/映射问题：`tests/tmux_timeout_regression.rs` 子进程未设 `kill_on_drop` 且 `fake_tmux_hang.sh` 未 `exec` 导致孤儿 bash/sleep 与偶发回收挂起（已修复并复跑稳定通过）；`client.rs` 把 `error connecting to` 归入 `TmuxNotAvailable`（503），`streamable_http` 测试配置非存在临时 socket 路径不再只读触碰默认 server。
