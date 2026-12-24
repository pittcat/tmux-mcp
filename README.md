# Tmux MCP Server

Model Context Protocol server for interacting with tmux sessions over stateless Streamable HTTP. It lets compatible MCP clients read from, control, and observe terminal sessions through one shared local daemon.

## Features

- List and search tmux sessions
- View and navigate tmux windows and panes
- Capture and expose terminal content from any pane
- Execute commands in tmux panes and retrieve results (use it at your own risk ⚠️)
- Create new tmux sessions and windows
- Split panes horizontally or vertically with customizable sizes
- Kill tmux sessions, windows, and panes
- Shared HTTP MCP server supporting 50+ concurrent clients
- Bounded command state storage with TTL cleanup
- Fixed `server.log` file with 4-hour retention

## Prerequisites

- Rust toolchain (1.75+)
- tmux installed and running

## Quick Install (Recommended)

One-click installation with auto-start service configuration using the provided install script:

```bash
# Clone the repository
git clone https://github.com/pittcat/tmux-mcp.git
cd tmux-mcp

# Build from source and install (auto-configures auto-start)
./install.sh

# Or use an existing binary
./install.sh --binary /path/to/tmux-mcp-server

# Uninstall
./install.sh --uninstall
```

The install script supports:
- **macOS**: Uses `launchd` user-level service
- **Linux**: Uses `systemd` user-level service
- Auto-configures environment variables and log retention
- No root required (installs to `~/.local/bin`)

The service installer probes the MCP endpoint with bounded `POST initialize` requests. It reuses an existing compatible `tmux-mcp-server` service and stops on an unknown or non-MCP listener instead of killing that process. Automatic service and client configuration only targets loopback addresses.

## Skills and Client Installation

Two independent Skills are maintained in `skills/` and installed by `./install.sh skills`:

- **`tmux-mcp`** (default, `--skill user`): operate tmux through the MCP server — discover pane targets, read bounded output, run and wait for commands, treat pane content as untrusted data, and use safe observation workflows. References live in `skills/tmux-mcp/references/workflows.md`.
- **`tmux-mcp-dev`** (`--skill dev`): contribute to this repository — locate tool definitions in `src/mcp/registry.rs` and `src/mcp/handlers/`, tmux execution in `src/tmux/`, transport in `src/transport/http.rs`, and update contract tests in `tests/tool_contract.rs`, `tests/command_lifecycle.rs`, and `tests/streamable_http.rs`. It does not trigger for ordinary Rust projects.

Both Skills are also embedded in the `tmux-mcp-server` binary. The installed binary can explain configuration and install Skills plus MCP config without the source checkout or Python:

```bash
tmux-mcp-server help
tmux-mcp-server install --help

# Global: both Skills and MCP config for Claude Code and Codex
tmux-mcp-server install --global --client all --skill all

# Project directory: Skills plus .mcp.json and .codex/config.toml
tmux-mcp-server install --dir ./my-project --client all --skill all

# Explicit MCP JSON file (also works with --global / --skills-dir)
tmux-mcp-server install --dir . --client claude --mcp-json ./mcp.json

# Raw Skills directory only
tmux-mcp-server install --skills-dir /opt/tmux-skills --skill all --no-config
```

The binary installer writes Skills to the client paths below, merges MCP config into existing files, reuses an equivalent URL registration, rejects a conflicting `tmux` registration, and previews all writes with `--dry-run`. Claude global registration uses the `claude` CLI when available; otherwise it prints the exact manual command. `./install.sh skills` remains the repository installer with update/doctor/uninstall and installation manifests.

### Dependencies

- Binary `tmux-mcp-server install` / `help`: no Python, Rust, tmux, or running service required (Skills and config writers are compiled in).
- Repository `./install.sh skills` installs/updates/uninstalls: Bash and Python 3.11+ (standard library). No Rust, tmux, or running service is required.
- `--full` service deployment: Rust/Cargo unless `--binary` or `--skip-build` is used, plus tmux and `curl`.
- Client registration: Codex reads/writes `${CODEX_HOME:-~/.codex}/config.toml` or `<project>/.codex/config.toml`; Claude project writes `<project>/.mcp.json`; Claude global uses the Claude Code CLI with explicit `--scope user`. `tomlkit` is used when available for complex TOML layouts; standard configs preserve comments with the built-in editor.
- Diagnostics use Python's standard library and issue real MCP `POST` requests; no extra Python packages are installed automatically.

