






# proxy-bypass-fix — 启动指南

> 本文件由 Universal AutoResearch Skill 自动生成
> 生成时间：2026-05-12 01:33:43 UTC
> 对应实验章程：`proxy-bypass-fix-autoresearch.md`
> 对应配置文件：`proxy-bypass-fix-autoresearch.yml`
>
> 更完整的 Ralph CLI 命令参考见 Skill 安装目录下的 `references/ralph-cli-helper.md`
（通常位于 `~/.codex/skills/universal-autoresearch/references/ralph-cli-helper.md` 或 `~/.claude/skills/universal-autoresearch/references/ralph-cli-helper.md`）

---

## 0. 启动前准备检查清单 ✅

在运行 AutoResearch 循环之前，请确认以下所有项目：

- [ ] **ralph 已安装** — `ralph --version` 能输出版本号
- [ ] **AI 后端已安装** — 如 `claude --version` 或 `codex --version`（取决于你选定的后端 `claude`）
- [ ] **`PROMPT.md` 已生成且内容已确认** — 检查内容是否准确描述了你的任务
- [ ] **`ralph.yml` 已配置** — 已按 `RALPH_YML_GUIDE.md` 完成创建或合并
- [ ] **`autoresearch.jsonl` 已存在** — 由脚本自动初始化
- [ ] **基线命令可运行** — 手动执行 `python3 reproduce.py` 确认无报错
- [ ] **Measurement Harness 可复跑** — 手动执行 `python3 reproduce.py`，确认能记录退出码、stdout/stderr、主要指标和 artifact
- [ ] **四层证据链齐全** — Baseline Evidence、Measurement Harness、Runtime Trace、Decision Ledger 都已在 `proxy-bypass-fix-autoresearch.md` 中定义
- [ ] **Git 工作区干净** — `git status` 无未提交修改（建议先 commit）

**如果以上任何一项未打勾，请先处理后再启动循环。**

---

## 1. 生成文件清单

本次 Skill 为你生成了以下文件：

| 文件 | 类别 | 说明 | 是否必须 |
|------|------|------|---------|
| `proxy-bypass-fix-autoresearch.yml` | 生成器初始化 | AutoResearch 完整配置（Hat 编排 + 事件流） | **必须** |
| `proxy-bypass-fix-autoresearch.md` | 生成器初始化 | 实验章程（目标、基线、指标、禁区） | **必须** |
| `SETUP.md` | 生成器初始化 | 本文件 — 启动指南与故障排查 | 参考 |
| `PROMPT.md` | 生成器初始化 | ralph 启动时读取的初始任务提示词 | **必须** |
| `autoresearch.jsonl` | Agent 写入 | 实验历史记录（JSON Lines，初始为空） | **必须** |
| `RALPH_YML_GUIDE.md` | 生成器初始化 | ralph.yml 配置指南或合并建议 | **必须**（首次使用） |
| `.ralph/agent/scratchpad.md` | Ralph 提供 + Agent 写入 | 当前 active Hat 的思路、阻塞和下一步；ralph 负责注入，Agent/Hat 负责写入有效内容 | 运行时创建 |
| `.ralph/current-events` | Ralph 提供 | 当前事件内容快照（每事件周期更新） | 由 ralph 自动维护 |
| `.ralph/events*.jsonl` | Ralph 维护 | 事件历史记录 | 由 ralph 自动维护 |
| `.ralph/history.jsonl` | Ralph 维护 | Ralph 完整事件历史（可审计追溯） | 由 ralph 自动维护 |

**类别说明**：
- **生成器初始化**：由 Universal AutoResearch Skill 生成，一次性创建
- **Ralph 维护**：由 ralph 运行时自动创建和更新
- **Agent 写入**：由 Agent 在循环中持续写入

---

## 2. 配置 ralph.yml

ralph 运行时需要一个 `ralph.yml` 作为基础配置（backend、scratchpad 等）。

**你选定的后端**：`claude`（默认自动检测）
**你选定的运行模式**：`tui`


### 你的项目没有 ralph.yml — 需要创建

