use std::path::Path;

use crate::error::{Result, TmuxMcpError};
use crate::tmux::client::{TmuxClient, TmuxTarget};

#[derive(Clone, Debug, Default)]
pub struct CallerIdentity {
    pub pane_id: Option<String>,
    pub socket_path: Option<String>,
    pub inside_tmux: bool,
}

impl CallerIdentity {
    pub fn from_env() -> Self {
        let pane_id = std::env::var("TMUX_PANE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let tmux = std::env::var("TMUX")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let socket_path = tmux
            .as_deref()
            .and_then(|value| value.split(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        Self {
            pane_id,
            inside_tmux: tmux.is_some() || std::env::var("TMUX_PANE").is_ok(),
            socket_path,
        }
    }
}

fn canonical_or_raw(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string())
}

pub fn caller_on_server(caller: &CallerIdentity, target_socket_path: Option<&str>) -> bool {
    if !caller.inside_tmux {
        return false;
    }
    let Some(target) = target_socket_path.filter(|v| !v.trim().is_empty()) else {
        return true;
    };
    let Some(caller_socket) = caller.socket_path.as_deref() else {
        return true;
    };
    if caller_socket.trim().is_empty() {
        return true;
    }
    if canonical_or_raw(caller_socket) == canonical_or_raw(target) {
        return true;
    }
    let caller_name = Path::new(caller_socket)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let target_name = Path::new(target)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    !caller_name.is_empty() && caller_name == target_name
}

async fn target_socket_path(client: &TmuxClient, target: &TmuxTarget) -> Option<String> {
    client
        .run(target, &["display-message", "-p", "#{socket_path}"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub async fn guard_kill_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    caller: &CallerIdentity,
    pane_id: &str,
) -> Result<()> {
    if !caller.inside_tmux {
        return Ok(());
    }
    let Some(caller_pane) = caller.pane_id.as_deref() else {
        return Ok(());
    };
    if caller_pane != pane_id {
        return Ok(());
    }
    let socket = target_socket_path(client, target).await;
    if caller_on_server(caller, socket.as_deref()) {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing to kill the pane running this MCP server".to_string(),
        ));
    }
    Ok(())
}

pub async fn guard_kill_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    caller: &CallerIdentity,
    window_id: &str,
) -> Result<()> {
    if !caller.inside_tmux {
        return Ok(());
    }
    let Ok(rows) = client
        .run(target, &["list-panes", "-t", window_id, "-F", "#{pane_id}"])
        .await
    else {
        return Ok(());
    };
    let Some(caller_pane) = caller.pane_id.as_deref() else {
        return Ok(());
    };
    if !rows.lines().any(|line| line.trim() == caller_pane) {
        return Ok(());
    }
    let socket = target_socket_path(client, target).await;
    if caller_on_server(caller, socket.as_deref()) {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing to kill the window containing the MCP server's pane".to_string(),
        ));
    }
    Ok(())
}

pub async fn guard_kill_session(
    client: &TmuxClient,
    target: &TmuxTarget,
    caller: &CallerIdentity,
    session_id: &str,
) -> Result<()> {
    if !caller.inside_tmux {
        return Ok(());
    }
    let Ok(rows) = client
        .run(
            target,
            &["list-panes", "-t", session_id, "-F", "#{pane_id}"],
        )
        .await
    else {
        return Ok(());
    };
    let Some(caller_pane) = caller.pane_id.as_deref() else {
        return Ok(());
    };
    if !rows.lines().any(|line| line.trim() == caller_pane) {
        return Ok(());
    }
    let socket = target_socket_path(client, target).await;
    if caller_on_server(caller, socket.as_deref()) {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing to kill the session containing the MCP server's pane".to_string(),
        ));
    }
    Ok(())
}

pub async fn guard_kill_server(
    client: &TmuxClient,
    target: &TmuxTarget,
    caller: &CallerIdentity,
) -> Result<()> {
    if !caller.inside_tmux {
        return Ok(());
    }
    let socket = target_socket_path(client, target).await;
    if caller_on_server(caller, socket.as_deref()) {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing to kill the tmux server running this MCP server".to_string(),
        ));
    }
    Ok(())
}
