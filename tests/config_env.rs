//! Tests for configuration parsing from environment variables
//!
//! These tests modify global process environment variables and use serial_test
//! to ensure they run serially and avoid interference.

use serial_test::serial;
use std::env;

/// Save and restore environment helper
struct EnvGuard {
    vars: Vec<(String, Option<String>)>,
}

impl EnvGuard {
    fn new() -> Self {
        EnvGuard { vars: Vec::new() }
    }

    fn set(&mut self, key: &str, value: &str) {
        let prev = env::var(key).ok();
        env::set_var(key, value);
        self.vars.push((key.to_string(), prev));
    }

    fn remove(&mut self, key: &str) {
        let prev = env::var(key).ok();
        env::remove_var(key);
        self.vars.push((key.to_string(), prev));
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.vars.drain(..).rev() {
            match value {
                Some(v) => env::set_var(&key, &v),
                None => env::remove_var(&key),
            }
        }
    }
}

/// Test default configuration values when no env vars are set
#[test]
#[serial]
fn test_default_bind_address() {
    let mut guard = EnvGuard::new();
    guard.remove("TMUX_MCP_BIND_ADDR");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.bind_addr, "127.0.0.1:8090");
}

/// Test custom bind address from env var
#[test]
#[serial]
fn test_custom_bind_address() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_BIND_ADDR", "0.0.0.0:3000");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.bind_addr, "0.0.0.0:3000");
}

/// Test default max commands
#[test]
#[serial]
fn test_default_max_commands() {
    let mut guard = EnvGuard::new();
    guard.remove("TMUX_MCP_MAX_COMMANDS");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.max_commands, 1000);
}

/// Test custom max commands from env var
#[test]
#[serial]
fn test_custom_max_commands() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_MAX_COMMANDS", "500");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.max_commands, 500);
}

/// Test default command TTL
#[test]
#[serial]
fn test_default_command_ttl() {
    let mut guard = EnvGuard::new();
    guard.remove("TMUX_MCP_COMMAND_TTL");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.command_ttl_seconds, 600);
}

/// Test custom command TTL from env var
#[test]
#[serial]
fn test_custom_command_ttl() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_COMMAND_TTL", "300");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.command_ttl_seconds, 300);
}

/// Test invalid max commands falls back to default
#[test]
#[serial]
fn test_invalid_max_commands_falls_back() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_MAX_COMMANDS", "not_a_number");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.max_commands, 1000); // Falls back to default
}

/// Test invalid command TTL falls back to default
#[test]
#[serial]
fn test_invalid_command_ttl_falls_back() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_COMMAND_TTL", "-100");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.command_ttl_seconds, 600); // Falls back to default
}

/// Test all env vars set together
#[test]
#[serial]
fn test_all_env_vars_together() {
    let mut guard = EnvGuard::new();
    guard.set("TMUX_MCP_BIND_ADDR", "192.168.1.1:9000");
    guard.set("TMUX_MCP_MAX_COMMANDS", "2000");
    guard.set("TMUX_MCP_COMMAND_TTL", "1200");

    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.bind_addr, "192.168.1.1:9000");
    assert_eq!(config.max_commands, 2000);
    assert_eq!(config.command_ttl_seconds, 1200);
}

use tmux_mcp_server::mcp::toolset::Toolset;
use tmux_mcp_server::tmux::client::TmuxSocket;

fn clear_agent_env(guard: &mut EnvGuard) {
    for key in [
        "TMUX_MCP_WAIT_MAX_SECONDS",
        "TMUX_MCP_MAX_RESPONSE_BYTES",
        "TMUX_MCP_SOCKET",
        "TMUX_MCP_SOCKET_PATH",
        "TMUX_MCP_TMUX_BIN",
        "TMUX_MCP_TOOLSETS",
        "TMUX_MCP_TOOLS",
        "TMUX_MCP_EXCLUDE_TOOLS",
        "TMUX_MCP_SUPPRESS_HISTORY",
        "TMUX_MCP_SHELL",
    ] {
        guard.remove(key);
    }
}

#[test]
#[serial]
fn test_agent_defaults() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.wait_max_seconds, 30.0);
    assert_eq!(config.max_response_bytes, 131072);
    assert!(config.socket_name.is_none());
    assert!(config.socket_path.is_none());
    assert_eq!(config.tmux_bin, "tmux");
    assert_eq!(
        config.toolsets,
        std::collections::BTreeSet::from([Toolset::Inspect, Toolset::Manage, Toolset::Execute])
    );
    assert!(config.tools.is_empty());
    assert!(config.exclude_tools.is_empty());
    assert!(config.suppress_history);
    assert!(config.is_tool_enabled("list-sessions", Toolset::Inspect));
    assert!(!config.is_tool_enabled("kill-pane", Toolset::Teardown));
}

