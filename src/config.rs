use std::collections::BTreeSet;

use anyhow::{anyhow, Result};

use crate::mcp::toolset::Toolset;
use crate::tmux::client::{TmuxSocket, TmuxTarget};
use crate::tmux::models::ShellType;

pub const DEFAULT_WAIT_MAX_SECONDS: f64 = 30.0;
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 131_072;
pub const WAIT_MAX_SECONDS_FLOOR: f64 = 1.0;
pub const WAIT_MAX_SECONDS_LIMIT: f64 = 120.0;

#[derive(Debug, Clone)]
pub struct Config {
    pub bind_addr: String,
    pub max_commands: usize,
    pub command_ttl_seconds: u64,
    pub shell_type: ShellType,
    pub wait_max_seconds: f64,
    pub max_response_bytes: usize,
    pub socket_name: Option<String>,
    pub socket_path: Option<String>,
    pub tmux_bin: String,
    pub toolsets: BTreeSet<Toolset>,
    pub tools: BTreeSet<String>,
    pub exclude_tools: BTreeSet<String>,
    pub suppress_history: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:8090".to_string(),
            max_commands: 1000,
            command_ttl_seconds: 600,
            shell_type: ShellType::Bash,
            wait_max_seconds: DEFAULT_WAIT_MAX_SECONDS,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            socket_name: None,
            socket_path: None,
            tmux_bin: "tmux".to_string(),
            toolsets: BTreeSet::from([Toolset::Inspect, Toolset::Manage, Toolset::Execute]),
            tools: BTreeSet::new(),
            exclude_tools: BTreeSet::new(),
            suppress_history: true,
        }
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_positive_usize(key: &str, default: usize) -> usize {
    match std::env::var(key) {
        Ok(raw) => match raw.trim().parse::<usize>() {
            Ok(value) if value > 0 => value,
            _ => {
                tracing::warn!("invalid {key}={raw:?}, falling back to {default}");
                default
            }
        },
        Err(_) => default,
    }
}

fn parse_wait_max_seconds() -> f64 {
    let key = "TMUX_MCP_WAIT_MAX_SECONDS";
    let Ok(raw) = std::env::var(key) else {
        return DEFAULT_WAIT_MAX_SECONDS;
    };
    let parsed = match raw.trim().parse::<f64>() {
        Ok(value) if value.is_finite() => value,
        _ => {
            tracing::warn!("invalid {key}={raw:?}, falling back to {DEFAULT_WAIT_MAX_SECONDS}");
            return DEFAULT_WAIT_MAX_SECONDS;
        }
    };
    let clamped = parsed.clamp(WAIT_MAX_SECONDS_FLOOR, WAIT_MAX_SECONDS_LIMIT);
    if clamped != parsed {
        tracing::warn!("{key}={raw:?} out of range, clamped to {clamped}");
    }
    clamped
}

