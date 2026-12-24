use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

use crate::error::{Result, TmuxMcpError};
use crate::mcp::handlers::{
    arg_required_str, arg_u64, invalid, ok_value, resolve_pane, resolve_session, resolve_window,
    TargetArgs, ToolRuntime,
};
use crate::mcp::tool_result::CallToolResult;
use crate::tmux::client::{strip_one_eol, TmuxSocket, TmuxTarget};
use crate::tmux::models::ServerInfo;
use crate::tmux::safety::guard_kill_server;
use crate::tmux::service;

pub(crate) async fn server_info_for(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    budget: Option<Duration>,
) -> Result<ServerInfo> {
    let inner = async {
        let identity = service::read_server_identity(&runtime.client, target).await?;
        let session_count = service::list_sessions(&runtime.client, target).await?.len();
        Ok(ServerInfo {
            socket_path: identity.0,
            server_pid: identity.1,
            start_time: identity.2,
            version: identity.3,
            session_count,
        })
    };
    match budget {
        Some(limit) => tokio::time::timeout(limit, inner)
            .await
            .map_err(|_| TmuxMcpError::TmuxTimeout(limit.as_secs().max(1)))?,
        None => inner.await,
    }
}

pub async fn handle_get_server_info(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let info = server_info_for(runtime, &target, None).await?;
    ok_value(info)
}

fn candidate_socket_paths(runtime: &ToolRuntime) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let dir = crate::tmux::client::default_socket_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_owned_socket(&path) {
                candidates.push(path);
            }
        }
    }
    if let Some(path) = &runtime.config.socket_path {
        candidates.push(PathBuf::from(path));
    }
    if let Some(name) = &runtime.config.socket_name {
        if crate::tmux::client::validate_socket_name(name).is_ok() {
            candidates.push(dir.join(name));
        }
    }
    if let Some(path) = crate::tmux::client::inherited_tmux_socket() {
        candidates.push(PathBuf::from(path));
    }
    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|path| {
            seen.insert(crate::tmux::client::canonical_or_raw(
                &path.to_string_lossy(),
            ))
        })
        .collect()
}

fn is_owned_socket(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        std::fs::symlink_metadata(path)
            .map(|meta| {
                meta.file_type().is_socket() && meta.uid() == crate::tmux::client::current_uid()
            })
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

pub async fn handle_list_servers(
    runtime: &ToolRuntime,
    _args: &serde_json::Value,
) -> Result<CallToolResult> {
    let candidates = candidate_socket_paths(runtime);
    let total_candidates = candidates.len();
    let mut pending = candidates.into_iter();
    let mut results: Vec<(String, Result<ServerInfo>)> = Vec::new();
    let mut in_flight = tokio::task::JoinSet::new();
    let total_deadline = tokio::time::Instant::now() + Duration::from_secs(8);

    let launch_next = |in_flight: &mut tokio::task::JoinSet<(String, Result<ServerInfo>)>,
                       path: PathBuf| {
        let runtime = runtime.clone();
        let path_display = path.to_string_lossy().to_string();
        in_flight.spawn(async move {
            if !is_owned_socket(&path) {
                return (path_display, Err(TmuxMcpError::TmuxNotAvailable));
            }
            let target = TmuxTarget {
                socket: Some(TmuxSocket::Path(path_display.clone())),
            };
            let outcome =
                server_info_for(&runtime, &target, Some(Duration::from_millis(1800))).await;
            (path_display, outcome)
        });
    };

    for _ in 0..8 {
        if let Some(path) = pending.next() {
            launch_next(&mut in_flight, path);
        }
    }

    let mut incomplete = false;
    while !in_flight.is_empty() {
        let joined = tokio::time::timeout_at(total_deadline, in_flight.join_next()).await;
        match joined {
            Ok(Some(Ok(item))) => {
                results.push(item);
                if let Some(path) = pending.next() {
                    launch_next(&mut in_flight, path);
                }
            }
            Ok(Some(Err(err))) => {
                results.push((
                    "unknown-candidate".to_string(),
                    Err(TmuxMcpError::InternalError(err.to_string())),
                ));
            }
            Ok(None) => break,
            Err(_) => {
                in_flight.abort_all();
                incomplete = true;
                break;
            }
        }
    }

    let mut servers: Vec<serde_json::Value> = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    let mut seen_instances = std::collections::HashSet::new();
    let mut failures: Vec<serde_json::Value> = Vec::new();
    let mut failed = 0usize;

    for (candidate_path, outcome) in results {
        match outcome {
            Ok(info) => {
                let canonical = crate::tmux::client::canonical_or_raw(&info.socket_path);
                let instance_key = (info.server_pid, info.start_time);
                if !seen_paths.insert(canonical.clone()) || !seen_instances.insert(instance_key) {
                    continue;
                }
                let mut value = serde_json::to_value(&info)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("socketPath".to_string(), json!(canonical));
                    obj.insert("target".to_string(), json!({"socketPath": canonical}));
                }
                servers.push(value);
            }
            Err(err) => {
                failed += 1;
                if failures.len() < 64 {
                    failures.push(json!({
                        "socket_path": crate::tmux::client::canonical_or_raw(&candidate_path),
                        "error": err.to_string(),
                    }));
                }
            }
        }
    }

    servers.sort_by(|a, b| a["socket_path"].as_str().cmp(&b["socket_path"].as_str()));
    let all_failed = !incomplete && total_candidates > 0 && servers.is_empty();
    ok_value(json!({
        "servers": servers,
        "candidates": total_candidates,
        "failed": failed,
        "failures": failures,
        "incomplete": incomplete,
        "all_failed": all_failed,
    }))
}

