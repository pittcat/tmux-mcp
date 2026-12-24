#!/bin/bash
#
# Tmux MCP Server Installation Script
# Supports both source build and existing binary installation methods
#

set -e

# Repository script location (used to dispatch the Skills subcommand before
# legacy service argument parsing).
INSTALLER_SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Configuration
APP_NAME="tmux-mcp-server"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
CONFIG_DIR="${CONFIG_DIR:-$HOME/.config/tmux-mcp}"
DATA_DIR="${DATA_DIR:-$HOME/.local/share/tmux-mcp}"
LOG_DIR="${DATA_DIR}/logs"

# Default bind address
BIND_ADDR="${TMUX_MCP_BIND_ADDR:-127.0.0.1:8090}"
MAX_COMMANDS="${TMUX_MCP_MAX_COMMANDS:-1000}"
COMMAND_TTL="${TMUX_MCP_COMMAND_TTL:-600}"

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Print functions
info() { echo -e "${BLUE}[INFO]${NC} $1"; }
success() { echo -e "${GREEN}[OK]${NC} $1"; }
warn() { echo -e "${YELLOW}[WARN]${NC} $1"; }
error() { echo -e "${RED}[ERROR]${NC} $1"; }

# Usage
usage() {
    cat << 'EOF'
Usage: ./install.sh [OPTIONS]
       ./install.sh skills <install|update|uninstall|doctor> [OPTIONS]

Service options (legacy entrypoint; no Python dependency):
    -b, --binary PATH       Use existing binary path, skip source build
    -s, --skip-build        Skip build, assume binary is in ~/.local/bin/
    -i, --install-dir DIR   Install directory (default: ~/.local/bin)
    -c, --config-dir DIR    Config directory (default: ~/.config/tmux-mcp)
    --bind ADDR             Loopback bind address (default: 127.0.0.1:8090)
    --max-cmd N             Maximum commands (default: 1000)
    --ttl SECONDS           Command TTL in seconds (default: 600)
    -u, --uninstall         Uninstall service
    -h, --help              Show this help

Skills and client configuration (requires Python 3.11+):
    ./install.sh skills install   --global --client all --full
    ./install.sh skills install   --project DIR --client codex --skill all --dry-run
    ./install.sh skills install   --project DIR --client claude --configure --url URL
    ./install.sh skills update    --global --client all --skill all
    ./install.sh skills doctor    --project DIR --client codex
    ./install.sh skills uninstall --project DIR --client codex --skill all --remove-config

    Skills options:
      --global | --project DIR   Choose exactly one scope
      --client claude|codex|all  Target client (required)
      --skill user|dev|all       Package selection (default: user; dev = contributor skill)
      --configure                Register existing service, no deployment
      --full                     Deploy or reuse service, then configure clients
      --url URL                  Loopback MCP URL for --configure/--full
      --dry-run                  Preview only; no writes, builds, or service start
      --remove-config            Uninstall: remove managed client registrations
      --binary/--skip-build/--install-dir/--bind/--max-cmd/--ttl
                                 Passed through to service setup with --full
    Run `./install.sh skills --help` for full details. Scope and client must be
    explicit. Skill-only installs need no Rust, tmux, or running service.

Binary built-in help and installer (no Python or source checkout required):
    tmux-mcp-server help
    tmux-mcp-server install --global --client all --skill all
    tmux-mcp-server install --dir DIR --client all --skill all --mcp-json FILE

Examples:
    # Build from source and install the service
    ./install.sh

    # Use an existing binary
    ./install.sh --binary ./target/release/tmux-mcp-server

    # Binary already in ~/.local/bin/, configure service only
    ./install.sh --skip-build

    # Install the user Skill and configure both clients with a shared service
    ./install.sh skills install --global --client all --full

    # Preview contributor Skills in a project, then configure Codex manually
    ./install.sh skills install --project ../app --client codex --skill all --dry-run

    # Diagnose installation, protocol, service, and client visibility
    ./install.sh skills doctor --global --client all

    # Uninstall service
    ./install.sh --uninstall

Notes:
    - The installer probes the MCP endpoint with bounded POST initialize
      requests. A compatible tmux-mcp service is reused; an unknown listener is
      never killed and causes the install to stop.
    - Automatic service/client configuration only targets loopback addresses.
      Full installs share the user-level service across projects.
      Teardown tools (kill-session/kill-window/kill-pane/kill-server) are disabled
      by default. To enable only kill-session, add Environment="TMUX_MCP_TOOLS=kill-session"
      (or plist TMUX_MCP_TOOLS key) to the user service and restart it, then reconnect
      the client and re-run tools/list. Do not add teardown to defaults.
    - Config and manifest writes are atomic; failed installs roll back this
      run's writes where unchanged and report any paths needing manual review.

EOF
}