运行以下命令创建最小可用的 `ralph.yml`：

```bash
cat > ralph.yml << 'EOF'
cli:
  backend: "claude"
  prompt_mode: "arg"

event_loop:
  prompt_file: "PROMPT.md"
  starting_event: "experiment.start"
  completion_promise: "LOOP_COMPLETE"
  max_iterations: 10
  max_runtime_seconds: 14400

core:
  scratchpad:
    enabled: true
    path: .ralph/agent/scratchpad.md
  specs_dir: ".ralph/specs/"
EOF
```

创建后验证：
```bash
ralph preflight -c ralph.yml
```


更详细的配置说明见 `RALPH_YML_GUIDE.md`。

---

## 3. 最终启动命令 🚀

所有准备就绪后，使用以下命令启动 AutoResearch 循环：

```bash
# 标准启动（默认 TUI 观测模式）
ralph run -c proxy-bypass-fix-autoresearch.yml

# 如果你配置了 ralph.yml，也可以同时加载：
# ralph run -c ralph.yml -c proxy-bypass-fix-autoresearch.yml
```



---

## 4. 命名说明

ralph 已内置一个基础的 `autoresearch` preset（5 角色：策略师/实现者/基准测试员/评审员/评估者）。
**本 Skill 生成的是增强版配置**（8 角色 + 贝叶斯更新 + 红队对抗 + 正交实验 + 双环学习）。

为区分两者，生成的配置文件默认命名为 `proxy-bypass-fix-autoresearch.yml`，
避免与 ralph 内置 preset 混淆。

---

## 5. 启动前的健康检查（详细版）

```bash
# 1. 验证 ralph 已安装
ralph --version

# 2. 验证后端可检测到
ralph doctor

# 3. 预检查配置文件（强烈推荐首次运行前执行）
ralph preflight -c proxy-bypass-fix-autoresearch.yml

# 4. 查看 Hat 拓扑是否生成正确
ralph hats graph -c proxy-bypass-fix-autoresearch.yml --format unicode
```

---

## 6. Measurement Harness 复跑

启动长期循环前，先单独复跑测量 Harness，确认它能产出可审计证据。

```bash
python3 reproduce.py
```

最低记录要求：

- 退出码：命令成功或失败必须明确
- stdout/stderr：保留关键输出或日志路径
- 指标值：至少记录 `proxy_bypass_success`
- 复测次数：3 次
- Artifact：写入或引用 `measurement-results.jsonl`、stdout/stderr 日志、截图、报告或自定义路径

推荐 artifact：


- `reproduce.py stdout`


当前缺口和补跑建议：



---

## 7. 运行模式说明

| 模式 | 命令标志 | 适用场景 |
|------|----------|---------|
| TUI 观测 | 默认 | 本地开发，想实时看到 Hat 活动 |
| 自主模式 | `--autonomous` | CI/CD、后台运行、不需要交互 |
| 无 TUI | `--no-tui` | 需要看完整日志但不需要 TUI 交互 |
| RPC | `--rpc` | IDE 集成、机器可读接口 |

---

## 7. 如何观察循环状态

### 7.1 实时查看事件流

```bash
# 查看当前运行的事件历史（表格形式）
ralph events

# 只看最近 20 条
ralph events --last 20

# 过滤特定事件类型
ralph events --topic experiment.scored
ralph events --topic experiment.blocked

# JSON 格式输出（方便脚本解析）
ralph events --format json
```

### 7.2 查看策略师思路（Scratchpad）

```bash
# 策略师会实时记录思考过程到 scratchpad
cat .ralph/agent/scratchpad.md

# 或者实时跟踪
tail -f .ralph/agent/scratchpad.md
```

### 7.3 查看 Measurement Harness 结果

```bash
# 查看最近测量结果（如果 Harness 写入 JSONL）
cat measurement-results.jsonl | jq -s '.[-10:]'

# 按 artifact 路径继续查看 stdout/stderr、截图或报告
ls -lah measurement-* .ralph/diagnostics 2>/dev/null || true
```

### 7.4 查看实验历史和决策账本