pub async fn handle_get_session_info(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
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
    let target = targs.target(&runtime.config)?;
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
    let target = targs.target(&runtime.config)?;
    let session_id = resolve_session(
        runtime,
        &target,
        targs.session_id.as_deref(),
        targs.session_name.as_deref(),
    )
    .await?;
    service::rename_session(&runtime.client, &target, &session_id, &new_name).await?;
    let sessions = service::list_sessions(&runtime.client, &target)
        .await
        .map_err(|err| {
            TmuxMcpError::WriteOutcomeUnknown(format!(
                "rename-session succeeded but read-back failed: {err}"
            ))
        })?;
    let session = sessions
        .into_iter()
        .find(|s| s.id == session_id)
        .ok_or_else(|| {
            TmuxMcpError::WriteOutcomeUnknown(
                "rename-session confirmation missing session".to_string(),
            )
        })?;
    ok_value(json!({"session": session}))
}

pub async fn handle_rename_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let new_name = arg_required_str(args, "newName")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::rename_window(&runtime.client, &target, &window_id, &new_name).await?;
    let read_back = async {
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
        windows
            .into_iter()
            .find(|w| w.id == window_id)
            .ok_or_else(|| TmuxMcpError::WindowNotFound(window_id.clone()))
    };
    let window = read_back.await.map_err(|err| {
        TmuxMcpError::WriteOutcomeUnknown(format!(
            "rename-window succeeded but read-back failed: {err}"
        ))
    })?;
    ok_value(json!({"window": window}))
}

pub async fn handle_select_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::select_window(&runtime.client, &target, &window_id).await?;
    ok_value(json!({"window_id": window_id}))
}

pub async fn handle_select_pane(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    service::select_pane(&runtime.client, &target, &pane_id).await?;
    ok_value(json!({"pane_id": pane_id}))
}

pub async fn handle_resize_window(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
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
    let target = targs.target(&runtime.config)?;
    let window_id = resolve_window(runtime, &target, &targs).await?;
    service::select_layout(&runtime.client, &target, &window_id, &layout).await?;
    ok_value(json!({"window_id": window_id, "layout": layout}))
}

pub async fn handle_kill_server(
    runtime: &ToolRuntime,
    args: &serde_json::Value,
) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let socket_path = runtime
        .client
        .run(&target, &["display-message", "-p", "#{socket_path}"])
        .await
        .ok()
        .map(strip_one_eol);
    guard_kill_server(&runtime.client, &target, &runtime.caller).await?;
    service::kill_server(&runtime.client, &target).await?;
    ok_value(json!({"killed": true, "socket_path": socket_path}))
}
