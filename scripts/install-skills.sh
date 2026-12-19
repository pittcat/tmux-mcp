#!/bin/bash
#
# tmux-mcp Skills installer entrypoint.
# Skill-only operations do not require Rust, tmux, or a running MCP service.
#
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PYTHON_BIN="${TMUX_MCP_PYTHON:-python3}"

if ! command -v "$PYTHON_BIN" >/dev/null 2>&1; then
    echo "[ERROR] python3 is required for the skills installer (set TMUX_MCP_PYTHON to override)" >&2
    exit 1
fi

exec "$PYTHON_BIN" "$SCRIPT_DIR/skills_install.py" "$@"
