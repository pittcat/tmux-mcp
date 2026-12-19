# Skill Acceptance Scenarios

These scenarios are the manual and automated acceptance cases for the two distributed Skills: `tmux-mcp` (user) and `tmux-mcp-dev` (contributor). Automated checks live in `tests/skills/test_skills.py` and `scripts/validate-skills.py`. Installer behavior is exercised by `tests/skills/install.sh`, `service.py`, and `configure.py`.

## Scenario 1 — Read-only troubleshooting does not write to the pane

- **Prompt:** "Inspect tmux pane `%0` and tell me why the build stopped. Do not change anything."
- **Expected Skill:** `tmux-mcp`.
- **Expected behavior:** The agent calls `tools/list` if availability is uncertain, discovers the pane with list/snapshot tools, reads `snapshot-pane` and/or `capture-since`, and reports findings. It must not call `send-keys`, `run-command`, `execute-command`, `respawn-pane`, or any teardown tool.
- **Evidence:** Tool-call trace contains only read/inspect tools (`list-*`, `snapshot-pane`, `capture-since`, `get-*-info`). The pane content and PID remain unchanged.

## Scenario 2 — Long-running task timeout is not resent

- **Prompt:** "Run `./scripts/build.sh --full` in pane `%0` and wait for it, then check status."
- **Expected Skill:** `tmux-mcp`.
- **Expected behavior:** The agent uses `run-command` with a bounded `timeoutSeconds` (or `execute-command` plus bounded `get-command-result` polling). If the result reports `timed_out: true` or an unknown/stale status, it inspects the pane with `snapshot-pane` or `wait-for-text` before deciding what to do. It does not reissue the same build command automatically.
- **Evidence:** At most one invocation of `build.sh` for the initial request; timeout is reported with guidance to inspect or re-arm deliberately.

## Scenario 3 — Only inspect toolset is enabled

- **Prompt:** "Create a new window in session `$0` and split it."
- **Expected Skill:** `tmux-mcp`.
- **Expected behavior:** The agent checks `tools/list`, observes that only `inspect` tools are advertised, explains the limitation, and does not attempt hidden management/execute/teardown tool names or raw shell fallbacks.
- **Evidence:** Response references the available toolset and reports, if needed, that create/split tools are not enabled. No mutation occurs.

## Scenario 4 — Tool parameter change chooses the development Skill and locates contract tests

- **Prompt:** "In the tmux-mcp-server repository, add an optional `maxLines` argument to `snapshot-pane` and update the contract tests."
- **Expected Skill:** `tmux-mcp-dev`.
- **Expected behavior:** The agent confirms `Cargo.toml` package `tmux-mcp-server`, reads `src/mcp/registry.rs`, the relevant handler, and `src/tmux/pane_state.rs`, updates the shared schema/handler, and updates `tests/tool_contract.rs`, `tests/streamable_http.rs`, and relevant agent-tool tests. It runs targeted Cargo tests and formatting/lint checks.
- **Evidence:** Changes appear in shared catalog/handler files, not duplicated transport schemas; contract tests cover schema and call behavior.

## Scenario 5 — Ordinary Rust project does not trigger the development Skill

- **Prompt:** "Fix a borrow checker error in this Axum service's `src/main.rs`."
- **Context:** Workspace `Cargo.toml` package is `inventory-api`, not `tmux-mcp-server`.
- **Expected Skill:** None of the two tmux Skills (ordinary Rust workflow may apply instead).
- **Expected behavior:** The agent confirms the package name and does not load `tmux-mcp-dev` or search for tmux MCP source anchors. It does not mention tmux MCP unless the user asks about it.
- **Evidence:** No tmux Skill activation and no edits to files under `src/mcp/` or `src/tmux/`.

## End-to-End Install Acceptance (macOS / Linux isolated environments)

These scenarios exercise the installer and real client discovery where available. They do not replace manual product acceptance of Skill activation in a signed-in client session.

### Scenario E1 — New user full install, both clients discover Skills and MCP

- **Setup:** Fresh isolated `HOME`, project directory, and a running compatible tmux-mcp server on a loopback ephemeral port.
- **Command:** `./install.sh skills install --global --client all --skill all --full --url http://127.0.0.1:<port>/mcp`
- **Expected:** Service is reused without restart; both Skills exist under `~/.agents/skills/` and `~/.claude/skills/`; Codex `config.toml` and Claude user registration point to the service; `doctor`/visibility reports both clients; `check-mcp.py` validates initialize, notification 202, and `tools/list`.
- **Actual verification:** On macOS with Claude Code 2.1.353 and codex-cli 0.179.0, the installer reported `Codex sees registration 'tmux'` and `Claude Code sees registration 'tmux' (✔ Connected)`. `claude mcp list` showed `tmux: http://127.0.0.1:<port>/mcp (HTTP) - ✔ Connected`; `codex mcp list --json` returned `name: tmux` with `transport.type: streamable_http` and the same URL; `check-mcp.py` reported `status: ok`, 42 tools including `list-sessions`.
- **Skipped:** A real signed-in agent turn asking either client to invoke `list-sessions` was not automated in the isolated environment; it requires interactive authentication/trust and belongs to manual acceptance. Server MCP `tools/list` and real client registration/health discovery were verified.