实验记录会自动追加到 `proxy-bypass-fix-autoresearch.md` 的 "What's Been Tried" 章节，
以及 `autoresearch.jsonl`（每行一个 JSON）：

```bash
# 查看结构化的实验历史（需安装 jq）
cat autoresearch.jsonl | jq -s '.[-10:]'

# 只看最近的评分记录
cat autoresearch.jsonl | jq -s 'map(select(.event == "experiment.scored")) | .[-5:]'
```

### 7.4 查看策略师的 Meta-Notes

```bash
grep -A 20 "## Meta-Notes" proxy-bypass-fix-autoresearch.md
```

### 7.5 管理并行循环

```bash
# 列出所有循环
ralph loops list

# 查看特定循环日志
ralph loops logs <loop-id> --follow

# 查看循环差异
ralph loops diff <loop-id>

# 清理已完成/失败的循环
ralph loops prune
```

---

## 8. 如何安全中断与恢复

### 8.1 中断当前循环

```bash
# 在运行 ralph run 的终端按 Ctrl+C
# 退出码 130 表示被信号中断
```

中断后状态：
- 当前实验结果会被正常评估，状态保存在 `proxy-bypass-fix-autoresearch.md` 和 `autoresearch.jsonl` 中
- scratchpad 保留当前思路，恢复后可继续

### 8.2 恢复循环

```bash
# 从 scratchpad 恢复（ralph >= 0.5.0，若不可用请使用 ralph loops resume）
ralph run -c proxy-bypass-fix-autoresearch.yml --continue

# 查看当前 loop-id
ralph loops list

# 恢复特定 loop（若 --loop-id 不被支持，使用 ralph loops resume <ID>）
ralph run -c proxy-bypass-fix-autoresearch.yml --continue --loop-id <ID>
```

### 8.3 强制停止循环

```bash
# 查看循环列表
ralph loops list

# 停止特定循环
ralph loops stop <loop-id> --force

# 丢弃循环
ralph loops discard <loop-id> --yes
```

---

## 9. 状态恢复协议

如果 Ralph 进程中断或 Agent 上下文丢失，按以下顺序恢复：

1. **Git 状态** — 检查 `git status` 和 `git log`，确认代码改动
2. **事件记录** — 查看 `.ralph/current-events`、`.ralph/events*.jsonl` 和 `.ralph/history.jsonl` 了解最近事件
3. **当前思路** — 读取 `.ralph/agent/scratchpad.md` 了解上轮进展
4. **实验账本** — 读取 `autoresearch.jsonl` 了解历史实验
5. **章程摘要** — 读取 `proxy-bypass-fix-autoresearch.md` 了解项目目标

**推荐**：长时间自动实验应在干净 Git worktree 中运行，避免与人工改动冲突。

---

## 10. 如何调整参数后重启

### 10.1 修改配置

直接编辑 `proxy-bypass-fix-autoresearch.yml` 调整以下参数：

| 参数路径 | 说明 | 示例 |
|----------|------|------|
| `event_loop.max_iterations` | 总迭代轮数上限 | `50` |
| `event_loop.max_runtime_seconds` | 总运行时间上限（秒） | `28800` |
| `core.guardrails` | 全局约束 | 追加字符串到列表 |

**CLI 覆盖方式**（不修改文件）：

```bash
# 临时覆盖迭代次数
ralph run -c proxy-bypass-fix-autoresearch.yml --max-iterations 30

# 临时覆盖 scratchpad 路径
ralph run -c proxy-bypass-fix-autoresearch.yml -c core.scratchpad=.ralph/agent/v2.md
```

### 9.2 修改目标或指标

若需要调整目标、基线或评估标准，**必须重新运行 Universal AutoResearch Skill**，
因为它会触发苏格拉底追问流程重新验证假设。

### 9.3 重启循环

```bash
# 策略师会自动读取 proxy-bypass-fix-autoresearch.md 中的历史记录和 Meta-Notes，
# 从上次中断的地方继续。
ralph run -c proxy-bypass-fix-autoresearch.yml
```

---

## 11. 验证与调试

