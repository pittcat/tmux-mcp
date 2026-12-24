---
name: tmux-mcp-dev
description: "Contribute to the tmux-mcp / tmux-mcp-server Rust repository: locate tool definitions in src/mcp/registry.rs and handlers, tmux execution in src/tmux/, state in src/state/, transport in src/transport/http.rs, and update contract tests such as tool_contract.rs, command_lifecycle.rs, and streamable_http.rs. Use only when the target workspace is the tmux-mcp-server package or when modifying tmux MCP server tools, protocol behavior, or configuration. Do not use for ordinary Rust projects or for merely operating tmux through the installed MCP server. 仅当目标工作区是 tmux-mcp-server 包，或需要修改 tmux MCP 服务器的工具定义、协议行为、配置和契约测试时使用；普通 Rust 项目或仅通过 MCP 操作 tmux 时不要使用。"
---

# tmux-mcp Server Developer

Work only after confirming the target is the tmux-mcp Rust server package.

## Confirm the repository

1. Read the target `Cargo.toml`. The package name must be `tmux-mcp-server` and the library crate is `tmux_mcp_server`.
2. Confirm the expected source anchors exist: `src/mcp/registry.rs`, `src/mcp/handlers/`, `src/tmux/`, `src/state/`, and `src/transport/http.rs`.
3. If the package is not `tmux-mcp-server`, stop and do not apply this skill; the user is in an unrelated Rust project.

When this skill was installed globally and you are working in another workspace, locate the source explicitly before editing:

```bash
rg -l '^name = "tmux-mcp-server"$' -g Cargo.toml .
cargo metadata --format-version 1 --no-deps
```

If the server source is not in the current workspace, ask the user for the repository path instead of guessing.

## Architecture map

- `src/mcp/registry.rs`: single tool catalog, names, schemas, output schemas, annotations, toolsets. Add or change tool metadata and input/output schemas here.
- `src/mcp/handlers/`: shared dispatch and per-domain tool handlers. Runtime state includes the bounded command registry, config, and caller identity.
- `src/mcp/tool_result.rs`: `CallToolResult`, structured content, error `_meta`, result byte limiting, argument redaction.
- `src/mcp/toolset.rs` and `Config::is_tool_enabled` (`src/config.rs`): `inspect`, `manage`, `execute`, `teardown`; teardown tools (the four kill tools) stay disabled by default. Explicit `exclude_tools` > explicit `tools` > toolset defaults; `tools/list`, direct call, batch, legacy REST, and `initialize` `enabledToolCount` must agree.
- `src/tmux/client.rs` and `src/tmux/service.rs`: argv-only tmux execution, socket targeting (`-L`/`-S`), output parsing. Never build shell command strings from user input.
- `src/tmux/parser.rs`: per-request random ASCII separator formats and strict parsers returning `TmuxFormatError` on malformed rows (never drop bad lines into partial lists).
- `src/tmux/command.rs`: `execute-command`, `run-command`, and command result tracking.
- `src/tmux/pane_state.rs`, `capture_since.rs`, `wait.rs`: snapshot state, cursors, waits, truncation.
- `src/tmux/safety.rs`: caller identity and fail-closed self-kill protection across all session windows and non-active panes.
- `src/state/command_registry.rs`: bounded command state with TTL.
- `src/transport/http.rs`: stateless Streamable HTTP `/mcp`, legacy REST routes, JSON-RPC handlers, `initialize` instructions/capabilities, tool filtering, resources, prompts. Tool schemas must be shared, not duplicated in transport code.
- `src/config.rs`: environment variables, defaults, validation, socket targeting.

## Change workflow

1. Read `src/mcp/registry.rs`, the relevant handler, the tmux/client layer, and existing contract tests before editing.
2. Change the tool catalog and handler together. Keep `/mcp` and legacy REST parity; both must dispatch through the same catalog.
3. Keep tmux invocations argv-only. Use `TmuxClient`, explicit target arguments, and safe format delimiters; never interpolate names into shell strings or tmux format strings without escaping.
4. Return structured results with output schemas and stable snake_case fields; tool errors should produce `isError: true` with agent-correctable `_meta` guidance.
5. Update existing contract tests and add focused tests for changed behavior. Do not weaken or delete contract assertions to make a change pass.

## Contract tests

- `tests/tool_contract.rs`: tool catalog, schemas, annotations, names, contract shape.
- `tests/command_lifecycle.rs`: `execute-command`/`get-command-result` lifecycle.
- `tests/command_registry_limits.rs`: registry bounds and TTL.
- `tests/streamable_http.rs`: JSON-RPC `initialize`, tool filtering, `tools/call` results and errors, headers, notifications.
- `tests/agent_tools.rs` and `tests/agent_unit.rs`: agent-facing tools, cursors, waits, limits, history, batching.
- `tests/parser_contract.rs` and `tests/service_contract.rs`: parsing separators, argv construction, escaping.
- `tests/config_env.rs`: environment configuration.
- `tests/location_*.rs`: historical pane location and read-only behavior.
- `tests/resource_contract.rs` and `tests/protocol_contract.rs`: resources and protocol compatibility.

## Verification

Run the narrowest relevant tests while iterating, then before finishing:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

If a tmux-dependent test fails, verify the installed tmux version and test environment before changing code. Report commands actually run and any pre-existing failures separately.