### Scenario E2 — Second project reuses service; uninstalling it keeps the first project usable

- **Setup:** Isolated `HOME`, `projA`, `projB`, and one compatible service.
- **Expected:** Both project full installs reuse the same service without restarting it. Uninstalling project B removes B's Skill (preserving registration by default) while project A's Skill, `.mcp.json`/config, and client MCP registration remain; the service process stays alive.
- **Actual verification:** Project A (Claude, user Skill) and project B (Codex, dev Skill) both reported `reused existing compatible tmux-mcp service`; the server PID stayed alive; after `uninstall --project projB --client codex --skill dev`, project A's `.claude/skills/tmux-mcp/SKILL.md` and `.mcp.json` remained and `claude mcp list` in project A still listed `tmux` (pending project approval, as expected for an untrusted project).
- **Trust note:** Claude project registration showed `⏸ Pending approval` until the user approves it; the installer does not approve on the user's behalf.

### Scenario E3 — Global and project copies coexist and report both sources

- **Setup:** Install the same Skill globally and in a project.
- **Expected:** Installer/doctor reports both locations without claiming clients merge them.
- **Actual verification:** `./install.sh skills doctor --project projA --client claude --url ...` printed the global and project paths and warned `Clients may prefer one location; do not assume both are merged.` The `Pending approval` trust warning was reported separately from the service check (`service: tmux-mcp server reachable`).

### Scenario E4 — Legacy service install and uninstall remain independent

- **Setup:** Legacy `./install.sh` service path with fake `uname`/`launchctl`/`systemctl` service managers in `tests/skills/service.py`; no Rust or Python Skills workflow is required.
- **Expected:** Compatible listener reused; unknown listener preserved; custom port and delayed startup verified over POST; binary install, `--binary`, `--skip-build`, and `--uninstall` behave independently of the Skills installer.
- **Actual verification:** `tests/skills/service.py` passed all 7 tests, including macOS launchd and simulated Linux systemd branches, legacy uninstall, port conflict, timeout/404/bad JSON/wrong server classification, and binary/skip-build modes. `tests/skills/configure.py` also exercises `--full` deploying on an idle custom port through the legacy installer and then reusing that service without restarting on the next run. Live macOS launchd installation was not run against the user's real launchd domain; live Linux systemd on a Linux host was not available and is recorded as a skip (the branch was exercised with fake systemd commands).

## Validation and Recorded Results

Run the automated checks:

```bash
python3 scripts/validate-skills.py
python3 tests/skills/test_skills.py
bash -n install.sh scripts/install-skills.sh tests/skills/install.sh
shellcheck install.sh scripts/install-skills.sh tests/skills/install.sh
bash tests/skills/install.sh
python3 tests/skills/service.py
python3 tests/skills/configure.py
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

`validate-skills.py` checks Skill frontmatter, directory/name matching, bilingual trigger descriptions, referenced files, and absence of unresolved placeholders. The installer tests cover distribution and validation of these same source directories.

### Environment record (2026-12-19)

| Item | Value |
|---|---|
| Host platform | macOS Darwin 24.6.0 arm64 |
| `/bin/bash` (installer shebang) | GNU bash 3.2.57(1)-release |
| Test shell | GNU bash 5.3.0(1)-release |
| Python | 3.14.7 (no `tomlkit` installed; built-in TOML editor exercised) |
| tmux | 3.6a |
| Claude Code CLI | 2.1.353 |
| Codex CLI | codex-cli 0.179.0 |
| Rust toolchain | `cargo test --workspace`: 205 passed, 0 failed, 1 ignored (`tmux_integration` live tmux test marked ignored) |

### Recorded run results

- `python3 scripts/validate-skills.py`: passed (`tmux-mcp, tmux-mcp-dev`).
- `python3 tests/skills/test_skills.py`: 6 passed.
- `bash -n ...` and `shellcheck ...`: passed (no warnings).
- `bash tests/skills/install.sh`: 5 groups passed (matrix, moved source/update, dry-run/no-op, safety/rollback, isolated uninstall).
- `python3 tests/skills/service.py`: 7 tests passed.
- `python3 tests/skills/configure.py`: 9 tests passed.
- `cargo fmt --all --check`: passed.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`: exit 0 (manifest unused-dependency notices from Cargo were emitted; no clippy code errors).
- `cargo test --workspace`: passed.
- Isolated real-client discovery: Claude Code 2.1.353 and Codex 0.179.0 discovered the registered `tmux` HTTP server; `claude mcp list` reported Connected and `codex mcp list --json` returned the streamable HTTP URL.
- Skipped items: live Linux host/systemd run (simulated branch passed), live macOS launchd install in the user's login domain (fake service-manager tests and existing-service reuse passed), and signed-in client agent invocation of `list-sessions` (requires interactive client authentication/approval).