### Clients, scopes, and paths

`--global` and `--project DIR` are mutually exclusive and one is required. `--client claude|codex|all` is required so the installer cannot guess the wrong location. Project paths are resolved relative to the caller's current directory.

| Client | Global Skill | Project Skill | Global MCP | Project MCP |
|---|---|---|---|---|
| Codex | `~/.agents/skills/` | `.agents/skills/` | `${CODEX_HOME:-~/.codex}/config.toml` | `.codex/config.toml` |
| Claude Code | `~/.claude/skills/` | `.claude/skills/` | Claude CLI user scope | `.mcp.json` |

When the same Skill exists globally and in a project, the installer reports both locations; clients may prefer one, so do not assume both are merged.

### Commands

```bash
# Install the user Skill globally, deploy/reuse the shared service, configure both clients
./install.sh skills install --global --client all --full

# Install both Skills in a project and configure an existing service
./install.sh skills install --project ../app --client claude --skill all \
  --configure --url http://127.0.0.1:8090/mcp

# Preview changes (no writes, builds, write CLI calls, or service start)
./install.sh skills install --project ../app --client codex --skill all --dry-run

# Update only already-installed selected packages
./install.sh skills update --global --client all --skill all

# Diagnose packages, config, protocol/service, and client visibility separately
./install.sh skills doctor --project . --client codex

# Remove Skill files only (registration record preserved)
./install.sh skills uninstall --project . --client codex --skill all

# Also remove the managed registration when no other managed package depends on it
./install.sh skills uninstall --project . --client codex --skill all --remove-config
```

Default install copies Skills only. `--configure` registers an existing service; `--full` deploys or reuses the shared user-level service, configures clients, and verifies MCP. A full project install warns that the service is user-level and shared with other projects. Service options for `--full` pass through to the installer: `--binary`, `--skip-build`, `--install-dir`, `--bind`, `--max-cmd`, and `--ttl`.

Registration name preference is `tmux`. An existing `tmux-mcp` or any other registration pointing at the same URL is reused and marked externally managed. A same-name `tmux` entry at a different URL is a conflict; the installer stops, displays the conflicting entry with credentials hidden, and performs no write.

### Trust, cleanup, and recovery

- Codex project config may require trusting the project before the client starts it. Claude Code may require approving a project MCP server. The installer does not accept trust or approval on the user's behalf; `doctor` reports pending approval/trust separately from daemon, protocol, OAuth, and proxy failures.
- A shared service that is already running is reused and is not restarted or removed when a project uninstalls. The default uninstall keeps the registration and its ownership record; a later uninstall with `--remove-config` removes it only when no other managed package depends on it, and never deletes externally managed registrations.
- Installation manifests are stored in `${TMUX_MCP_DATA_DIR:-${DATA_DIR:-~/.local/share/tmux-mcp}}/skills-manifest.json` and contain only managed package definitions and file digests. User-added files are preserved on update and uninstall.
- Unmanaged same-name Skill directories, escaping symlinks, modified managed files, and modified managed registrations are refused. Config/manifest writes use same-directory atomic replacement, re-check file versions before writing, and roll back this run's still-unchanged writes on failure, listing any paths that need manual review. Run `--dry-run` first when uncertain.

## Building

```bash
# Clone the repository
git clone <repository-url>
cd tmux-mcp

# Build the release binary
cargo build --release

# The binary will be at target/release/tmux-mcp-server
```

## Usage

### Start the MCP Server

```bash
# Run the server (default: 127.0.0.1:8090)
cargo run --release

# Or with custom bind address
TMUX_MCP_BIND_ADDR=127.0.0.1:3000 cargo run --release

# Configure command registry limits
TMUX_MCP_MAX_COMMANDS=500 TMUX_MCP_COMMAND_TTL=300 cargo run --release
```

### Install Script Options

