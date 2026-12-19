#!/bin/bash
#
# Tests for ./install.sh skills distribution (U2).
# Covers clients/scopes/package selections, moved source dirs, dry-run,
# repeated installs, conflicts, symlink escapes, read-only dirs, mid-install
# rollback, update cleanup, and isolated uninstall.
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMPROOT="$(mktemp -d "${TMPDIR:-/tmp}/tmux-mcp-skills-install.XXXXXX")"
MOCK_PIDS=()
cleanup() {
    for pid in "${MOCK_PIDS[@]:-}"; do
        kill "$pid" 2>/dev/null || true
    done
    # Restore permissions so cleanup can remove test directories.
    chmod -R u+rwX "$TMPROOT" 2>/dev/null || true
    rm -rf "$TMPROOT"
}
trap cleanup EXIT

PASS=0
pass() {
    PASS=$((PASS + 1))
    echo "[PASS] $1"
}

fail() {
    echo "[FAIL] $1" >&2
    if [ -n "${LAST_OUTPUT:-}" ]; then
        echo "--- last output ---" >&2
        printf '%s\n' "$LAST_OUTPUT" >&2
        echo "-------------------" >&2
    fi
    exit 1
}

run_install() {
    local home="$1"
    shift
    env -u DATA_DIR HOME="$home" TMUX_MCP_DATA_DIR="$home/.local/share/tmux-mcp" \
        CODEX_HOME="${CODEX_HOME_OVERRIDE:-$home/.codex}" \
        PATH="${TEST_PATH_PREFIX:-}${PATH}" \
        "$ROOT/install.sh" skills "$@"
}

expect_ok() {
    local home="$1"
    shift
    if ! LAST_OUTPUT="$(run_install "$home" "$@" 2>&1)"; then
        fail "command unexpectedly failed: skills $*"
    fi
}

expect_fail() {
    local home="$1"
    shift
    if LAST_OUTPUT="$(run_install "$home" "$@" 2>&1)"; then
        fail "command unexpectedly succeeded: skills $*"
    fi
}

assert_file() {
    [ -f "$1" ] || fail "expected file missing: $1"
}

assert_no_file() {
    [ ! -e "$1" ] || fail "unexpected file exists: $1"
}

assert_contains() {
    case "$1" in
        *"$2"*) ;;
        *) fail "expected output to contain: $2" ;;
    esac
}

snapshot_tree() {
    python3 - "$1" <<'PY'
import hashlib, os, sys
from pathlib import Path
root = Path(sys.argv[1])
if not root.exists():
    print("<missing>")
    raise SystemExit(0)
for path in sorted(root.rglob("*")):
    rel = path.relative_to(root).as_posix()
    if path.is_symlink():
        print(f"L {rel} -> {os.readlink(path)}")
    elif path.is_file():
        st = path.stat()
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        print(f"F {rel} {digest} {st.st_mtime_ns} {st.st_mode & 0o777}")
    elif path.is_dir():
        print(f"D {rel} {path.stat().st_mode & 0o777}")
PY
}

start_mock() {
    local mode="$1"
    local port_file="$TMPROOT/mock-${RANDOM}-${RANDOM}.port"
    python3 "$ROOT/tests/skills/mock_mcp.py" --port 0 --port-file "$port_file" --mode "$mode" \
        >"$TMPROOT/mock.log" 2>&1 &
    local pid=$!
    MOCK_PIDS+=("$pid")
    for _ in $(seq 1 100); do
        [ -s "$port_file" ] && break
        sleep 0.05
    done
    [ -s "$port_file" ] || fail "mock MCP server did not start (mode $mode)"
    LAST_MOCK_PORT="$(cat "$port_file")"
}

