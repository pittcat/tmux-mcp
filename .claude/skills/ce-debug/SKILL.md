---
name: ce-debug
description: 'Systematically find root causes and fix bugs. Use when debugging errors, investigating test failures, reproducing bugs from issue trackers (GitHub, Linear, Jira), or when stuck on a problem after failed fix attempts. Also use when the user says ''debug this'', ''why is this failing'', ''fix this bug'', ''trace this error'', or pastes stack traces, error messages, or issue references.'
argument-hint: "[issue reference, error message, test path, or description of broken behavior]"
---

# Debug and Fix

Find root causes, then fix them. This skill investigates bugs systematically — tracing the full causal chain before proposing a fix.

> **定制版本**：默认使用 "Diagnosis only"，不进行用户交互。
> 诊断完成后直接输出结果，不进入修复流程。

<bug_description> #$ARGUMENTS </bug_description>

## Core Principles

1. **Investigate before fixing.** Do not propose a fix until you can explain the full causal chain from trigger to symptom with no gaps. "Somehow X leads to Y" is a gap.
2. **Predictions for uncertain links.** When the causal chain has uncertain or non-obvious links, form a prediction — something in a different code path or scenario that must also be true. If the prediction is wrong but a fix "works," you found a symptom, not the cause.
3. **One change at a time.** Test one hypothesis, change one thing.
4. **When stuck, diagnose why — don't just try harder.**

## Execution Flow

| Phase | Name | Purpose |
|-------|------|---------|
| 0 | Triage | Parse input, fetch issue if referenced, proceed to investigation |
| 1 | Investigate | Reproduce the bug, trace the code path |
| 2 | Root Cause | Form hypotheses with predictions, test them, output diagnosis |

---

### Phase 0: Triage

Parse the input and reach a clear problem statement.

**If the input references an issue tracker**, fetch it:
- GitHub (`#123`, `org/repo#123`, github.com URL): Parse the issue reference from `<bug_description>` and fetch with `gh issue view <number> --json title,body,comments,labels`.
- Other trackers: Attempt to fetch using available MCP tools or by fetching the URL content. If the fetch fails — ask the user to paste the relevant issue content.

Read the full conversation — the original description AND every comment. Extract reported symptoms, expected behavior, reproduction steps, and environment details. Then proceed to Phase 1.

**Everything else** (stack traces, test paths, error messages, descriptions of broken behavior): Proceed directly to Phase 1.

**Questions:**
- Do not ask questions by default — investigate first
- Only ask when a genuine ambiguity blocks investigation and cannot be resolved by reading code or running tests

---

### Phase 1: Investigate

#### 1.1 Reproduce the bug

Confirm the bug exists and understand its behavior. Run the test, trigger the error, follow reported reproduction steps.

- **Does not reproduce after 2-3 attempts:** Try different conditions
- **Cannot reproduce at all in this environment:** Document what was tried and what conditions appear to be missing

#### 1.2 Verify environment sanity

- Correct branch checked out
- Dependencies installed
- Expected runtime version
- Required env vars present
- No stale build artifacts

#### 1.3 Trace the code path

Read the relevant source files. Follow the execution path from entry point to where the error manifests. Trace backward through the call chain:

- Start at the error
- Ask "where did this value come from?" and "who called this?"
- Keep going upstream until finding the point where valid state first became invalid

As you trace:
- Check recent changes: `git log --oneline -10 -- [file]`
- If the bug looks like a regression, use `git bisect`

---

### Phase 2: Root Cause

*Investigate before fixing. Do not propose a fix until you can explain the full causal chain.*

Read `references/anti-patterns.md` before forming hypotheses.

**Assumption audit:** List the concrete "this must be true" beliefs your understanding depends on. For each, mark *verified* or *assumed*.

**Form hypotheses** ranked by likelihood. For each, state:
- What is wrong and where (file:line)
- The causal chain: how the trigger leads to the observed symptom, step by step
- **For uncertain links**: a prediction — something in a different code path that must also be true

When the causal chain is obvious and has no uncertain links (missing import, clear type error), the chain explanation itself is sufficient.

**Causal chain gate:** Do not proceed until you can explain the full causal chain from trigger to symptom with no gaps.

#### Present findings

Once the root cause is confirmed, output the diagnosis summary:

```
## Debug Summary
**Problem**: [What was broken]
**Root Cause**: [Full causal chain, with file:line references]
**Recommended Tests**: [Tests to add/modify to prevent recurrence]
**Confidence**: [High/Medium/Low]
```

#### Smart escalation

If 2-3 hypotheses are exhausted without confirmation:

| Pattern | Diagnosis | Next move |
|---------|-----------|-----------|
| Hypotheses point to different subsystems | Architecture/design problem | Present findings, suggest `/ce-brainstorm` |
| Evidence contradicts itself | Wrong mental model | Re-read the code path without assumptions |
| Works locally, fails in CI/prod | Environment problem | Focus on env differences |

Present the diagnosis to the user before proceeding.