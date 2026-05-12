# proxy-bypass-fix — ralph.yml 配置指南

> 本文件由 Universal AutoResearch Skill 自动生成
> 生成时间: 2026-05-12 01:33:43 UTC

---

## 你的项目没有 ralph.yml

Skill 建议你创建一个最小可用的 `ralph.yml`。以下是模板：

```yaml
cli:
  backend: "claude"
  prompt_mode: "arg"

event_loop:
  prompt_file: "PROMPT.md"
  starting_event: "experiment.start"
  completion_promise: "LOOP_COMPLETE"
  max_iterations: 500
  max_runtime_seconds: 28800

core:
  scratchpad:
    enabled: true
    path: .ralph/agent/scratchpad.md
  specs_dir: ".ralph/specs/"
```

### 创建步骤

```bash
# 在项目根目录创建 ralph.yml
cat > ralph.yml << 'EOF'
cli:
  backend: claude
  prompt_mode: arg

event_loop:
  prompt_file: PROMPT.md
  starting_event: experiment.start
  completion_promise: LOOP_COMPLETE
  max_iterations: 500
  max_runtime_seconds: 28800

core:
  scratchpad:
    enabled: true
    path: .ralph/agent/scratchpad.md
  specs_dir: ".ralph/specs/"
EOF
```

## Skills 配置

你的项目目前没有开启 auto_inject 的 skills。

预设 skills 文件已复制到 `.claude/skills/` 目录，可在 Claude Code 中按需加载。

如果需要开启 auto_inject，在 `ralph.yml` 中添加：

```yaml
skills:
  overrides:
    <skill-name>:
      auto_inject: true
```

## 验证配置

```bash
# 验证 ralph.yml 格式
ralph preflight -c ralph.yml

# 验证 autoresearch 配置
ralph preflight -c proxy-bypass-fix-autoresearch.yml
```

---

*本指南由 Universal AutoResearch Skill 自动生成。如需调整，请修改后确保与 `{project_name}-autoresearch.yml` 同步。*