# Detect platform
detect_platform() {
    case "$(uname -s)" in
        Darwin*)
            PLATFORM="macos"
            SERVICE_TYPE="launchd"
            ;;
        Linux*)
            PLATFORM="linux"
            if command -v systemctl &> /dev/null; then
                SERVICE_TYPE="systemd"
            else
                error "Linux systems require systemd"
                exit 1
            fi
            ;;
        *)
            error "Unsupported operating system: $(uname -s)"
            exit 1
            ;;
    esac
    info "Detected platform: $PLATFORM ($SERVICE_TYPE)"
}

# Check if directory exists and create
ensure_dir() {
    if [ ! -d "$1" ]; then
        mkdir -p "$1"
        success "Created directory: $1"
    fi
}

# Check dependencies
check_dependencies() {
    info "Checking dependencies..."

    # Check tmux
    if ! command -v tmux &> /dev/null; then
        error "tmux not found, please install it first"
        exit 1
    fi
    success "tmux: $(tmux -V)"

    # Check Rust if building from source
    if [ "$SKIP_BUILD" != "true" ] && [ -z "$BINARY_PATH" ]; then
        if ! command -v cargo &> /dev/null; then
            error "Rust/Cargo not found, please install: https://rustup.rs/"
            exit 1
        fi
        success "Rust: $(cargo --version)"
    fi
}

# Build from source
build_from_source() {
    info "Building from source..."

    # Check if in project directory
    if [ ! -f "Cargo.toml" ]; then
        error "Cargo.toml not found, please run this script from the project root"
        exit 1
    fi

    # Build release version
    cargo build --release

    if [ ! -f "target/release/$APP_NAME" ]; then
        error "Build failed: target/release/$APP_NAME not found"
        exit 1
    fi

    BINARY_PATH="target/release/$APP_NAME"
    success "Build completed: $BINARY_PATH"
}

# Install binary
install_binary() {
    info "Installing binary..."

    local src="$1"
    local dst="$INSTALL_DIR/$APP_NAME"

    # Skip if source is already the destination
    if [ "$src" = "$dst" ]; then
        info "Binary already in target location, skipping copy"
        return
    fi

    # Copy and set permissions
    cp "$src" "$dst"
    chmod +x "$dst"
    success "Installed: $dst"
}

# Create systemd user service (Linux)
setup_systemd_service() {
    info "Configuring systemd user service..."

    local service_dir="$HOME/.config/systemd/user"
    local service_file="$service_dir/$APP_NAME.service"

    ensure_dir "$service_dir"

    cat > "$service_file" << EOF
[Unit]
Description=Tmux MCP Server
Documentation=https://github.com/pittcat/tmux-mcp
After=network.target

[Service]
Type=simple
ExecStart=$INSTALL_DIR/$APP_NAME
Restart=on-failure
RestartSec=5
Environment="RUST_LOG=info"
Environment="TMUX_MCP_BIND_ADDR=$BIND_ADDR"
Environment="TMUX_MCP_MAX_COMMANDS=$MAX_COMMANDS"
Environment="TMUX_MCP_COMMAND_TTL=$COMMAND_TTL"
# Teardown tools stay disabled by default. Optional single-tool override:
# Environment="TMUX_MCP_TOOLS=kill-session" (restart service + client tools/list refresh)

[Install]
WantedBy=default.target
EOF

    success "Created service file: $service_file"

    # Reload systemd
    systemctl --user daemon-reload

    # Enable and start service
    systemctl --user enable "$APP_NAME.service"
    systemctl --user restart "$APP_NAME.service"

    # Wait for service to start
    sleep 2

    if systemctl --user is-active --quiet "$APP_NAME.service"; then
        success "Service started and enabled for auto-start"
    else
        error "Service failed to start, check logs: journalctl --user -u $APP_NAME"
        exit 1
    fi
}