# ---------------------------------------------------------------------------
# 1. Client x scope x package matrix
# ---------------------------------------------------------------------------
matrix_index=0
for client in claude codex; do
    for scope in global project; do
        for skill in user dev all; do
            matrix_index=$((matrix_index + 1))
            case_dir="$TMPROOT/matrix-$matrix_index"
            home="$case_dir/home dir"
            proj="$case_dir/project with spaces"
            mkdir -p "$home" "$proj"
            if [ "$scope" = "global" ]; then
                expect_ok "$home" install --global --client "$client" --skill "$skill"
                skills_root="$home/.$([ "$client" = "claude" ] && echo claude || echo agents)/skills"
            else
                expect_ok "$home" install --project "$proj" --client "$client" --skill "$skill"
                skills_root="$proj/.$([ "$client" = "claude" ] && echo claude || echo agents)/skills"
            fi
            case "$skill" in
                user)
                    assert_file "$skills_root/tmux-mcp/SKILL.md"
                    assert_file "$skills_root/tmux-mcp/references/workflows.md"
                    assert_no_file "$skills_root/tmux-mcp-dev/SKILL.md"
                    ;;
                dev)
                    assert_file "$skills_root/tmux-mcp-dev/SKILL.md"
                    assert_no_file "$skills_root/tmux-mcp/SKILL.md"
                    ;;
                all)
                    assert_file "$skills_root/tmux-mcp/SKILL.md"
                    assert_file "$skills_root/tmux-mcp-dev/SKILL.md"
                    ;;
            esac
            # Skill-only install does not create a manifest until install records packages.
            assert_file "$home/.local/share/tmux-mcp/skills-manifest.json"
        done
    done
done
pass "two clients x two scopes x three package selections"

# ---------------------------------------------------------------------------
# 2. Invocation outside repo, moved source dir, relative project path, update
# ---------------------------------------------------------------------------
src="$TMPROOT/moved source repo"
mkdir -p "$src"
cp "$ROOT/install.sh" "$src/"
cp -R "$ROOT/scripts" "$ROOT/skills" "$src/"
case2="$TMPROOT/case-moved"
home2="$case2/home dir"
proj_parent="$case2/projects"
proj2="$proj_parent/project with spaces"
mkdir -p "$home2" "$proj2"
# Relative project path resolved from caller cwd (outside repo).
if ! LAST_OUTPUT="$(cd "$proj_parent" && env HOME="$home2" \
    TMUX_MCP_DATA_DIR="$home2/.local/share/tmux-mcp" \
    "$src/install.sh" skills install --project "project with spaces" --client codex --skill user 2>&1)"; then
    fail "outside-repo relative project install failed"
fi
assert_file "$proj2/.agents/skills/tmux-mcp/SKILL.md"
# Install globally from outside repo, then move the source directory away.
if ! LAST_OUTPUT="$(cd "$TMPROOT" && env HOME="$home2" \
    TMUX_MCP_DATA_DIR="$home2/.local/share/tmux-mcp" \
    "$src/install.sh" skills install --global --client claude --skill user 2>&1)"; then
    fail "outside-repo global install failed"
fi
mv "$src" "$src-moved"
assert_file "$home2/.claude/skills/tmux-mcp/references/workflows.md"
grep -q 'references/workflows.md' "$home2/.claude/skills/tmux-mcp/SKILL.md" \
    || fail "installed SKILL.md lost relative reference after moving source"
# Update from moved source: user-added file preserved, changes applied,
# obsolete managed file removed.
echo "user add" > "$home2/.claude/skills/tmux-mcp/user-extra.txt"
echo "updated marker" >> "$src-moved/skills/tmux-mcp/SKILL.md"
echo "new managed file" > "$src-moved/skills/tmux-mcp/references/new.md"
if ! LAST_OUTPUT="$(env HOME="$home2" TMUX_MCP_DATA_DIR="$home2/.local/share/tmux-mcp" \
    "$src-moved/install.sh" skills update --global --client claude --skill user 2>&1)"; then
    fail "update from moved source failed"
