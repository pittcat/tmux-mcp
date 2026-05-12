# Configuration Audit Report

- **Audit Version**: 1.0
- **Timestamp**: 2026-05-12T01:34:38.250017+00:00

## Audited Files

- YAML Config: `/Users/pittcat/Dev/Rust/tmux-mcp/proxy-bypass-fix-autoresearch.yml`
- MD Charter: `/Users/pittcat/Dev/Rust/tmux-mcp/proxy-bypass-fix-autoresearch.md`
- Setup Guide: `/Users/pittcat/Dev/Rust/tmux-mcp/SETUP.md`

## Summary

| Metric | Value |
|--------|-------|
| Total Checks | 56 |
| Passed | 53 |
| Warnings | 3 |
| Failed | 0 |
| **Overall Status** | **WARNING** |

---

## Detailed Results

### ralph_structural_integrity

✅ **no_wrapper_key** — `PASS`

No 'ralph_config' wrapper key at top level


✅ **hats_is_mapping** — `PASS`

'hats' is a mapping (dict)


✅ **events_top_level** — `PASS`

'events' is a top-level key and not nested inside 'event_loop'


✅ **event_loop_keys_valid** — `PASS`

All event_loop keys are valid


✅ **cli_keys_valid** — `PASS`

All cli keys are valid


✅ **core_keys_valid** — `PASS`

All core keys are valid


✅ **no_unknown_top_level_keys** — `PASS`

All top-level keys are valid


✅ **ralph_cli_available** — `PASS`

ralph found: /Users/pittcat/.cargo/bin/ralph


✅ **ralph_preflight** — `PASS`

ralph preflight passed

```json
{
  "stdout_preview": "Preflight checks for /Users/pittcat/Dev/Rust/tmux-mcp/proxy-bypass-fix-autoresearch.yml\n\n  OK   config   Configuration valid\n  OK   hooks    Hooks validation passed (1 hook(s))\n  OK   backend  Backend CLI available (claude)\n  OK   telegram RObot disabled (skipping)\n  WARN git      Working tree has uncommitted changes\n      Commit or stash changes before running for clean diffs\n  OK   paths    Workspace paths accessible\n  OK   tools    Required tools available (git)\n  OK   specs    No spec files "
}
```

⚠️ **ralph_preflight_strict** — `WARN`

ralph preflight --strict failed due to git dirty state (environment warning, NOT a config error). Config structure is valid. Consider committing changes and retrying.

```json
{
  "stdout_preview": "Preflight checks for /Users/pittcat/Dev/Rust/tmux-mcp/proxy-bypass-fix-autoresearch.yml\n\n  OK   config   Configuration valid\n  OK   hooks    Hooks validation passed (1 hook(s))\n  OK   backend  Backend CLI available (claude)\n  OK   telegram RObot disabled (skipping)\n  WARN git      Working tree has uncommitted changes\n      Commit or stash changes before running for clean diffs\n  OK   paths    Workspace paths accessible\n  OK   tools    Required tools available (git)\n  OK   specs    No spec files found (skipping)\n\nResult: FAIL (1 warning(s))\nNote: strict mode treats warnings as failures.",
  "stderr_preview": ""
}
```

✅ **ralph_hats_validate** — `PASS`

ralph hats validate passed

```json
{
  "stdout_preview": "Hat Topology Validation\n=======================\n\nHats: 5 configured\nEntry: task.start -> experiment.start\n\nChecks:\n  [ok] Starting event 'experiment.start' has subscriber (Strategist)\n  [ok] No dead-end hats\n\nResult: Valid"
}
```

✅ **ralph_hooks_validate** — `PASS`

ralph hooks validate passed

```json
{
  "stdout_preview": "Hooks validation for /Users/pittcat/Dev/Rust/tmux-mcp/proxy-bypass-fix-autoresearch.yml\n\nHooks enabled: true\nHooks checked: 1\nDiagnostics: none\n\nResult: PASS"
}
```

### event_flow_integrity

✅ **starting_event_exists** — `PASS`

starting_event is defined: 'experiment.start'


✅ **completion_promise_exists** — `PASS`

completion_promise is defined: 'LOOP_COMPLETE'


✅ **completion_promise_reachable** — `PASS`

'LOOP_COMPLETE' is reachable from 'experiment.start'

```json
{
  "reachable_events": [
    "LOOP_COMPLETE",
    "experiment.blocked",
    "experiment.evaluated",
    "experiment.measured",
    "experiment.planned",
    "experiment.ready",
    "experiment.scored",
    "experiment.start"
  ]
}
```

✅ **no_unreachable_triggers** — `PASS`

All hat triggers are reachable from starting_event


⚠️ **no_isolated_events** — `WARN`

Events exist that are not reachable from starting_event: ['periodic.review']. These may form isolated cycles or dead loops.