# Validate that automatic service configuration only targets loopback.
validate_loopback_bind() {
    local host
    if [[ "$BIND_ADDR" == \[*\]:* ]]; then
        host="${BIND_ADDR#\[}"
        host="${host%%\]*}"
    elif [[ "$BIND_ADDR" == *:* ]]; then
        host="${BIND_ADDR%:*}"
    else
        host="$BIND_ADDR"
    fi
    local host_lower
    host_lower="$(printf '%s' "$host" | tr '[:upper:]' '[:lower:]')"
    case "$host_lower" in
        127.0.0.1|localhost|::1)
            ;;
        *)
            error "Automatic service configuration only supports loopback bind addresses (got: $BIND_ADDR)"
            exit 1
            ;;
    esac
}

service_mcp_url() {
    printf 'http://%s/mcp' "$BIND_ADDR"
}

# POST an MCP JSON-RPC payload with curl. Prints the HTTP status; returns curl's
# exit code. Uses only bounded, explicit POST requests (never GET/SSE probes).
curl_post_mcp() {
    local url="$1"
    local payload="$2"
    local body_file="$3"
    local protocol_header="${4:-}"
    local -a args
    args=(--max-time 2 -sS -o "$body_file" -w '%{http_code}'
        -H 'Content-Type: application/json'
        -H 'Accept: application/json, text/event-stream'
        -X POST -d "$payload")
    if [ -n "$protocol_header" ]; then
        args+=(-H "MCP-Protocol-Version: $protocol_header")
    fi
    curl "${args[@]}" "$url"
}

# Probe the configured endpoint before touching the service or binary.
# Sets PROBE_RESULT to: compatible | free | conflict.
probe_mcp_service() {
    local url port body_file status curl_rc
    url="$(service_mcp_url)"
    port="${BIND_ADDR##*:}"
    body_file="$(mktemp "${TMPDIR:-/tmp}/tmux-mcp-probe.XXXXXX")"
    local payload='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"tmux-mcp-install","version":"1.0"}}}'

    if ! command -v curl >/dev/null 2>&1; then
        rm -f "$body_file"
        PROBE_RESULT="conflict"
        PROBE_DETAIL="curl is required to probe the MCP endpoint"
        return 0
    fi

    set +e
    status="$(curl_post_mcp "$url" "$payload" "$body_file")"
    curl_rc=$?
    set -e

    local has_listener="false"
    if command -v lsof >/dev/null 2>&1; then
        if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1; then
            has_listener="true"
        fi
    fi

    if [ "$curl_rc" -eq 0 ] && [ "$status" = "200" ] && \
        grep -Eq '"name"[[:space:]]*:[[:space:]]*"tmux-mcp-server"' "$body_file" 2>/dev/null; then
        PROBE_RESULT="compatible"
    elif [ "$curl_rc" -eq 0 ]; then
        PROBE_RESULT="conflict"
        PROBE_DETAIL="endpoint responded with HTTP $status but is not a compatible tmux-mcp server"
    elif [ "$curl_rc" -eq 7 ] && [ "$has_listener" = "false" ]; then
        PROBE_RESULT="free"
    elif [ "$curl_rc" -eq 28 ]; then
        PROBE_RESULT="conflict"
        PROBE_DETAIL="endpoint accepted the connection but did not respond before timeout"
    elif [ "$has_listener" = "true" ] || [ "$curl_rc" -ne 7 ]; then
        PROBE_RESULT="conflict"
        PROBE_DETAIL="target port is occupied by an unrecognized or non-tmux-mcp process"
    else
        PROBE_RESULT="free"
    fi
    rm -f "$body_file"
}

