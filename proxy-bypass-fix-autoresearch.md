







# Autoresearch: proxy-bypass-fix

> 本文件由 Universal AutoResearch Skill 自动生成
> 生成时间：2026-05-12 01:33:43 UTC
> Skill 版本：1.2.1
>
> **请勿手动修改 YAML frontmatter 区域**
> 如需调整目标或约束，请重新运行 Universal AutoResearch Skill

---

## Objective

修复 CodeX 通过系统代理连接 tmux-mcp 时的 HTTP 启动失败问题。根因：系统 HTTP 代理 (127.0.0.1:7890) 拦截对 127.0.0.1:8090 的请求，返回 502 空响应，导致 rmcp 客户端报 UnexpectedContentType(missing-content-type)。

> 策略师提示：任何实验方向都必须直接或间接服务于上述目标陈述。
> 如果实验计划与目标之间的因果链不清晰，视为无效计划。

---

## Baseline

- **基线命令**：`python3 reproduce.py`
- **基线值**：false bool
- **测量环境**：未指定
- **可复现性**：请确认基线命令可重复执行并得到稳定结果

---

## Metrics

- **Primary**: proxy_bypass_success (bool, higher_is_better)
- **Current Best**: false（动态更新，详见 Baseline 章节）

- **Secondary**:

  - existing_test_suite (pass/fail, higher_is_better)



---

## Measurement Harness / 测量 Harness

本项目进入长期循环前，必须先证明目标可以被稳定复测。Baseline 是起点，Measurement Harness 是每轮实验的测速仪。

- **目标类型**：cli_script
- **主观测信号**：走代理时 GET/POST /mcp 的 Content-Type 和状态码
- **测量命令**：
  ```bash
  python3 reproduce.py
  ```
- **复测方式**：重复 3 次；stable
- **推荐工具**：

  - shell

  - python3

- **已确认可用工具**：

  - shell

  - curl

  - python3

- **测量 artifacts**：

  - `reproduce.py stdout`



---

## Observability Contract / 可观测性契约

四层证据链必须同时存在；缺任一层都不能进入长期 AutoResearch 循环。

| 层级 | 证据 | 最低要求 |
|------|------|----------|
| Baseline Evidence | 基线证据 | reproduce.py 输出：走代理返回 502/MISSING content-type，不走代理正常 |
| Measurement Harness | 测量 Harness | reproduce.py 脚本模拟 CodeX 启动序列的 3 个 HTTP 请求 |
| Runtime Trace | 运行时轨迹 | 查看 `.ralph/current-events` 指向的当前事件文件、`.ralph/events*.jsonl`、`.ralph/agent/scratchpad.md`、`.ralph/history.jsonl` |
| Decision Ledger | 决策账本 | evaluator 必须写入 `proxy-bypass-fix-autoresearch.jsonl`，解释 keep / discard / blocked 的证据链 |

### Runtime Trace Paths


- `reproduce.py stdout`

- `proxy traffic log`


### Decision Ledger Required Fields

`autoresearch.jsonl` 每条记录必须包含以下观测相关字段：


- `experiment_id`

- `change`

- `proxy_bypass_success`

- `existing_tests_pass`

- `decision`


### Optional Diagnostics

以下能力是高级排障增强，不是默认 hard gate：


- HTTP 代理日志

- CodeX 启动日志


---

## Files in Scope



- src/transport/http.rs

- src/main.rs

- src/config.rs



---

## Off Limits



- 不能改成 stdio 模式

- 不能删除 HTTP 支持

- 不能改 127.0.0.1:8090 绑定地址

- 不能降协议版本 2025-03-26



---

## Constraints



- 只能修改 tmux-mcp 代码

- 必须保持 HTTP 模式

- 必须保持 127.0.0.1:8090 作为主绑定地址

- 保持协议版本 2025-03-26

- 保持无状态（无 session 管理）

- 所有已有测试必须通过



---

## Judge Rubric

### Criteria


- **主要指标改进** (权重 0.35): 改善幅度是否达到预期

- **次要指标影响** (权重 0.25): 是否引入副作用

- **代码质量** (权重 0.2): 可读性、可维护性、正确性

- **鲁棒性** (权重 0.2): 边界测试与极端场景表现


### Artifacts


- 若无明确捕获命令，评审员基于硬性指标 + 代码 diff 进行评分

### Scoring

- Pass threshold: 6.0
- Veto criteria: 4.0
- Weight: gate

---

## State Protocol / 运行状态协议

本项目的长期状态由外部文件承载，不依赖模型记忆或单次对话上下文。

### 状态文件

| 状态 | 文件 | 类型 | Owner | 更新时机 |
|------|------|------|-------|----------|
| 当前工作态 | `.ralph/agent/scratchpad.md` | Markdown | active Hat | 每轮处理前后 |
| 结构化实验账本 | `autoresearch.jsonl` | JSONL | evaluator | 每次 `experiment.evaluated` |
| 人类可读章程 | `proxy-bypass-fix-autoresearch.md` | Markdown | evaluator | 每次保留/丢弃决策后 |
| 事件事实 | `.ralph/events*.jsonl` | JSONL | Ralph / `ralph emit` | 每次事件发布 |

### JSONL Schema (autoresearch.jsonl)

