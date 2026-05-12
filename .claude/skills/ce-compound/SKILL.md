---
name: ce-compound
description: Document a recently solved problem to compound your team's knowledge. 定制版本：强制 Lightweight 模式，无交互。
---

# /ce-compound（定制版）

> **定制版本**：强制使用 Lightweight 模式，不进行用户交互。
> 原版有 Full/Lightweight 选择，此定制版本默认 Lightweight 以确保自动调用时无阻塞。

## 执行步骤

1. **提取对话内容**：从对话历史中识别问题和解决方案
2. **分类**：读取 `references/schema.yaml` 和 `references/yaml-schema.md`，确定 track（bug vs knowledge）、category 和 filename
3. **写入文档**：创建 `docs/solutions/[category]/[filename].md`：
   - YAML frontmatter 包含 track 适当的字段
   - Bug track: Problem, root cause, 解决方案, 一个 prevention tip
   - Knowledge track: Context, guidance, 一个 applicability note
4. **跳过 specialized agent reviews** 以节省上下文

**输出示例：**
```
✓ Documentation complete (lightweight mode)

File created:
- docs/solutions/[category]/[filename].md
```

## 适用条件

- 问题已解决
- 解决方案已验证
- 非简单 typo 或明显错误

## 输出

写入 `docs/solutions/[category]/[filename].md`。

## 分类目录

Bug track:
- build-errors/, test-failures/, runtime-errors/, performance-issues/, database-issues/, security-issues/, ui-bugs/, integration-issues/, logic-errors/

Knowledge track:
- architecture-patterns/, design-patterns/, tooling-decisions/, conventions/, workflow-issues/, developer-experience/, documentation-gaps/, best-practices/