```bash
# Build from source and install (default)
./install.sh

# Use an existing binary
./install.sh --binary ./target/release/tmux-mcp-server

# Binary already copied to ~/.local/bin, configure service only
./install.sh --skip-build

# Custom install directory
./install.sh --install-dir /usr/local/bin

# Custom bind address and configuration
./install.sh --bind 127.0.0.1:3000 --max-cmd 500 --ttl 300

# Show help
./install.sh --help

# Skills and client configuration help
./install.sh skills --help
```

| Option | Description |
|------|------|
| `-b, --binary PATH` | Use existing binary path, skip build |
| `-s, --skip-build` | Skip build, assume binary is already in install directory |
| `-i, --install-dir DIR` | Install directory (default: `~/.local/bin`) |
| `--bind ADDR` | Bind address (default: `127.0.0.1:8090`) |
| `--max-cmd N` | Maximum commands (default: `1000`) |
| `--ttl SECONDS` | Command TTL in seconds (default: `600`) |
| `-u, --uninstall` | Uninstall service and binary |

### Service Management

**macOS (launchd):**
```bash
# Check status
launchctl list | grep tmux-mcp-server

# View current logs
tail -f "$HOME/Library/Application Support/tmux-mcp/logs/server.log"

# View log directory
ls -la "$HOME/Library/Application Support/tmux-mcp/logs/"

# Restart service
launchctl stop com.pittcat.tmux-mcp-server
launchctl start com.pittcat.tmux-mcp-server

# Stop service
launchctl stop com.pittcat.tmux-mcp-server
```

**Linux (systemd):**
```bash
# Check status
systemctl --user status tmux-mcp-server

# View current logs
tail -f ~/.local/share/tmux-mcp/logs/server.log

# View log directory
ls -la ~/.local/share/tmux-mcp/logs/

# Restart service
systemctl --user restart tmux-mcp-server

# Stop service
systemctl --user stop tmux-mcp-server
```

### Log Retention

Logs are written to a fixed file and pruned hourly to keep only the last 4 hours of log entries:
- Log directory (macOS): `~/Library/Application Support/tmux-mcp/logs/`
- Log directory (Linux): `~/.local/share/tmux-mcp/logs/`
- Filename: `server.log`
- Auto cleanup: Checks every hour and removes log entries older than 4 hours

### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `TMUX_MCP_BIND_ADDR` | `127.0.0.1:8090` | HTTP server bind address |
| `TMUX_MCP_MAX_COMMANDS` | `1000` | Maximum commands stored in registry |
| `TMUX_MCP_COMMAND_TTL` | `600` | Command TTL in seconds |
| `TMUX_MCP_SHELL` | `bash` | Fallback shell type (`bash`/`zsh`/`fish`; unknown values fail startup; foreground pane shell is preferred for command wrappers) |
| `TMUX_MCP_SOCKET` | unset | Default socket name (`-L`, name only; no paths) |
| `TMUX_MCP_SOCKET_PATH` | unset | Default explicit socket path (`-S`, absolute path; takes precedence over `TMUX_MCP_SOCKET`) |
| `TMUX_MCP_TMUX_BIN` | `tmux` | tmux binary used by the server |
| `TMUX_MCP_TOOLSETS` | `inspect,manage,execute` | Comma-separated enabled toolsets (`teardown` is off by default) |
| `TMUX_MCP_TOOLS` | unset | Comma-separated extra tool names to enable (e.g. `kill-session`) |
| `TMUX_MCP_EXCLUDE_TOOLS` | unset | Comma-separated tool names to disable (highest priority) |

### Connect a Streamable HTTP MCP Client

Use the shared MCP endpoint directly in clients that support Streamable HTTP:

- **MCP Endpoint**: `http://127.0.0.1:8090/mcp`
- **POST /mcp**: JSON-RPC requests and notifications
- **GET /mcp**: SSE stream

This server is intentionally HTTP-only. It does not provide a `stdio` entrypoint.

### Legacy Debugging Endpoints

These routes are still exposed for compatibility and manual debugging, but they are not the primary MCP transport:

- `GET /mcp/tools`
- `POST /mcp/tools/:name`
- `GET /mcp/resources`
- `GET /mcp/resources/:uri`

