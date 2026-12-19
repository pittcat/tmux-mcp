use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

use crate::error::{Result, TmuxMcpError};
use crate::mcp::handlers::{
    arg_required_str, arg_u64, invalid, ok_value, resolve_pane, resolve_session, resolve_window,
    TargetArgs, ToolRuntime,
};
use crate::mcp::tool_result::CallToolResult;
use crate::tmux::client::{TmuxRunError, TmuxSocket, TmuxTarget};
use crate::tmux::models::ServerInfo;
use crate::tmux::parser::FIELD_SEP;
use crate::tmux::safety::guard_kill_server;
use crate::tmux::service;

const SERVER_INFO_FORMAT: &str = "#{socket_path}␞#{pid}␞#{start_time}␞#{version}";

fn parse_server_info_output(output: &str) -> Option<ServerInfo> {
    let lines: Vec<&str> = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let first = lines.first()?;
    let parts: Vec<&str> = first.split(FIELD_SEP).collect();
    let get = |idx: usize| parts.get(idx).copied().unwrap_or("").trim();
    Some(ServerInfo {
        socket_path: get(0).to_string(),
        server_pid: get(1).parse().unwrap_or(0),
        start_time: get(2).parse().unwrap_or(0),
        version: get(3).to_string(),
        session_count: lines.len(),
    })
}

async fn server_info_for(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    timeout_secs: Option<u64>,
) -> Result<ServerInfo> {
    let args = ["list-sessions", "-F", SERVER_INFO_FORMAT];
    let (output, timeout_hit) = match timeout_secs {
        Some(secs) => match runtime
            .client
            .run_bounded(target, &args, Duration::from_secs(secs))
            .await
        {
            Ok(out) => (out, false),
            Err(TmuxRunError::Timeout) => (String::new(), true),
            Err(TmuxRunError::Tmux(err)) => return Err(err),
        },
        None => (runtime.client.run(target, &args).await?, false),
    };
    if timeout_hit {
        return Err(TmuxMcpError::TmuxTimeout(timeout_secs.unwrap_or(10)));
    }
    parse_server_info_output(&output).ok_or_else(|| {
        TmuxMcpError::TmuxError("Failed to read tmux server information".to_string())
    })
}

pub async fn handle_get_server_info(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let info = server_info_for(runtime, &target, None).await?;
    ok_value(info)
}