prepare_service_target() {
    local port="${BIND_ADDR##*:}"
    validate_loopback_bind
    info "Probing MCP endpoint http://${BIND_ADDR}/mcp ..."
    probe_mcp_service
    case "$PROBE_RESULT" in
        compatible)
            REUSE_EXISTING_SERVICE="true"
            success "Reusing existing compatible tmux-mcp service on port $port (no restart)"
            ;;
        free)
            REUSE_EXISTING_SERVICE="false"
            success "Port $port is free"
            ;;
        *)
            REUSE_EXISTING_SERVICE="false"
            error "Cannot configure port $port: ${PROBE_DETAIL:-unrecognized listener or service}. Refusing to stop or replace it. Check manually: lsof -nP -iTCP:$port -sTCP:LISTEN"
            exit 1
            ;;
    esac
}

# Create launchd service (macOS)
setup_launchd_service() {
    info "Configuring launchd service..."

    local plist_dir="$HOME/Library/LaunchAgents"
    local plist_file="$plist_dir/com.pittcat.$APP_NAME.plist"

    ensure_dir "$plist_dir"

    cat > "$plist_file" << EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.pittcat.$APP_NAME</string>

    <key>ProgramArguments</key>
    <array>
        <string>$INSTALL_DIR/$APP_NAME</string>
    </array>

    <key>EnvironmentVariables</key>
    <dict>
        <key>RUST_LOG</key>
        <string>info</string>
        <key>TMUX_MCP_BIND_ADDR</key>
        <string>$BIND_ADDR</string>
        <key>TMUX_MCP_MAX_COMMANDS</key>
        <string>$MAX_COMMANDS</string>
        <key>TMUX_MCP_COMMAND_TTL</key>
        <string>$COMMAND_TTL</string>
        <key>PATH</key>
        <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
        <!-- Teardown tools disabled by default; optional explicit single tool:
        <key>TMUX_MCP_TOOLS</key>
        <string>kill-session</string>
        (restart service and refresh client tools/list after changing) -->
    </dict>

    <key>KeepAlive</key>
    <true/>

    <key>RunAtLoad</key>
    <true/>

    <key>ThrottleInterval</key>
    <integer>5</integer>
</dict>
</plist>
EOF

    success "Created plist file: $plist_file"

    # Load and start service
    launchctl unload "$plist_file" 2>/dev/null || true
    launchctl load "$plist_file"
    launchctl start "com.pittcat.$APP_NAME" 2>/dev/null || true

    # Wait for service to start
    sleep 2

    # Check service status
    if launchctl list | grep -q "com.pittcat.$APP_NAME"; then
        success "Service started and enabled for auto-start"
    else
        warn "Service may not have started, please check manually: launchctl list | grep $APP_NAME"
    fi
}

# Setup service
setup_service() {
    info "Configuring auto-start service..."

    case "$SERVICE_TYPE" in
        systemd)
            setup_systemd_service
            ;;
        launchd)
            setup_launchd_service
            ;;
    esac
}

# Uninstall service
uninstall() {
    info "Uninstalling $APP_NAME..."

    detect_platform

    case "$SERVICE_TYPE" in
        systemd)
            systemctl --user stop "$APP_NAME.service" 2>/dev/null || true
            systemctl --user disable "$APP_NAME.service" 2>/dev/null || true
            rm -f "$HOME/.config/systemd/user/$APP_NAME.service"
            systemctl --user daemon-reload
            ;;
        launchd)
            launchctl stop "com.pittcat.$APP_NAME" 2>/dev/null || true
            launchctl unload "$HOME/Library/LaunchAgents/com.pittcat.$APP_NAME.plist" 2>/dev/null || true
            rm -f "$HOME/Library/LaunchAgents/com.pittcat.$APP_NAME.plist"
            ;;
    esac

    # Remove binary
    rm -f "$INSTALL_DIR/$APP_NAME"

    # Ask whether to delete config and data
    read -p "Delete config and data directories? [y/N] " -n 1 -r
    echo
    if [[ $REPLY =~ ^[Yy]$ ]]; then
        rm -rf "$CONFIG_DIR" "$DATA_DIR"
        success "Deleted config and data"
    fi

    success "Uninstall completed"
}