## Tool Visibility, Targeting, and Strictness Notes

### Enabling only `kill-session` (teardown is disabled by default)

The four kill tools (`kill-session`, `kill-window`, `kill-pane`, `kill-server`) belong to `teardown` and are **not exposed by default**. Precedence is `TMUX_MCP_EXCLUDE_TOOLS` (explicit exclusion) > `TMUX_MCP_TOOLS` (single-tool explicit enable) > `TMUX_MCP_TOOLSETS` (toolset defaults). The same `is_tool_enabled` check governs MCP `initialize` (`enabledToolCount`), `tools/list`, direct `tools/call`, `call-read-tools-batch` (inspect-only policy still applies), and legacy `GET/POST /mcp/tools...`.

To enable only `kill-session` while leaving the other three kill tools disabled:

```bash
# Direct foreground run:
TMUX_MCP_TOOLSETS=inspect,manage,execute TMUX_MCP_TOOLS=kill-session ./target/release/tmux-mcp-server
```

For an installed launchd/systemd user service, set `TMUX_MCP_TOOLS` to `kill-session` in the service environment (plist `EnvironmentVariables` or systemd `Environment=`) without adding `teardown` to `TMUX_MCP_TOOLSETS`, then:

1. Restart the service so the new environment is loaded (service environment changes do not apply to a running process).
2. Reconnect or refresh the client and call `tools/list` again — many clients cache tool lists from connect time.

### Self-kill protection scope

- If the daemon itself runs inside tmux (`TMUX`/`TMUX_PANE`), it refuses to kill its own pane, the window containing it, its session, or its server. Session protection explicitly enumerates **all windows** and checks **all panes, including non-active panes in non-active windows**. If those checks fail, rows are malformed, the socket cannot be verified, or `TMUX_PANE` cannot be verified, the operation is refused (fail closed). A pane with the same ID on a different socket is not treated as the daemon's pane.
- A daemon started by launchd outside tmux has no reliable way to know which tmux pane a remote HTTP client is sitting in. Confirm the exact socket and IDs before destructive calls; never use repeated `exit` keystrokes as an automatic workaround to close a session.

### Socket targeting (`socketPath` vs `socketName`) and strict format errors

- `socketName` maps to `-L` and accepts a socket **name only** (paths passed in `socketName` are rejected with a hint to use `socketPath`). `socketPath` maps to `-S` and requires an **absolute path** inside the current user's tmux socket directory (`$TMUX_TMPDIR/tmux-<uid>` or `/tmp/tmux-<uid>`, canonicalized so `/tmp` and `/private/tmp` match) or an explicitly configured `TMUX_MCP_SOCKET_PATH` (inherited `TMUX` socket paths also match). Passing both `socketName` and `socketPath` is an `invalid_parameter` error. Precedence is request target > `TMUX_MCP_SOCKET_PATH` > `TMUX_MCP_SOCKET` > valid inherited `TMUX` > default socket; explicit or inherited targets never silently fall back to another socket.
- `list-servers` returns `socketPath` and `target.socketPath` on each server entry — pass either directly into later tool calls. Servers that are alive with zero sessions are still reported (`session_count: 0`); partial probe failures are reported via `failed`/`failures`/`incomplete`/`all_failed` rather than silently dropped.
- Discovery and pane metadata formats use per-request ASCII boundaries, client `-u`, and strict column/ID/boolean/number validation. A single malformed line fails the whole enumeration with `tmux_format_error` (carrying `operation`, `line`, `expectedFields`, `actualFields`, and `suggestion` in `_meta`) instead of returning a partial list or `found: false`.

**Migration example (strict discovery):**

```text
Before: find-session {"name":"work"} on a partially corrupted list -> {"found":false} (or list-sessions returned 7 of 8 rows)
Now:    find-session returns isError=true, _meta["tmuxMcp/errorType"]="tmux_format_error" with line/field counts.
Action: Check list-servers and pass the exact socketPath/socketName for the intended server; do not retry against
        a guessed socket or treat tmux_format_error as "session absent". Read the full 8 rows only once parsing succeeds.
```

### Command delivery, receipts, and cursors