### 10.1 验证配置

```bash
# 标准预检查
ralph preflight -c proxy-bypass-fix-autoresearch.yml

# 严格模式（警告也视为失败）
ralph preflight -c proxy-bypass-fix-autoresearch.yml --strict

# 只看配置和 hooks
ralph preflight -c proxy-bypass-fix-autoresearch.yml --check config --check hooks

# JSON 输出（脚本解析）
ralph preflight -c proxy-bypass-fix-autoresearch.yml --format json
```

### 10.2 验证 Hat 配置

```bash
# 列出所有 Hat
ralph hats list -c proxy-bypass-fix-autoresearch.yml

# 查看特定 Hat 详情
ralph hats show strategist -c proxy-bypass-fix-autoresearch.yml

# 验证 Hat 配置有效性
ralph hats validate -c proxy-bypass-fix-autoresearch.yml

# 查看事件流图
ralph hats graph -c proxy-bypass-fix-autoresearch.yml --format unicode
ralph hats graph -c proxy-bypass-fix-autoresearch.yml --format mermaid
```

### 10.3 干跑（Dry Run）

```bash
# 不实际调用 AI，只展示配置和将要执行的流程
ralph run -c proxy-bypass-fix-autoresearch.yml --dry-run
```

### 10.4 环境诊断

```bash
# 全面诊断
ralph doctor -c proxy-bypass-fix-autoresearch.yml
```

---

## 12. 故障排查

### 11.1 预检查失败

```bash
# 如果 preflight 报告错误，先定位问题
ralph preflight -c proxy-bypass-fix-autoresearch.yml --format json

# 常见问题：
# - backend 检测失败 → 确认 AI CLI 已安装并在 PATH 中
# - hooks 命令不存在 → 检查 scripts/ 目录下的钩子脚本
# - paths 不存在 → 确认 scratchpad 的父目录已创建
```

### 11.2 "PROMPT.md not found" 错误

**原因**：ralph 启动时读取 `event_loop.prompt_file` 指向的文件，但该文件不存在。

**解决**：确认 `PROMPT.md` 已生成。如果没有，手动创建：
```bash
# 基于你的目标描述创建
cat > PROMPT.md << 'EOF'
# proxy-bypass-fix — AutoResearch 任务

修复 CodeX 通过系统代理连接 tmux-mcp 时的 HTTP 启动失败问题。根因：系统 HTTP 代理 (127.0.0.1:7890) 拦截对 127.0.0.1:8090 的请求，返回 502 空响应，导致 rmcp 客户端报 UnexpectedContentType(missing-content-type)。

## 关键上下文
- 主要指标: proxy_bypass_success (bool, higher_is_better)
- 基线命令: python3 reproduce.py
EOF
```

### 11.3 "No AI backend detected" 错误

**原因**：ralph 找不到你选定的 AI CLI 后端 `claude`。

**解决**：
```bash
# 安装对应后端（示例）
npm install -g @anthropic-ai/claude-code


# 然后手动指定后端运行
ralph run -c proxy-bypass-fix-autoresearch.yml --backend claude
```

### 11.4 实验连续崩溃

如果连续 3 次实验崩溃，评估者会自动停止循环。常见原因：

- **基线命令失效**：检查 `proxy-bypass-fix-autoresearch.md` 中的 Benchmark Command 是否仍可运行
- **环境变化**：依赖版本更新、系统配置变更
- **策略师方向错误**：策略师可能选择了不兼容的改动方向

排查命令：
```bash
# 查看最近失败的实验
ralph events --topic experiment.blocked --last 10

# 查看策略师当时的决策
ralph events --topic experiment.planned --last 10

# 检查 scratchpad
cat .ralph/agent/scratchpad.md
```

### 11.5 红队风险评分过高

若红队持续给出 `risk_score > 7`，导致大量黄灯保留：

1. 查看 `proxy-bypass-fix-autoresearch.md` 中的红队报告摘要
2. 判断是方案本身脆弱，还是红队过于敏感
3. 如确认方案脆弱，优先修复红队发现的风险点
4. 如认为红队过度敏感，可临时关闭红队（编辑 YAML 删除 `red_team_attacker` hat），但建议记录原因