# Perform the MCP POST handshake: initialize, notifications/initialized,
# and tools/list. Returns 0 only when all three responses are valid.
verify_mcp_protocol() {
    local url="$1"
    local tmpdir status rc
    tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/tmux-mcp-verify.XXXXXX")"
    local init_payload='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"tmux-mcp-install","version":"1.0"}}}'
    local notif_payload='{"jsonrpc":"2.0","method":"notifications/initialized"}'
    local tools_payload='{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    LAST_TOOL_COUNT=""

    set +e
    status="$(curl_post_mcp "$url" "$init_payload" "$tmpdir/init" 2>/dev/null)"
    rc=$?
    set -e
    if [ "$rc" -ne 0 ] || [ "$status" != "200" ] || \
        ! grep -Eq '"name"[[:space:]]*:[[:space:]]*"tmux-mcp-server"' "$tmpdir/init" 2>/dev/null; then
        rm -rf "$tmpdir"
        return 1
    fi

    set +e
    status="$(curl_post_mcp "$url" "$notif_payload" "$tmpdir/notif" "2025-03-26" 2>/dev/null)"
    rc=$?
    set -e
    if [ "$rc" -ne 0 ] || [ "$status" != "202" ] || [ -s "$tmpdir/notif" ]; then
        rm -rf "$tmpdir"
        return 1
    fi

    set +e
    status="$(curl_post_mcp "$url" "$tools_payload" "$tmpdir/tools" "2025-03-26" 2>/dev/null)"
    rc=$?
    set -e
    if [ "$rc" -ne 0 ] || [ "$status" != "200" ] || \
        ! grep -q '"tools"[[:space:]]*:[[:space:]]*\[' "$tmpdir/tools" 2>/dev/null; then
        rm -rf "$tmpdir"
        return 1
    fi
    LAST_TOOL_COUNT="$(grep -o '"name"' "$tmpdir/tools" 2>/dev/null | wc -l | tr -d ' ')"
    rm -rf "$tmpdir"
    return 0
}

# Verify installation
verify_installation() {
    info "Verifying installation..."

    # Check binary only when this run was responsible for deploying it.
    if [ "${REUSE_EXISTING_SERVICE:-false}" != "true" ] && \
        [ ! -x "$INSTALL_DIR/$APP_NAME" ]; then
        error "Binary file does not exist or is not executable"
        exit 1
    fi

    local mcp_url
    mcp_url="$(service_mcp_url)"
    local retry=0
    local max_retry=10
    local service_ready=false

    if [ "${REUSE_EXISTING_SERVICE:-false}" != "true" ]; then
        sleep 1
    fi

    while [ "$retry" -lt "$max_retry" ]; do
        if verify_mcp_protocol "$mcp_url"; then
            service_ready=true
            break
        fi
        retry=$((retry + 1))
        info "Waiting for service to start... ($retry/$max_retry)"
        sleep 1
    done

    if [ "$service_ready" = true ]; then
        success "Service responding normally (MCP initialize + notifications + tools/list verified)"
        if [ -n "${LAST_TOOL_COUNT:-}" ] && [ "$LAST_TOOL_COUNT" -gt 0 ]; then
            info "Available tools count: $LAST_TOOL_COUNT"
        fi
    else
        error "Service verification failed against $mcp_url"
        error "Check logs: tail -f $LOG_DIR/server.log"
        exit 1
    fi

    success "Installation verification completed!"
}

# Print MCP server configuration JSON
print_mcp_config() {
    echo
    echo "========================================"
    echo "  MCP Server Configuration"
    echo "========================================"
    echo
    echo "Add this to your MCP settings:"
    echo
    cat << EOF
{
  "mcpServers": {
    "tmux": {
      "type": "http",
      "url": "http://${BIND_ADDR}/mcp"
    }
  }
}
EOF
    echo
}