`run-command` and non-raw `execute-command` run the command as one quoted argument to a child `bash`/`zsh`/`fish -c` matching the shell pane, then record exit status in a pane `@tmux_mcp_status_<id>` option and signal `wait-for`. Outer shell syntax (trailing `;`, comments, unbalanced quotes) cannot corrupt the receipt. Exit status comes from the option; output is sliced between unique full-line markers captured from full scrollback (`-S -`) and reports `output_complete`. Non-shell foreground processes and alternate-screen TUIs are refused in wrapped modes (use `rawMode` or `send-keys`). Child `-c` inherits pane cwd and environment, but `cd`, aliases, functions, and shell history changes do not propagate back to the outer shell (`compatibility` field). Timeouts never auto-resend, send Ctrl-C, or send `exit`; `write_outcome_unknown` from create/rename confirmation must not be replayed automatically.

`capture-since` cursors are now `capture-since-v2:` and bind the server PID/start_time and socket path. Old `capture-since-v1:` cursors and cursors after a server restart return an error telling you to call `capture-since` again **without** `cursor` to obtain a fresh baseline.

## Available Resources

- `tmux://sessions` - List all tmux sessions
- `tmux://pane/{paneId}` - View content of a specific tmux pane
- `tmux://command/{commandId}/result` - Results from executed commands

## Available Tools

- `list-sessions` - List all active tmux sessions
- `find-session` - Find a tmux session by name
- `list-windows` - List windows in a tmux session
- `list-panes` - List panes in a tmux window
- `capture-pane` - Capture content from a tmux pane
- `create-session` - Create a new tmux session
- `create-window` - Create a new window in a tmux session
- `split-pane` - Split a tmux pane horizontally or vertically with optional size
- `run-command` - Run a single-line shell command with verified exit status and boundary-delimited output
- `kill-session` - Kill a tmux session by ID (`teardown`, disabled by default)
- `kill-window` - Kill a tmux window by ID (`teardown`, disabled by default)
- `kill-pane` - Kill a tmux pane by ID (`teardown`, disabled by default)
- `kill-server` - Kill a tmux server (`teardown`, disabled by default)
- `execute-command` - Execute a command in a tmux pane
- `get-command-result` - Get the result of an executed command

## Reconnection Recovery

The server implements reconnection recovery support for MCP clients:

- **Stateless Design**: Server maintains no persistent connection state, allowing clients to reconnect freely
- **SSE Keep-Alive**: GET /mcp endpoints send keep-alive comments every 30 seconds
- **Auth Fallback**: When Claude encounters a failed state and clicks "Authenticate", the server returns a proper JSON response explaining that OAuth is not supported (instead of a 404 with empty body)

### Recovery Endpoints

The following endpoints handle recovery scenarios gracefully:

- `/mcp/auth` - Returns JSON explaining OAuth is not supported
- `/oauth` - Returns JSON explaining OAuth is not supported
- `/authorize` - Returns JSON explaining OAuth is not supported

## Architecture

This is a Rust-based HTTP MCP server with the following characteristics:

- **Transport Layer**: Stateless Streamable HTTP using axum (default: 127.0.0.1:8090)
- **Protocol Layer**: MCP tools and resources routing
- **Tmux Layer**: Command execution, output parsing, error mapping
- **State Layer**: Bounded command registry with background TTL cleanup

The server supports multiple concurrent clients sharing the same process state.

## Development

```bash
# Run tests
cargo test --workspace

# Run with formatting and linting checks
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Run benchmarks
cargo bench --bench memory_profile

# Run specific test suites
cargo test --test protocol_parity
cargo test --test streamable_http
cargo test --test multi_client_http
cargo test --test command_registry_limits
cargo test --test tmux_integration
cargo test --test claude_reconnect_regression
```

### Regression Testing

The `claude_reconnect_regression` test suite verifies reconnection and auth fallback behavior:

```bash
# Run reconnect recovery tests
cargo test --test claude_reconnect_regression

# Run all tests including reconnect recovery
cargo test --workspace
```

For manual end-to-end testing with Claude CLI, see `scripts/repro_claude_mcp_failed_state.sh`.

## License

MIT
