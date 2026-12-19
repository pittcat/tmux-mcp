# Agent tooling design

This document records the behavior contracts of the agent-oriented tmux tools
exposed by `tmux-mcp-server`. It describes the shipped implementation; tests in
`tests/agent_tools.rs`, `tests/agent_unit.rs`, and `tests/config_env.rs` are the
executable reference.

## Synchronous execution

`run-command` sends one single-line shell command to the target pane and waits
for completion inside tmux. The wrapper is constructed as one literal line:

- POSIX shells (`bash`, `zsh`): `( <command> ); __tmux_mcp_s=$?; <set-option> "$__tmux_mcp_s"; <wait-for>`
- `fish`: `begin; <command>; end; set __tmux_mcp_s $status; <set-option> $__tmux_mcp_s; <wait-for>`

The exit status is written to a per-call pane option
`@tmux_mcp_status_<id>` and completion is signalled through the per-call channel
`tmux_mcp_r_<id>`. The daemon blocks on `tmux wait-for <channel>` with a
killable child process and a deadline derived from the effective timeout. On
completion it reads and unsets the pane option; on timeout it leaves the command
running and returns `timed_out: true` with `exit_status: null`. Visible pane
output is captured with `capture-pane -p -J`, filtered for internal wrapper
tokens (`__tmux_mcp_s`, `@tmux_mcp_status_`, `tmux_mcp_r_`), tail-truncated to
`maxLines`, and returned with truncation counts.

The command is restricted to a single line so the echoed wrapper stays one
logical row and can be filtered deterministically. Multiline or interactive
input uses `execute-command` (legacy async tracking) or `send-keys`.

All tmux invocations build an argv array and spawn the configured binary
directly; no `bash -c` or shell string concatenation is used. User-supplied
session/window names escape `#` as `##` before reaching tmux format-capable
commands. `TMUX_MCP_SHELL` selects the wrapper syntax; the existing
`execute-command` marker contract uses the same setting.

## Bounded waits and deterministic channels

Every wait is bounded by `TMUX_MCP_WAIT_MAX_SECONDS` (default 30.0, clamped to
`[1.0, 120.0]`; invalid values warn and fall back to 30.0). A caller timeout
larger than the ceiling is clamped, not rejected, and the result reports the
value actually enforced in `effective_timeout`.

`wait-for-text` polls the pane and matches only output written after the call
started. At entry it records the absolute grid anchor `history_size + cursor_y`,
the content of the entry cursor row and everything below it, and whether a
success pattern was already visible. Each tick captures from the anchor and
drops rows whose content was in the entry snapshot. `stop` patterns win
same-tick ties over success patterns. If the pane is on the alternate screen,
matching is skipped for the duration and a timeout is reclassified as
`alternate_screen`. History shrinkage below the entry baseline (`clear-history`
or rollover trim where pane height did not grow) fails with an explicit
re-arm/use-channel message; a respawned or dead pane invalidates the anchor.

`wait-for-channel` blocks directly on `tmux wait-for <channel>` under the same
ceiling and is the deterministic synchronization path for commands the caller
composes. Both wait tools report `timed_out`/`outcome` as structured results
rather than spawning background tasks.

## Observation cursors and tail preservation

`snapshot-pane` reads geometry, cursor, mode, scroll, history size, process, and
alternate-screen flags in one fixed `display-message` call, then captures the
visible screen and tail-truncates it to `maxLines` (default 500; `null`
disables).

`capture-since` returns an opaque cursor
(`capture-since-v1:` + URL-safe base64 JSON) carrying the pane id, pane pid,
history size, pane height, absolute anchor, and hashes of the cursor row and
rows below it. The first call returns visible content plus a cursor; subsequent
calls return only rows not represented by the cursor. The cursor is validated
for format/version/fields and pane identity. A pane death, respawn, cleared
history, or trimmed anchor returns a fresh visible capture with
`lines_missed: true` when recovery is possible, or an error when the pane
identity changed.

Terminal content is always truncated from the tail (oldest rows dropped) because
the active prompt and latest output live at the bottom. `limit_lines` preserves
lines and reports dropped line/byte counts; single-line byte truncation walks
UTF-8 character boundaries. `limit_tool_result` is the response-size backstop:
when a serialized result exceeds `TMUX_MCP_MAX_RESPONSE_BYTES` (default 131072),
it drops structured content and keeps the tail of the text payload while
preserving `isError` and `_meta`.

## Toolsets are inventory, not containment

Tools belong to one of four unordered toolsets:

| Toolset | Meaning |
| --- | --- |
| `inspect` | Requests tmux state or terminal output, or renders local text; built-in operation does not pass caller input as a shell command. |
| `manage` | Changes tmux-managed structure, presentation, staging, or coordination state without supplying a shell command or pane input. |
| `execute` | Starts or drives pane processes, writes raw input, or stores state that can control later execution. |
| `teardown` | Deletes tmux objects or retained staging state. |

`TMUX_MCP_TOOLSETS` (default `inspect,manage,execute`), `TMUX_MCP_TOOLS`, and
`TMUX_MCP_EXCLUDE_TOOLS` filter the advertised and callable tool surface.
Exclusion wins over every enable; unknown toolset or tool names fail startup.
Resources, prompts, and reads of command results remain available even when
toolsets are empty.

Filtering is inventory and call-surface configuration, not containment. An
enabled `execute` tool can type anything a pane's shell can run, and tmux
configuration (`command-alias`, hooks, status formats) can add effects to any
tmux command. `teardown` intentionally excludes `kill-server` from the default
surface. The self-kill guard additionally refuses `kill-pane`, `kill-window`,
`kill-session`, and `kill-server` when the daemon process itself is running
inside the target tmux pane/window/session/server, comparing the `TMUX` socket
path (with conservative blocking when the caller's socket cannot be
determined).

## Protocol behavior

`initialize` advertises `tools`, `resources`, and `prompts`, and returns
`instructions` capped at 2048 UTF-8 bytes (with the caller pane context appended
when `TMUX_PANE` is set). Every tool spec in the single registry source
(`src/mcp/registry.rs`) carries a title, description, inputSchema,
outputSchema, and all four annotation hints; both `/mcp` and legacy REST routes
serve the same catalog and disabled-tool checks.

Tool failures after dispatch return a normal `tools/call` result with
`isError: true`, a text message, and `_meta` containing `tmuxMcp/errorType`,
`expected` (agent-correctable vs operator/system fault), and an optional
`suggestion` for discovery errors. Protocol-level failures (unknown method,
missing tool name, malformed JSON, disabled tool) remain JSON-RPC errors.
Legacy REST routes keep their HTTP status mapping.

`call-read-tools-batch` runs up to 1000 `inspect` operations serially. It
rejects nested batches, non-inspect tools, and self-bounded wait tools so a
batch cannot multiply the wait ceiling; per-row failures honor
`onError: stop|continue`. Oversized batch results elide nested payloads with
`response_truncated` metadata before the outer response backstop applies.
Prompt recipes (`run_and_wait`, `diagnose_failing_pane`, `build_dev_workspace`,
`interrupt_gracefully`) and `tmux://` resource templates share the same concepts.