fn discover_socket_paths(runtime: &ToolRuntime) -> Vec<PathBuf> {
    let root = std::env::var("TMUX_TMPDIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut tmux_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with("tmux-"))
            {
                tmux_dirs.push(path);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        for dir in &tmux_dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if entry
                        .metadata()
                        .map(|meta| meta.file_type().is_socket())
                        .unwrap_or(false)
                    {
                        paths.push(path);
                    }
                }
            }
        }
    }
    if let Some(path) = &runtime.config.socket_path {
        paths.push(PathBuf::from(path));
    }
    if let Some(name) = &runtime.config.socket_name {
        for dir in &tmux_dirs {
            paths.push(dir.join(name));
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

pub async fn handle_list_servers(
    runtime: &ToolRuntime,
    _args: &serde_json::Value,
) -> Result<CallToolResult> {
    let candidates = discover_socket_paths(runtime);
    let mut servers: Vec<ServerInfo> = Vec::new();
    for path in candidates {
        let target = TmuxTarget {
            socket: Some(TmuxSocket::Path(path.to_string_lossy().to_string())),
        };
        if let Ok(info) = server_info_for(runtime, &target, Some(2)).await {
            if !servers
                .iter()
                .any(|existing| existing.socket_path == info.socket_path)
            {
                servers.push(info);
            }
        }
    }
    servers.sort_by(|a, b| a.socket_path.cmp(&b.socket_path));
    ok_value(json!({"servers": servers}))
}

pub async fn handle_get_session_info(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let session_id = resolve_session(
        runtime,
        &target,
        targs.session_id.as_deref(),
        targs.session_name.as_deref(),
    )
    .await?;
    let sessions = service::list_sessions(&runtime.client, &target).await?;
    let session = sessions
        .into_iter()
        .find(|s| s.id == session_id)
        .ok_or_else(|| TmuxMcpError::SessionNotFound(session_id.clone()))?;
    ok_value(json!({"session": session}))
}

pub async fn handle_get_window_info(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let window_id = resolve_window(runtime, &target, &targs).await?;
    let windows = if targs.window_id.is_some() && !targs.has_session_target() {
        service::list_windows(&runtime.client, &target, None).await?
    } else if targs.has_session_target() {
        let session_id = resolve_session(
            runtime,
            &target,
            targs.session_id.as_deref(),
            targs.session_name.as_deref(),
        )
        .await?;
        service::list_windows(&runtime.client, &target, Some(&session_id)).await?
    } else {
        service::list_windows(&runtime.client, &target, None).await?
    };
    let window = windows
        .into_iter()
        .find(|w| w.id == window_id)
        .ok_or_else(|| TmuxMcpError::WindowNotFound(window_id.clone()))?;
    ok_value(json!({"window": window}))
}

pub async fn handle_rename_session(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let new_name = arg_required_str(args, "newName")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let session_id = resolve_session(
        runtime,
        &target,
        targs.session_id.as_deref(),
        targs.session_name.as_deref(),
    )
    .await?;
    service::rename_session(&runtime.client, &target, &session_id, &new_name).await?;
    let sessions = service::list_sessions(&runtime.client, &target).await?;
    let session = sessions
        .into_iter()
        .find(|s| s.id == session_id)
        .ok_or_else(|| TmuxMcpError::SessionNotFound(session_id.clone()))?;
    ok_value(json!({"session": session}))
}

pub async fn handle_rename_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let new_name = arg_required_str(args, "newName")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::rename_window(&runtime.client, &target, &window_id, &new_name).await?;
    let windows = if targs.has_session_target() {
        let session_id = resolve_session(
            runtime,
            &target,
            targs.session_id.as_deref(),
            targs.session_name.as_deref(),
        )
        .await?;
        service::list_windows(&runtime.client, &target, Some(&session_id)).await?
    } else {
        service::list_windows(&runtime.client, &target, None).await?
    };
    let window = windows
        .into_iter()
        .find(|w| w.id == window_id)
        .ok_or_else(|| TmuxMcpError::WindowNotFound(window_id.clone()))?;
    ok_value(json!({"window": window}))
}

pub async fn handle_select_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::select_window(&runtime.client, &target, &window_id).await?;
    ok_value(json!({"window_id": window_id}))
}

pub async fn handle_select_pane(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    service::select_pane(&runtime.client, &target, &pane_id).await?;
    ok_value(json!({"pane_id": pane_id}))
}

pub async fn handle_resize_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let window_id = resolve_window(runtime, &target, &targs).await?;
    let width = arg_u64(args, "width")?;
    let height = arg_u64(args, "height")?;
    if width.is_none() && height.is_none() {
        return Err(invalid("width", "or height is required"));
    }
    if width == Some(0) || height == Some(0) {
        return Err(invalid("width", "must be positive"));
    }
    service::resize_window(
        &runtime.client,
        &target,
        &window_id,
        width.map(|v| v as u32),
        height.map(|v| v as u32),
    )
    .await?;
    ok_value(json!({"window_id": window_id}))
}

pub async fn handle_select_layout(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let layout = arg_required_str(args, "layout")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::select_layout(&runtime.client, &target, &window_id, &layout).await?;
    ok_value(json!({"window_id": window_id, "layout": layout}))
}

pub async fn handle_kill_server(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config);
    let socket_path = runtime
        .client
        .run(&target, &["display-message", "-p", "#{socket_path}"])
        .await
        .ok();
    guard_kill_server(&runtime.client, &target, &runtime.caller).await?;
    service::kill_server(&runtime.client, &target).await?;
    ok_value(json!({"killed": true, "socket_path": socket_path}))
}