fn parse_csv_env(key: &str) -> Vec<String> {
    match std::env::var(key) {
        Ok(raw) => raw
            .split(',')
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn validate_tool_names(key: &str, names: &BTreeSet<String>) -> Result<()> {
    let known = crate::mcp::registry::all_tool_names();
    for name in names {
        if !known.contains(&name.as_str()) {
            return Err(anyhow!("Unknown tool name in {key}: {name}"));
        }
    }
    Ok(())
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let bind_addr =
            std::env::var("TMUX_MCP_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8090".to_string());

        let max_commands = std::env::var("TMUX_MCP_MAX_COMMANDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1000);

        let command_ttl_seconds = std::env::var("TMUX_MCP_COMMAND_TTL")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600);

        let shell_type = match std::env::var("TMUX_MCP_SHELL") {
            Ok(raw) => ShellType::parse(&raw).ok_or_else(|| {
                anyhow!("Unsupported TMUX_MCP_SHELL value {raw:?}; expected bash, zsh, or fish")
            })?,
            Err(_) => ShellType::Bash,
        };

        let wait_max_seconds = parse_wait_max_seconds();
        let max_response_bytes =
            parse_positive_usize("TMUX_MCP_MAX_RESPONSE_BYTES", DEFAULT_MAX_RESPONSE_BYTES);

        let socket_name = non_empty_env("TMUX_MCP_SOCKET");
        let socket_path = non_empty_env("TMUX_MCP_SOCKET_PATH");
        let tmux_bin = non_empty_env("TMUX_MCP_TMUX_BIN").unwrap_or_else(|| "tmux".to_string());

        let toolsets = match std::env::var("TMUX_MCP_TOOLSETS") {
            Ok(raw) => {
                let mut set = BTreeSet::new();
                for token in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                    match Toolset::parse(token) {
                        Some(toolset) => {
                            set.insert(toolset);
                        }
                        None => {
                            return Err(anyhow!("Unknown toolset in TMUX_MCP_TOOLSETS: {token}"));
                        }
                    }
                }
                set
            }
            Err(_) => BTreeSet::from([Toolset::Inspect, Toolset::Manage, Toolset::Execute]),
        };

        let tools: BTreeSet<String> = parse_csv_env("TMUX_MCP_TOOLS").into_iter().collect();
        let exclude_tools: BTreeSet<String> = parse_csv_env("TMUX_MCP_EXCLUDE_TOOLS")
            .into_iter()
            .collect();
        validate_tool_names("TMUX_MCP_TOOLS", &tools)?;
        validate_tool_names("TMUX_MCP_EXCLUDE_TOOLS", &exclude_tools)?;

        let suppress_history = match std::env::var("TMUX_MCP_SUPPRESS_HISTORY") {
            Ok(value) if value == "1" => true,
            Ok(value) if value == "0" => false,
            Ok(_) => {
                return Err(anyhow!(
                    "TMUX_MCP_SUPPRESS_HISTORY must be unset, '0', or '1'"
                ));
            }
            Err(_) => true,
        };

        Ok(Config {
            bind_addr,
            max_commands,
            command_ttl_seconds,
            shell_type,
            wait_max_seconds,
            max_response_bytes,
            socket_name,
            socket_path,
            tmux_bin,
            toolsets,
            tools,
            exclude_tools,
            suppress_history,
        })
    }

    pub fn is_tool_enabled(&self, name: &str, toolset: Toolset) -> bool {
        if self.exclude_tools.contains(name) {
            return false;
        }
        if self.tools.contains(name) {
            return true;
        }
        self.toolsets.contains(&toolset)
    }

    pub fn resolve_target_checked(
        &self,
        socket_name: Option<&str>,
        socket_path: Option<&str>,
    ) -> crate::error::Result<TmuxTarget> {
        use crate::error::TmuxMcpError;
        use crate::tmux::client::{
            inherited_tmux_socket, is_socket_path_file, validate_socket_name, validate_socket_path,
        };
        if socket_name.is_some() && socket_path.is_some() {
            return Err(TmuxMcpError::InvalidParameter(
                "socketName and socketPath are mutually exclusive".to_string(),
            ));
        }
        if let Some(name) = socket_name {
            validate_socket_name(name).map_err(TmuxMcpError::InvalidParameter)?;
            return Ok(TmuxTarget {
                socket: Some(TmuxSocket::Name(name.to_string())),
            });
        }
        if let Some(path) = socket_path {
            validate_socket_path(path, self.socket_path.as_deref())
                .map_err(TmuxMcpError::InvalidParameter)?;
            return Ok(TmuxTarget {
                socket: Some(TmuxSocket::Path(path.to_string())),
            });
        }
        if let Some(path) = &self.socket_path {
            if !std::path::Path::new(path).is_absolute() {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "configured TMUX_MCP_SOCKET_PATH must be absolute: {path}"
                )));
            }
            return Ok(TmuxTarget {
                socket: Some(TmuxSocket::Path(path.clone())),
            });
        }
        if let Some(name) = &self.socket_name {
            validate_socket_name(name).map_err(TmuxMcpError::InvalidParameter)?;
            return Ok(TmuxTarget {
                socket: Some(TmuxSocket::Name(name.clone())),
            });
        }
        if let Some(path) = inherited_tmux_socket() {
            if !is_socket_path_file(&path) {
                return Err(TmuxMcpError::TmuxNotAvailable);
            }
            return Ok(TmuxTarget {
                socket: Some(TmuxSocket::Path(path)),
            });
        }
        Ok(TmuxTarget { socket: None })
    }
}