### 11.6 DOE 协调员未生效

确认以下条件：
- `enable_doe: true`（输入 JSON）
- 参数空间 >= 3 维
- 策略师识别到参数调优场景并主动移交

若条件满足但未触发，检查策略师 Meta-Notes 中是否有 "DOE 移交失败" 的记录。

### 11.7 Git 回退失败

丢弃实验前必须先确认当前未提交改动全部属于本轮实验。若评估者报告回退失败，按以下顺序处理：

```bash
# 1. 先检查当前工作区状态
git status --porcelain

# 2. 安全确认：若只有本轮实验相关文件有改动，才执行回退
git checkout -- .

# 3. 若存在未知未提交改动，停止并报告 experiment.blocked
#    ——不允许用 git checkout -- . 覆盖用户未确认的改动

# 4. 若需要清理未跟踪文件（仅本轮实验产生的临时文件）
git clean -fd
```

**安全原则**：自动化实验只在干净 Git 基线或隔离 worktree 中才允许自动回滚。若检测到实验外未提交改动，评估者会停止并发布 `experiment.blocked`，说明需要用户介入。

如果你的循环运行在主工作区而非要一个独立实验 branch，建议使用 `ralph loops discard` 废弃当前循环，在干净 worktree 中重新启动。

### 11.8 终端乱码 / TUI 异常

```bash
# 禁用 TUI，使用纯文本模式
ralph run -c proxy-bypass-fix-autoresearch.yml --no-tui

# 禁用颜色输出
ralph run -c proxy-bypass-fix-autoresearch.yml --color never

# 使用 NO_COLOR 环境变量
NO_COLOR=1 ralph run -c proxy-bypass-fix-autoresearch.yml
```

---

## 13. 常用命令速查表

| 操作 | 命令 |
|------|------|
| 启动循环 | `ralph run -c proxy-bypass-fix-autoresearch.yml` |
| 自主模式 | `ralph run -c proxy-bypass-fix-autoresearch.yml --autonomous` |
| 恢复循环 | `ralph run -c proxy-bypass-fix-autoresearch.yml --continue` |
| 预检查 | `ralph preflight -c proxy-bypass-fix-autoresearch.yml` |
| 查看事件 | `ralph events --last 20` |
| 查看 Hat 图 | `ralph hats graph -c proxy-bypass-fix-autoresearch.yml --format unicode` |
| 查看 scratchpad | `cat .ralph/agent/scratchpad.md` |
| 干跑 | `ralph run -c proxy-bypass-fix-autoresearch.yml --dry-run` |
| 清理状态 | `ralph clean` |
| 诊断环境 | `ralph doctor` |
| 停止循环 | `ralph loops stop <id> --force` |
| 查看循环 | `ralph loops list` |

---

## 14. 注意事项

1. **不要在循环运行时手动修改代码**——实现者会覆盖你的修改。如有需求，先中断循环。
2. **定期提交基线版本**——建议每次保留成功实验后手动 `git commit`，保存关键里程碑。
3. **备份 `autoresearch.jsonl`**——这是完整的实验历史，丢失后策略师会失去长期学习记忆。
4. **双环学习时认真回答**——每 20 轮评估者会询问目标是否仍然正确，这是防止"在错误目标上越做越好"的关键机制。
5. **预检查不要跳过**——首次运行前务必执行 `ralph preflight`，可提前发现 80% 的配置问题。
6. **善用 `--dry-run`**——修改配置后先用干跑验证，避免浪费 AI 调用次数。
7. **PROMPT.md 是 ralph 的入口**——ralph 启动时会读取此文件作为初始上下文，务必确认内容准确。

---

*本指南由 Universal AutoResearch Skill 自动生成。如需调整，请重新运行 Skill 或手动编辑后确保与 `proxy-bypass-fix-autoresearch.yml` 同步。*
*更完整的 Ralph CLI 命令参考见 Skill 安装目录下的 `references/ralph-cli-helper.md`。*