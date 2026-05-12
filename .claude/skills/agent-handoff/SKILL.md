---
name: agent-handoff
description: Generate a handoff document for the next AI agent who will continue the current task. Use when Codex needs to preserve current state, completed work, attempted paths, file changes, blockers, and concrete next steps in Markdown under ./docs/handoff/, including requests such as "写交接文档", "生成 handoff", "给下一个 agent 的交接", or "write a handoff for the next agent".
---

# Agent Handoff

## Overview

Create a continuation-focused handoff document for the next AI agent, not a user-facing summary.
Write the document into the current project at `./docs/handoff/{yymmdd-HHMM}-handoff.md`.

## Output Contract

1. Create `./docs/handoff/` if it does not exist.
2. Name the file with the local current time to the minute: `{yymmdd-HHMM}-handoff.md`.
3. Write for an agent that cannot see the full prior context.
4. Preserve the required section order and headings from `references/handoff-spec.md`.
5. If a section has no confirmed facts, write `暂无`, `未确认`, or `推测` instead of omitting the heading.

## Workflow

1. Reconstruct the current state from the conversation, workspace, `git status`, relevant diffs, commands run, and generated artifacts.
2. Separate confirmed facts from inference and mark uncertain items explicitly.
3. Capture concrete file paths, commands, modules, decisions, validation status, blockers, and dead ends.
4. Write the handoff using the exact section order from `references/handoff-spec.md`.
5. Re-read once and remove fluff, user-facing narration, and vague statements.

## Writing Rules

- Optimize for continuation speed, not polish.
- Prefer concrete filenames, commands, identifiers, and decision rationales.
- Record both successful paths and dead ends when they reduce future investigation cost.
- Mention modified files even when only one file changed. If none changed, say `本轮未修改文件`.
- Keep the document specific and directly actionable.

## Reference Files

Read `references/handoff-spec.md` before writing the handoff. Treat it as the source of truth for required headings, mandatory content, and wording constraints.

## Trigger Examples

Use this skill for requests like:

- "生成一份给下一个 Agent 的交接文档。"
- "把这轮工作整理成 handoff。"
- "Write a handoff for the next AI agent."
- "Summarize the current task for whoever picks it up next."
