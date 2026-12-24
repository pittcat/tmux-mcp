use crate::error::{Result, TmuxMcpError};
use crate::tmux::client::{canonical_or_raw, strip_one_eol, TmuxClient, TmuxTarget};
use crate::tmux::parser;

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

pub fn caller_on_server(caller: &CallerIdentity, target_socket_path: Option<&str>) -> bool {
    if !caller.inside_tmux {
        return false;
    }
    let Some(target) = target_socket_path.filter(|v| !v.trim().is_empty()) else {
        return true;
    };
    let Some(caller_socket) = caller
        .socket_path
        .as_deref()
        .filter(|v| !v.trim().is_empty())
    else {
        return true;
    };
    canonical_or_raw(caller_socket) == canonical_or_raw(target)
}

async fn target_socket_path(client: &TmuxClient, target: &TmuxTarget) -> Result<String> {
    let raw = client
        .run(target, &["display-message", "-p", "#{socket_path}"])
        .await
        .map_err(|err| {
            TmuxMcpError::InvalidParameter(format!(
                "refusing protected operation: cannot verify target server socket ({err})"
            ))
        })?;
    let socket = strip_one_eol(raw);
    if socket.trim().is_empty() {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing protected operation: target server socket path is empty".to_string(),
        ));
    }
    Ok(socket)
}

fn require_caller_pane<'a>(caller: &'a CallerIdentity, action: &str) -> Result<&'a str> {
    caller
        .pane_id
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            TmuxMcpError::InvalidParameter(format!(
                "refusing {action}: daemon runs inside tmux but its pane identity (TMUX_PANE) cannot be verified"
            ))
        })
}

async fn pane_ids_in_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: &str,
) -> Result<Vec<String>> {
    let raw = client
        .run(target, &["list-panes", "-t", window_id, "-F", "#{pane_id}"])
        .await
        .map_err(|err| {
            TmuxMcpError::InvalidParameter(format!(
                "refusing protected operation: cannot enumerate panes in window {window_id} ({err})"
            ))
        })?;
    let text = strip_one_eol(raw);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !parser::is_pane_id(line) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "refusing protected operation: malformed pane ID row while checking window {window_id}"
            )));
        }
        ids.push(line.to_string());
    }
    Ok(ids)
}

async fn window_ids_in_session(
    client: &TmuxClient,
    target: &TmuxTarget,
    session_id: &str,
) -> Result<Vec<String>> {
    let raw = client
        .run(
            target,
            &["list-windows", "-t", session_id, "-F", "#{window_id}"],
        )
        .await
        .map_err(|err| {
            TmuxMcpError::InvalidParameter(format!(
                "refusing protected operation: cannot enumerate all windows in session {session_id} ({err})"
            ))
        })?;
    let text = strip_one_eol(raw);
    if text.is_empty() {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "refusing protected operation: session {session_id} returned zero windows during protection check"
        )));
    }
    let mut ids = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !parser::is_window_id(line) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "refusing protected operation: malformed window ID row while checking session {session_id}"
            )));
        }
        ids.push(line.to_string());
    }
    Ok(ids)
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
    let socket = target_socket_path(client, target).await?;
    if !caller_on_server(caller, Some(&socket)) {
        return Ok(());
    }
    let caller_pane = require_caller_pane(caller, "kill-pane")?;
    if caller_pane == pane_id {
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
    let socket = target_socket_path(client, target).await?;
    if !caller_on_server(caller, Some(&socket)) {
        return Ok(());
    }
    let caller_pane = require_caller_pane(caller, "kill-window")?;
    let panes = pane_ids_in_window(client, target, window_id).await?;
    if panes.iter().any(|id| id == caller_pane) {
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
    let socket = target_socket_path(client, target).await?;
    if !caller_on_server(caller, Some(&socket)) {
        return Ok(());
    }
    let caller_pane = require_caller_pane(caller, "kill-session")?;
    let windows = window_ids_in_session(client, target, session_id).await?;
    for window_id in &windows {
        let panes = pane_ids_in_window(client, target, window_id).await?;
        if panes.iter().any(|id| id == caller_pane) {
            return Err(TmuxMcpError::InvalidParameter(
                "refusing to kill the session containing the MCP server's pane".to_string(),
            ));
        }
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
    let socket = target_socket_path(client, target).await?;
    if caller_on_server(caller, Some(&socket)) {
        return Err(TmuxMcpError::InvalidParameter(
            "refusing to kill the tmux server running this MCP server".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs as unix_fs;

    #[test]
    fn caller_server_comparison_uses_canonical_paths_not_basenames() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("a");
        let dir_b = tmp.path().join("b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let sock_a = dir_a.join("same_name");
        let sock_b = dir_b.join("same_name");
        for path in [&sock_a, &sock_b] {
            unix_fs::symlink("nonexistent-target", path).unwrap();
        }

        let caller = CallerIdentity {
            pane_id: Some("%1".to_string()),
            socket_path: Some(sock_a.to_string_lossy().to_string()),
            inside_tmux: true,
        };
        assert!(caller_on_server(
            &caller,
            Some(sock_a.to_string_lossy().as_ref())
        ));
        assert!(!caller_on_server(
            &caller,
            Some(sock_b.to_string_lossy().as_ref())
        ));
    }
}