```json
{
  "isolated_events": [
    "periodic.review"
  ]
}
```

✅ **no_dead_ends** — `PASS`

All reachable events can eventually reach completion_promise


### hat_dependency_consistency

✅ **trigger_production_balance** — `PASS`

Every trigger is produced by at least one hat (or is starting_event)


✅ **publish_consumption_balance** — `PASS`

Every publish is consumed by at least one hat (or is completion_promise)


✅ **hat_field_completeness** — `PASS`

All hats have non-empty name, description, triggers, publishes, and instructions


✅ **completion_promise_publisher** — `PASS`

At least one hat publishes 'LOOP_COMPLETE'


### metric_computability

✅ **primary_metric_defined** — `PASS`

Primary metric defined: proxy_bypass_success (bool, higher_is_better)


✅ **secondary_metrics_valid** — `PASS`

All 1 secondary metric(s) have name, unit, and direction


✅ **baseline_command_exists** — `PASS`

Baseline command found (20 chars)


✅ **baseline_command_format** — `PASS`

Baseline command format looks reasonable


✅ **metrics_consistency** — `PASS`

Primary metric direction is valid: 'higher_is_better'


### guardrail_enforceability

✅ **guardrails_non_empty** — `PASS`

Guardrails list contains 16 item(s)


✅ **max_iterations_positive** — `PASS`

max_iterations = 10 (> 0)


✅ **max_runtime_positive** — `PASS`

max_runtime_seconds = 14400 (> 0)


✅ **max_iterations_reasonable** — `PASS`

max_iterations (10) is within reasonable range [5, 10000]


✅ **max_runtime_reasonable** — `PASS`

max_runtime_seconds (14400) is within reasonable range [60, 864000]


✅ **key_guardrails_present** — `PASS`

All 4 recommended guardrail keywords are present


### cross_file_consistency

✅ **project_name_filename_match** — `PASS`

YAML filename 'proxy-bypass-fix-autoresearch.yml' follows expected naming pattern (<project>-autoresearch.yml)

```json
{
  "inferred_project_name": "proxy-bypass-fix"
}
```

✅ **hats_match_md_roles** — `PASS`

All 5 hat(s) are referenced in MD or SETUP.md


✅ **setup_refers_correct_yaml** — `PASS`

SETUP.md references YAML filename 'proxy-bypass-fix-autoresearch.yml'


✅ **setup_refers_correct_md** — `PASS`

SETUP.md references MD filename 'proxy-bypass-fix-autoresearch.md'


✅ **metrics_match_between_files** — `PASS`

All 2 metric(s) have valid directions


✅ **baseline_value_present** — `PASS`

autoresearch.md contains baseline value: 'false（动态更新，详见 Baseline 章节）'


✅ **judge_thresholds_present** — `PASS`

Judge pass threshold defined: 6.0


### experimental_design_soundness

✅ **baseline_reproducible** — `PASS`

Baseline command contains 1 executable line(s)


✅ **success_criteria_defined** — `PASS`

Success criterion defined: judge pass threshold = 6.0


✅ **iteration_limit_reasonable** — `PASS`

max_iterations (10) is within reasonable bounds


✅ **has_constraints_or_forbidden** — `PASS`

Configuration defines constraints or forbidden items


### state_externalization_contract

✅ **yaml_scratchpad_enabled** — `PASS`

core.scratchpad.enabled is true


✅ **setup_observability** — `PASS`

SETUP.md contains scratchpad, autoresearch.jsonl, and recovery instructions


✅ **md_protocol** — `PASS`

autoresearch.md contains State Protocol section and mentions autoresearch.jsonl


✅ **evaluator_ledger** — `PASS`

evaluator hat instructions mention autoresearch.jsonl


✅ **hat_scratchpad_duties** — `PASS`

All main hats mention scratchpad: ['strategist', 'implementer', 'evaluator']


✅ **unsafe_rollback** — `PASS`

No unconditional git checkout -- . found in evaluator/SETUP


### measurement_observability_contract

✅ **baseline_evidence** — `PASS`

Baseline Evidence includes command, value, and reproducibility guidance


✅ **measurement_harness** — `PASS`

Measurement Harness is documented with command, rerun guidance, and artifacts


✅ **runtime_trace** — `PASS`

Runtime Trace documents current-events, events JSONL, scratchpad, and history


✅ **decision_ledger** — `PASS`

Decision Ledger schema includes measurement result, artifacts, decision, reason, and next_hint


✅ **hat_observability_duties** — `PASS`

Benchmarker and evaluator carry measurement and ledger duties


⚠️ **advanced_diagnostics_optional** — `WARN`

Optional diagnostics/session recording guidance is missing or partial


---

*Report generated by scripts/audit_config.py*