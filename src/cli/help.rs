//! Help text surfaced by `tmux-mcp-server help` and `install --help`.

pub fn help_text() -> String {
    format!(
        "\
{name} {version}
MCP server for tmux sessions over stateless Streamable HTTP, with bundled
client Skills and MCP configuration installation.

USAGE:
    tmux-mcp-server [serve]              Start the MCP HTTP server (default)
    tmux-mcp-server help                 Show this help
    tmux-mcp-server install [OPTIONS]    Install bundled Skills and MCP config
    tmux-mcp-server version              Show version

SERVER:
    Default endpoint: http://127.0.0.1:8090/mcp (Streamable HTTP)
    No arguments starts the shared local daemon. Run it through `./install.sh`
    from the repository to install/update the launchd or systemd user service.

CONFIGURATION (environment variables):
    TMUX_MCP_BIND_ADDR           Bind address (default: 127.0.0.1:8090)
    TMUX_MCP_MAX_COMMANDS        Max tracked commands (default: 1000)
    TMUX_MCP_COMMAND_TTL         Command TTL seconds (default: 600)
    TMUX_MCP_SHELL               Shell type: bash|zsh|fish (default: bash)
    TMUX_MCP_WAIT_MAX_SECONDS    Wait tool cap, 1-120 (default: 30)
    TMUX_MCP_MAX_RESPONSE_BYTES  Max response bytes (default: 131072)
    TMUX_MCP_SOCKET              tmux socket name (-L, name only; mutually exclusive with socketPath)
    TMUX_MCP_SOCKET_PATH         absolute tmux socket path (-S, explicit config override)
    TMUX_MCP_TMUX_BIN            tmux executable (default: tmux)
    TMUX_MCP_TOOLSETS            Comma list: inspect,manage,execute,teardown
                                 (default: inspect,manage,execute)
    TMUX_MCP_TOOLS               Comma list of extra allowed tools (e.g. kill-session only);
                                 teardown tools (4 kill tools) stay off by default. After changing,
                                 restart the service and refresh client tools/list.
    TMUX_MCP_EXCLUDE_TOOLS       Comma list of tool names to hide (highest priority)
    TMUX_MCP_SUPPRESS_HISTORY    1 (default) prefixes sent commands with a space for
                                 HIST_IGNORE_SPACE/history-ignorespace shells, 0 omits it

BUNDLED SKILLS (embedded in this binary):
    tmux-mcp (--skill user)      Use the tmux MCP server: discover targets,
                                 read bounded output, run/wait for commands,
                                 treat pane content as untrusted data.
    tmux-mcp-dev (--skill dev)   Contribute to the tmux-mcp-server repository:
                                 tool registry, handlers, tmux layer, transport,
                                 and contract tests.
    --skill all installs both. No source checkout is required.

INSTALL:
    tmux-mcp-server install [OPTIONS]

    Installs the bundled Skills into client skill directories and writes/merges
    MCP client configuration. Target selection:
      (default)                  Global install for the current user (--global)
      --global                   Same as default: current user scope
      --dir DIR, --project DIR   Project install under DIR (must exist)
      --skills-dir DIR           Raw Skills directory: writes DIR/<skill-name>/

    Client and content selection:
      --client claude|codex|all  Clients to install for (default: all)
      --skill user|dev|all       Bundled Skills to install (default: user)
      --url URL                  MCP endpoint (default: http://127.0.0.1:8090/mcp)
      --mcp-json FILE            Also write/merge an MCP JSON file at FILE
      --no-config                Install Skills only; skip MCP configuration
      --dry-run                  Print planned writes; create nothing

    Client and configuration paths:
      Client  Scope    Skills path                  MCP configuration
      Claude  global   ~/.claude/skills/            Claude CLI user scope:
                                                    claude mcp add --scope user \\
                                                      --transport http tmux URL
      Claude  project  <DIR>/.claude/skills/        <DIR>/.mcp.json
      Codex   global   ~/.agents/skills/            ${{CODEX_HOME:-~/.codex}}/config.toml
      Codex   project  <DIR>/.agents/skills/        <DIR>/.codex/config.toml

    MCP JSON format written by --mcp-json and Claude project installs:
      {{
        \"mcpServers\": {{
          \"tmux\": {{
            \"type\": \"http\",
            \"url\": \"http://127.0.0.1:8090/mcp\"
          }}
        }}
      }}

    Registration rules:
      - Preferred server name is \"tmux\".
      - An existing registration pointing at the same URL (any name) is reused.
      - A same-name \"tmux\" registration with a different URL is a conflict;
        the installer stops without overwriting it.
      - Existing unrelated keys, servers, and comments are preserved.
      - Claude global config is managed through the `claude` CLI when available;
        otherwise the exact manual command is printed.
      - Codex project config may require trusting the project, and Claude Code
        may require approving the project MCP server; the installer does not
        accept those prompts for you.

INSTALL EXAMPLES:
    # Global: both Skills and MCP config for Claude Code and Codex
    tmux-mcp-server install --global --client all --skill all

    # Project: both Skills, .mcp.json and .codex/config.toml
    tmux-mcp-server install --dir ./my-project --client all --skill all

    # Project: only Claude, write an explicit MCP JSON file too
    tmux-mcp-server install --dir . --client claude --mcp-json ./mcp.json

    # Skills only into a custom directory (no MCP config)
    tmux-mcp-server install --skills-dir /opt/tmux-skills --skill all --no-config

    # Preview every write
    tmux-mcp-server install --dir . --client all --skill all --dry-run

RELATED REPOSITORY COMMANDS:
    ./install.sh                    Deploy/update the launchd/systemd service
    ./install.sh skills --help      Repo installer with update/doctor/uninstall
    ./install.sh skills doctor ...  Diagnose service, protocol, and registration
",
        name = env!("CARGO_PKG_NAME"),
        version = env!("CARGO_PKG_VERSION"),
    )
}

pub fn install_help() -> String {
    "\
USAGE:
    tmux-mcp-server install [--global | --dir DIR | --skills-dir DIR] [OPTIONS]

Install bundled Skills and MCP client configuration.

SCOPE (choose at most one; default --global):
    --global                  Current user: ~/.claude/skills, ~/.agents/skills,
                              Codex config, Claude CLI user scope
    --dir DIR, --project DIR  Project directory (must exist): <DIR>/.claude/skills,
                              <DIR>/.agents/skills, <DIR>/.mcp.json,
                              <DIR>/.codex/config.toml
    --skills-dir DIR          Raw Skills install: writes DIR/<skill-name>/ only

OPTIONS:
    --client claude|codex|all Client(s) to target (default: all)
    --skill user|dev|all      Skills to install (default: user)
    --url URL                 MCP endpoint URL
                              (default: http://127.0.0.1:8090/mcp)
    --mcp-json FILE           Also write/merge an MCP JSON file at FILE
    --no-config               Skills only; skip all MCP configuration
    --dry-run                 Preview writes without creating anything
    -h, --help                Show this help

EXAMPLES:
    tmux-mcp-server install --global --client all --skill all
    tmux-mcp-server install --dir ./app --client claude
    tmux-mcp-server install --skills-dir ~/.claude/skills --skill user --no-config
    tmux-mcp-server install --global --mcp-json ~/.config/tmux-mcp/mcp.json
"
    .to_string()
}