每行一条实验记录，字段：
- `experiment_id`：实验序号
- `timestamp`：ISO-8601 时间戳
- `direction`：实验方向描述
- `hypothesis`：假设
- `changed_files`：变更文件列表
- `metrics.primary`：主指标（name, baseline, current, direction, improvement_pct）
- `measurement.result`：本轮 Measurement Harness 执行结果
- `measurement.artifacts`：stdout/stderr、截图、报告或 JSONL 等 artifact 路径
- `measurement.gaps`：未能观测或未能复测的缺口
- `review.total_score`：总分
- `review.judge_pass`：是否通过
- `review.vetoes`：否决原因列表
- `attack.enabled`：是否启用红队
- `attack.risk_score`：风险分
- `decision`：keep | yellow-keep | discard | blocked
- `reason`：决策原因
- `next_hint`：下一步建议

---

## What's Been Tried

> **本节由评估者自动更新。**
> 每次实验结束后，评估者将追加一行记录。
> 请勿手动删除或修改已有记录行。

| Run | Description | Metric | Status |
|-----|-------------|--------|--------|
| 0 | 基线测量 | false | baseline |
| 1 | IPv6 loopback [::1]:8090 额外绑定 | false | discarded |
| 2 | 0.0.0.0:8090 wildcard 额外绑定 | false | discarded |
| 3 | 代理环境检测 + NO_PROXY 警告 | false | discarded |

---

## Goal Review (Iteration 10)

### 触发条件
收到 `periodic.review` 事件（迭代 10），触发 Goal Review。

### 实验统计
- **总实验数**: 3
- **保留率**: 0/3 (0%)
- **指标趋势**: 持平（baseline false → 所有实验后仍 false）

### 信号检测
| 信号 | 检测结果 | 分析 |
|------|----------|------|
| 信号 A: 保留率 < 20% | ✓ 检测到 | 0% 保留率，远低于 20% 阈值 |
| 信号 B: 指标趋势未改善 | ✓ 检测到 | 所有实验后 proxy_bypass_success 仍为 false |
| 信号 C: 实验集中在同一维度 | ✓ 检测到 | 所有实验都尝试修改服务端绑定地址 |
| 信号 D: 黄灯保留 > 40% | ✗ 未检测到 | 无黄灯保留 |

### 根因确认
系统 HTTP 代理 (127.0.0.1:7890) 在 TCP 层拦截所有发往 127.0.0.1:* 的 HTTP 流量。服务端绑定地址无法绕过此拦截层，因为：
1. 代理匹配的是**目标地址 127.0.0.1**（任何端口），不是服务端绑定地址
2. 客户端（CodeX/rmcp）默认连接 127.0.0.1:8090，不会自动切换到 IPv6 或其他地址
3. 任何绑定到 127.0.0.1 的地址都会被拦截

### 评估
**目标定义合理但约束过于严格**，导致解空间为空：
- 约束"不改绑定地址"+"不改客户端" = 服务端代码无法解决代理拦截问题
- 代理在 TCP 层拦截，服务器根本收不到请求

### 建议
1. **继续当前目标** - 需要放宽约束（允许客户端 NO_PROXY 配置或 launchd 环境变量）
2. **调整目标** - 改为"提供清晰的诊断信息和配置指导"（已完成：实验 #3 的警告方案）
3. **停止循环** - 目标在当前约束下不可达

### 决策
emit `LOOP_COMPLETE`，报告诊断结果和可行解决方案（非服务端代码修改）。

---

## Meta-Notes（策略师经验积累）

> **本节由策略师自动更新。**
> 记录方向选择的效果，用于贝叶斯先验更新和跨轮次学习。

### 方向效果记录

<!-- 策略师自动追加 -->

### 失败模式总结

<!-- 记录重复出现的失败原因 -->

### 有效方向高亮

<!-- 记录经过验证的有效方向 -->

---

## Backlog（搁置的想法）

> 记录暂时不尝试但值得后续探索的方向。

### 待探索方向

-

### 待验证假设

-

### 潜在风险与待调查问题

-

---

> **文档结束**
> 最后更新时间：2026-05-12 01:33:43 UTC
## What's Been Tried

### Experiment #3
- **方向**: proxy_env_configuration
- **假设**: 通过代理检测和 NO_PROXY 警告指导可以解决代理拦截问题
- **变更**: 添加 `src/proxy.rs` 代理检测模块，服务启动时输出警告和配置指导
- **主要指标**: false → false (持平)
- **评审总分**: N/A (未执行评审)
- **红队风险分**: N/A
- **Measurement Harness**: passed (3次运行行为一致)
- **Runtime Trace**: 见 .ralph/events-20260512-013723.jsonl
- **决策**: discard
- **原因**: 警告方案不改善 primary metric。proxy_bypass_success 仍然是 false。这是一个代理配置问题，无法在服务端代码层面解决。
- **经验教训**: 在"不改客户端、不改绑定地址"的约束下，代理拦截问题无法通过服务端代码解决。

### Experiment #1
- **方向**: ipv6_loopback_bind
- **假设**: 绑定 [::1]:8090 可让客户端通过 IPv6 绕过代理
- **变更**: 在 127.0.0.1:8090 基础上额外绑定 [::1]:8090
- **主要指标**: false → false (持平，未改善)
- **决策**: discard
- **原因**: IPv6 路径存在但客户端仍连接 127.0.0.1:8090，代理拦截依然存在

### Experiment #2
- **方向**: wildcard_bind
- **假设**: 绑定 0.0.0.0:8090 可绕过代理
- **变更**: 额外绑定 0.0.0.0:8090
- **主要指标**: false → false (持平，未改善)
- **决策**: discard
- **原因**: 代理拦截所有发往 127.0.0.1 的流量，与服务端绑定地址无关