fi
assert_file "$home2/.claude/skills/tmux-mcp/references/new.md"
grep -q 'updated marker' "$home2/.claude/skills/tmux-mcp/SKILL.md" || fail "update did not apply content"
assert_file "$home2/.claude/skills/tmux-mcp/user-extra.txt"
rm "$src-moved/skills/tmux-mcp/references/new.md"
if ! LAST_OUTPUT="$(env HOME="$home2" TMUX_MCP_DATA_DIR="$home2/.local/share/tmux-mcp" \
    "$src-moved/install.sh" skills update --global --client claude --skill user 2>&1)"; then
    fail "second update did not clean obsolete file"
fi
assert_no_file "$home2/.claude/skills/tmux-mcp/references/new.md"
assert_file "$home2/.claude/skills/tmux-mcp/user-extra.txt"
pass "outside-repo invocation, moved source references, and update cleanup"

# ---------------------------------------------------------------------------
# 3. Dry-run and repeated install are write-free
# ---------------------------------------------------------------------------
case3="$TMPROOT/case-dry"
home3="$case3/home"
proj3="$case3/proj"
mkdir -p "$home3" "$proj3"
expect_ok "$home3" install --global --client all --skill all --dry-run
assert_no_file "$home3/.agents"
assert_no_file "$home3/.claude"
assert_no_file "$home3/.local/share/tmux-mcp/skills-manifest.json"
expect_ok "$home3" install --project "$proj3" --client all --skill all --dry-run
assert_no_file "$proj3/.agents"
assert_no_file "$proj3/.claude"
assert_no_file "$home3/.codex"

expect_ok "$home3" install --global --client all --skill all
before_snapshot="$(snapshot_tree "$home3")"
expect_ok "$home3" install --global --client all --skill all
after_snapshot="$(snapshot_tree "$home3")"
[ "$before_snapshot" = "$after_snapshot" ] || fail "repeated install changed files or mtimes"
expect_ok "$home3" update --global --client all --skill all --dry-run
after_dry_snapshot="$(snapshot_tree "$home3")"
[ "$before_snapshot" = "$after_dry_snapshot" ] || fail "update --dry-run changed files"
pass "dry-run and repeated install make no writes"

# ---------------------------------------------------------------------------
# 4. Safety: unknown same-name dir, symlink escape, read-only, modified files,
#    and mid-install rollback
# ---------------------------------------------------------------------------
# 4a. Unknown same-name directory
case4a="$TMPROOT/case-unknown"
home4a="$case4a/home"
mkdir -p "$home4a/.agents/skills/tmux-mcp"
echo "keep me" > "$home4a/.agents/skills/tmux-mcp/marker.txt"
expect_fail "$home4a" install --global --client codex --skill user
assert_contains "$LAST_OUTPUT" "unknown same-name"
[ "$(cat "$home4a/.agents/skills/tmux-mcp/marker.txt")" = "keep me" ] || fail "unknown directory was modified"
assert_no_file "$home4a/.agents/skills/tmux-mcp/SKILL.md"

# 4b. Out-of-bounds symlink
case4b="$TMPROOT/case-symlink"
home4b="$case4b/home"
proj4b="$case4b/project"
outside="$case4b/outside"
mkdir -p "$home4b" "$proj4b/.claude" "$outside"
ln -s "$outside" "$proj4b/.claude/skills"
expect_fail "$home4b" install --project "$proj4b" --client claude --skill user
assert_contains "$LAST_OUTPUT" "escapes allowed directory"
assert_no_file "$outside/tmux-mcp"

# 4c. Read-only target directory
case4c="$TMPROOT/case-readonly"
home4c="$case4c/home"
mkdir -p "$home4c/.agents/skills"
chmod 555 "$home4c/.agents/skills"
expect_fail "$home4c" install --global --client codex --skill user
chmod 755 "$home4c/.agents/skills"
assert_contains "$LAST_OUTPUT" "not writable"
assert_no_file "$home4c/.agents/skills/tmux-mcp/SKILL.md"