#[test]
#[serial]
fn test_wait_ceiling_clamp_fallback_and_response_bytes() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    guard.set("TMUX_MCP_WAIT_MAX_SECONDS", "999");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .wait_max_seconds,
        120.0
    );
    guard.set("TMUX_MCP_WAIT_MAX_SECONDS", "0.1");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .wait_max_seconds,
        1.0
    );
    guard.set("TMUX_MCP_WAIT_MAX_SECONDS", "not-a-number");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .wait_max_seconds,
        30.0
    );
    guard.set("TMUX_MCP_MAX_RESPONSE_BYTES", "0");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .max_response_bytes,
        131072
    );
    guard.set("TMUX_MCP_MAX_RESPONSE_BYTES", "4096");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .max_response_bytes,
        4096
    );
}

#[test]
#[serial]
fn test_socket_and_tmux_bin_resolution() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    guard.set("TMUX_MCP_SOCKET", "alpha");
    guard.set("TMUX_MCP_TMUX_BIN", "/opt/bin/tmux");
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(config.tmux_bin, "/opt/bin/tmux");
    assert_eq!(
        config.resolve_target_checked(None, None).unwrap().socket,
        Some(TmuxSocket::Name("alpha".to_string()))
    );
    guard.set("TMUX_MCP_SOCKET_PATH", "/tmp/custom.sock");
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert_eq!(
        config.resolve_target_checked(None, None).unwrap().socket,
        Some(TmuxSocket::Path("/tmp/custom.sock".to_string()))
    );
    assert_eq!(
        config
            .resolve_target_checked(Some("beta"), None)
            .unwrap()
            .socket,
        Some(TmuxSocket::Name("beta".to_string()))
    );
}

#[test]
#[serial]
fn test_toolset_and_tool_filters() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    guard.set("TMUX_MCP_TOOLSETS", "inspect,teardown");
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert!(config.is_tool_enabled("kill-pane", Toolset::Teardown));
    assert!(!config.is_tool_enabled("run-command", Toolset::Execute));

    guard.set("TMUX_MCP_TOOLS", "run-command");
    guard.set("TMUX_MCP_EXCLUDE_TOOLS", "kill-pane");
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert!(config.is_tool_enabled("run-command", Toolset::Execute));
    assert!(!config.is_tool_enabled("kill-pane", Toolset::Teardown));

    guard.set("TMUX_MCP_TOOLSETS", "");
    let config = tmux_mcp_server::config::Config::from_env().unwrap();
    assert!(config.toolsets.is_empty());
    assert!(config.is_tool_enabled("run-command", Toolset::Execute));

    guard.set("TMUX_MCP_TOOLSETS", "bogus");
    assert!(tmux_mcp_server::config::Config::from_env().is_err());
    guard.set("TMUX_MCP_TOOLSETS", "inspect");
    guard.set("TMUX_MCP_TOOLS", "not-a-tool");
    assert!(tmux_mcp_server::config::Config::from_env().is_err());
    guard.set("TMUX_MCP_TOOLS", "");
    guard.set("TMUX_MCP_EXCLUDE_TOOLS", "not-a-tool");
    assert!(tmux_mcp_server::config::Config::from_env().is_err());
}

#[test]
#[serial]
fn test_history_and_shell_env() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    guard.set("TMUX_MCP_SUPPRESS_HISTORY", "0");
    assert!(
        !tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .suppress_history
    );
    guard.set("TMUX_MCP_SUPPRESS_HISTORY", "1");
    assert!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .suppress_history
    );
    guard.set("TMUX_MCP_SUPPRESS_HISTORY", "true");
    assert!(tmux_mcp_server::config::Config::from_env().is_err());
    guard.set("TMUX_MCP_SUPPRESS_HISTORY", "0");
    guard.set("TMUX_MCP_SHELL", "fish");
    assert_eq!(
        tmux_mcp_server::config::Config::from_env()
            .unwrap()
            .shell_type,
        tmux_mcp_server::tmux::models::ShellType::Fish
    );
}

#[test]
#[serial]
fn test_unknown_shell_env_rejected() {
    let mut guard = EnvGuard::new();
    clear_agent_env(&mut guard);
    guard.set("TMUX_MCP_SHELL", "nushell");
    assert!(tmux_mcp_server::config::Config::from_env().is_err());
}