# Print installation info
print_info() {
    echo
    echo "========================================"
    echo "  Tmux MCP Server Installation Complete!"
    echo "========================================"
    echo
    if [ "${REUSE_EXISTING_SERVICE:-false}" = "true" ]; then
        echo "  Mode: reused existing compatible tmux-mcp service"
    else
        echo "  Install path: $INSTALL_DIR/$APP_NAME"
    fi
    echo "  Config file: $CONFIG_DIR/"
    echo "  Log file: $LOG_DIR/server.log"
    echo "  Service address: http://$BIND_ADDR"
    echo
    echo "  Common commands:"
    case "$SERVICE_TYPE" in
        systemd)
            echo "    Check status: systemctl --user status $APP_NAME"
            echo "    View logs: journalctl --user -u $APP_NAME -f"
            echo "    Restart service: systemctl --user restart $APP_NAME"
            echo "    Stop service: systemctl --user stop $APP_NAME"
            ;;
        launchd)
            echo "    Check status: launchctl list | grep $APP_NAME"
            echo "    View logs: tail -f $LOG_DIR/server.log"
            echo "    Restart service: launchctl stop com.pittcat.$APP_NAME; launchctl start com.pittcat.$APP_NAME"
            echo "    Stop service: launchctl stop com.pittcat.$APP_NAME"
            ;;
    esac
    echo
    echo "========================================"

    # Print MCP configuration
    print_mcp_config
}

# Main function
main() {
    # Dispatch the Skills subcommand before legacy argument parsing/build checks.
    # Skill-only operations do not require Rust, tmux, or a running service.
    if [ "${1:-}" = "skills" ]; then
        shift
        if [ -x "$INSTALLER_SCRIPT_DIR/scripts/install-skills.sh" ]; then
            exec "$INSTALLER_SCRIPT_DIR/scripts/install-skills.sh" "$@"
        fi
        exec bash "$INSTALLER_SCRIPT_DIR/scripts/install-skills.sh" "$@"
    fi

    # Parse arguments
    SKIP_BUILD="false"
    BINARY_PATH=""
    UNINSTALL_MODE="false"

    while [[ $# -gt 0 ]]; do
        case $1 in
            -b|--binary)
                BINARY_PATH="$2"
                shift 2
                ;;
            -s|--skip-build)
                SKIP_BUILD="true"
                shift
                ;;
            -i|--install-dir)
                INSTALL_DIR="$2"
                shift 2
                ;;
            -c|--config-dir)
                CONFIG_DIR="$2"
                shift 2
                ;;
            --bind)
                BIND_ADDR="$2"
                shift 2
                ;;
            --max-cmd)
                MAX_COMMANDS="$2"
                shift 2
                ;;
            --ttl)
                COMMAND_TTL="$2"
                shift 2
                ;;
            -u|--uninstall)
                UNINSTALL_MODE="true"
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                error "Unknown option: $1"
                usage
                exit 1
                ;;
        esac
    done

    # Uninstall mode
    if [ "$UNINSTALL_MODE" = "true" ]; then
        uninstall
        exit 0
    fi

    echo "========================================"
    echo "  Tmux MCP Server Installation Script"
    echo "========================================"
    echo

    # Detect platform
    detect_platform

    # Check dependencies
    check_dependencies

    # Probe the target before creating files or touching a service.
    # Compatible services are reused; unknown listeners are never killed.
    prepare_service_target

    if [ "$REUSE_EXISTING_SERVICE" = "true" ]; then
        info "Reusing existing compatible service; skipping binary build/install and service restart"
    else
        # Create required directories
        ensure_dir "$INSTALL_DIR"
        ensure_dir "$CONFIG_DIR"
        ensure_dir "$LOG_DIR"

        # Get binary file
        if [ -n "$BINARY_PATH" ]; then
            # Use specified binary file
            if [ ! -f "$BINARY_PATH" ]; then
                error "Specified binary file does not exist: $BINARY_PATH"
                exit 1
            fi
            info "Using specified binary: $BINARY_PATH"
            install_binary "$BINARY_PATH"
        elif [ "$SKIP_BUILD" = "true" ]; then
            # Skip build, check if already installed
            if [ ! -f "$INSTALL_DIR/$APP_NAME" ]; then
                error "No installed binary found: $INSTALL_DIR/$APP_NAME"
                info "Please use --binary to specify binary path, or remove --skip-build to build from source"
                exit 1
            fi
            info "Using already installed binary"
        else
            # Build from source
            build_from_source
            install_binary "$BINARY_PATH"
        fi

        # Configure service
        setup_service
    fi

    # Verify installation
    verify_installation

    # Print info
    print_info
}

main "$@"