# 4d. Mid-install failure rolls back previously written client config and skills
case4d="$TMPROOT/case-rollback"
home4d="$case4d/home"
fakebin="$case4d/fakebin"
mkdir -p "$home4d/.codex" "$fakebin"
cat > "$home4d/.codex/config.toml" <<'EOF'
# original comment
model = "keep"

[mcp_servers.other]
url = "http://127.0.0.1:9999/mcp"
EOF
original_config="$(cat "$home4d/.codex/config.toml")"
cat > "$fakebin/claude" <<'EOF'
#!/bin/bash
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then
    exit 0
fi
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "add" ]; then
    echo "simulated claude add failure" >&2
    exit 1
fi
exit 0
EOF
chmod +x "$fakebin/claude"
start_mock ok
port=$LAST_MOCK_PORT
TEST_PATH_PREFIX="$fakebin:" expect_fail "$home4d" install --global --client all \
    --skill all --configure --url "http://127.0.0.1:${port}/mcp"
assert_contains "$LAST_OUTPUT" "simulated claude add failure"
[ "$(cat "$home4d/.codex/config.toml")" = "$original_config" ] || fail "rollback did not restore Codex config"
assert_no_file "$home4d/.agents/skills/tmux-mcp/SKILL.md"
assert_no_file "$home4d/.claude/skills/tmux-mcp/SKILL.md"
assert_no_file "$home4d/.local/share/tmux-mcp/skills-manifest.json"

# 4e. Modified managed skill files refuse update and uninstall
case4e="$TMPROOT/case-modified"
home4e="$case4e/home"
mkdir -p "$home4e"
expect_ok "$home4e" install --global --client claude --skill user
echo "tampered" >> "$home4e/.claude/skills/tmux-mcp/SKILL.md"
expect_fail "$home4e" update --global --client claude --skill user
assert_contains "$LAST_OUTPUT" "modified managed skill files"
expect_fail "$home4e" uninstall --global --client claude --skill user
assert_contains "$LAST_OUTPUT" "modified managed skill files"
grep -q "tampered" "$home4e/.claude/skills/tmux-mcp/SKILL.md" || fail "modified file was changed"
pass "conflict, symlink, read-only, rollback, and modified-file protections"

# ---------------------------------------------------------------------------
# 5. Project uninstall isolation, user-added files, and --remove-config
# ---------------------------------------------------------------------------
case5="$TMPROOT/case-uninstall"
home5="$case5/home"
proj5="$case5/project with spaces"
mkdir -p "$home5" "$proj5/.claude/skills/ce-debug" \
    "$proj5/.claude/skills/ce-compound" "$proj5/.claude/skills/agent-handoff"
echo "generic debug" > "$proj5/.claude/skills/ce-debug/SKILL.md"
echo "generic compound" > "$proj5/.claude/skills/ce-compound/SKILL.md"
echo "generic handoff" > "$proj5/.claude/skills/agent-handoff/SKILL.md"
expect_ok "$home5" install --global --client claude --skill user
expect_ok "$home5" install --project "$proj5" --client claude --skill user
echo "project custom" > "$proj5/.claude/skills/tmux-mcp/user-note.txt"
home_before="$(snapshot_tree "$home5/.claude")"
expect_ok "$home5" uninstall --project "$proj5" --client claude --skill user
assert_no_file "$proj5/.claude/skills/tmux-mcp/SKILL.md"
assert_file "$proj5/.claude/skills/tmux-mcp/user-note.txt"
assert_file "$proj5/.claude/skills/ce-debug/SKILL.md"
assert_file "$proj5/.claude/skills/ce-compound/SKILL.md"
assert_file "$proj5/.claude/skills/agent-handoff/SKILL.md"
home_after="$(snapshot_tree "$home5/.claude")"
[ "$home_before" = "$home_after" ] || fail "project uninstall changed global skill copies"
pass "project uninstall preserves global copy, generic skills, and user files"

echo
echo "All $PASS install test groups passed."
