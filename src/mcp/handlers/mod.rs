use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::config::Config;
use crate::error::{Result, TmuxMcpError};
use crate::mcp::tool_result::CallToolResult;
use crate::state::command_registry::CommandRegistry;
use crate::tmux::client::{TmuxClient, TmuxTarget};
use crate::tmux::command;
use crate::tmux::history::{prepare_spawn_environment, prepare_start_directory};
use crate::tmux::safety::{guard_kill_pane, guard_kill_session, guard_kill_window, CallerIdentity};
use crate::tmux::service;

pub mod batch;
pub mod config_buf;
pub mod pane;
pub mod session_window;

#[derive(Clone)]
pub struct ToolRuntime {
    pub registry: Arc<CommandRegistry>,
    pub config: Arc<Config>,
    pub client: TmuxClient,
    pub caller: CallerIdentity,
}

impl ToolRuntime {
    pub fn new(
        registry: Arc<CommandRegistry>,
        config: Arc<Config>,
        caller: CallerIdentity,
    ) -> Self {
        let client = TmuxClient::new(config.tmux_bin.clone());
        Self {
            registry,
            config,
            client,
            caller,
        }
    }
}

pub fn invalid(key: &str, expectation: &str) -> TmuxMcpError {
    TmuxMcpError::InvalidParameter(format!("{key}: {expectation}"))
}

pub fn arg_opt_str(args: &Value, key: &str) -> Result<Option<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid(key, "must be a string")),
    }
}

pub fn arg_required_str(args: &Value, key: &str) -> Result<String> {
    let value = arg_opt_str(args, key)?;
    match value {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(invalid(key, "required non-empty string")),
    }
}

pub fn arg_opt_nonempty(args: &Value, key: &str) -> Result<Option<String>> {
    match arg_opt_str(args, key)? {
        Some(value) if value.is_empty() => Err(invalid(key, "must be non-empty")),
        other => Ok(other),
    }
}

pub fn arg_bool(args: &Value, key: &str, default: bool) -> Result<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid(key, "must be a boolean")),
    }
}

pub fn arg_u64(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid(key, "must be a non-negative integer")),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| invalid(key, "must be a non-negative integer")),
        Some(_) => Err(invalid(key, "must be a non-negative integer")),
    }
}

pub fn arg_i64(args: &Value, key: &str) -> Result<Option<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| invalid(key, "must be an integer")),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| invalid(key, "must be an integer")),
        Some(_) => Err(invalid(key, "must be an integer")),
    }
}

pub fn arg_f64(args: &Value, key: &str) -> Result<Option<f64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .map(Some)
            .ok_or_else(|| invalid(key, "must be a number")),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| invalid(key, "must be a number")),
        Some(_) => Err(invalid(key, "must be a number")),
    }
}

pub fn arg_environment(args: &Value) -> Result<Option<BTreeMap<String, String>>> {
    let Some(value) = args.get("environment").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let object = match value {
        Value::Object(map) => map.clone(),
        Value::String(raw) => serde_json::from_str::<serde_json::Value>(raw)
            .map_err(|_| invalid("environment", "must be an object or JSON object string"))?
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("environment", "must be a JSON object string"))?,
        _ => {
            return Err(invalid(
                "environment",
                "must be an object or JSON object string",
            ))
        }
    };
    let mut result = BTreeMap::new();
    for (key, value) in object {
        let Value::String(text) = value else {
            return Err(invalid("environment", "values must be strings"));
        };
        result.insert(key, text);
    }
    Ok(Some(result))
}

pub fn arg_start_directory(args: &Value) -> Result<Option<String>> {
    let raw = arg_opt_str(args, "startDirectory")?;
    prepare_start_directory(raw.as_deref())
}

#[derive(Clone, Debug, Default)]
pub struct TargetArgs {
    pub pane_id: Option<String>,
    pub window_id: Option<String>,
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    pub socket_name: Option<String>,
    pub socket_path: Option<String>,
}

impl TargetArgs {
    pub fn from_value(args: &Value) -> Result<Self> {
        let targs = Self {
            pane_id: arg_opt_nonempty(args, "paneId")?,
            window_id: arg_opt_nonempty(args, "windowId")?,
            session_id: arg_opt_nonempty(args, "sessionId")?,
            session_name: arg_opt_nonempty(args, "sessionName")?,
            socket_name: arg_opt_nonempty(args, "socketName")?,
            socket_path: arg_opt_nonempty(args, "socketPath")?,
        };
        if targs.socket_name.is_some() && targs.socket_path.is_some() {
            return Err(invalid(
                "socketPath",
                "is mutually exclusive with socketName",
            ));
        }
        if let Some(id) = &targs.session_id {
            if !crate::tmux::parser::is_session_id(id) {
                return Err(invalid("sessionId", "must be a $N session ID (not a name)"));
            }
        }
        if let Some(id) = &targs.window_id {
            if !crate::tmux::parser::is_window_id(id) {
                return Err(invalid("windowId", "must be a @N window ID"));
            }
        }
        if let Some(id) = &targs.pane_id {
            if !crate::tmux::parser::is_pane_id(id) {
                return Err(invalid("paneId", "must be a %N pane ID"));
            }
        }
        Ok(targs)
    }

    pub fn target(&self, config: &Config) -> Result<TmuxTarget> {
        config.resolve_target_checked(self.socket_name.as_deref(), self.socket_path.as_deref())
    }

    pub fn has_any_pane_target(&self) -> bool {
        self.pane_id.is_some()
            || self.window_id.is_some()
            || self.session_id.is_some()
            || self.session_name.is_some()
    }

    pub fn has_session_target(&self) -> bool {
        self.session_id.is_some() || self.session_name.is_some()
    }
}

pub async fn resolve_session(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    session_id: Option<&str>,
    session_name: Option<&str>,
) -> Result<String> {
    if let Some(id) = session_id {
        if !crate::tmux::parser::is_session_id(id) {
            return Err(invalid("sessionId", "must be a $N session ID"));
        }
    }
    let sessions = service::list_sessions(&runtime.client, target).await?;
    if let Some(id) = session_id {
        let found = sessions
            .iter()
            .find(|session| session.id == id)
            .ok_or_else(|| TmuxMcpError::SessionNotFound(id.to_string()))?;
        if let Some(name) = session_name {
            if found.name != name {
                return Err(TmuxMcpError::TargetConflict(format!(
                    "sessionId {id} has a different name than requested sessionName"
                )));
            }
        }
        return Ok(found.id.clone());
    }
    if let Some(name) = session_name {
        let matches: Vec<&crate::tmux::models::TmuxSession> = sessions
            .iter()
            .filter(|session| session.name == name)
            .collect();
        return match matches.as_slice() {
            [session] => Ok(session.id.clone()),
            [] => Err(TmuxMcpError::SessionNotFound(name.to_string())),
            _ => Err(TmuxMcpError::TargetConflict(format!(
                "session name is ambiguous ({count} sessions); use sessionId",
                count = matches.len()
            ))),
        };
    }
    Err(TmuxMcpError::InvalidParameter(
        "session target required: provide sessionId or sessionName".to_string(),
    ))
}

pub async fn resolve_window(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    targs: &TargetArgs,
) -> Result<String> {
    if let Some(id) = targs.window_id.as_deref() {
        if !crate::tmux::parser::is_window_id(id) {
            return Err(invalid("windowId", "must be a @N window ID"));
        }
        let all_windows = service::list_windows(&runtime.client, target, None).await?;
        if !all_windows.iter().any(|window| window.id == id) {
            return Err(TmuxMcpError::WindowNotFound(id.to_string()));
        }
        if targs.has_session_target() {
            let session_id = resolve_session(
                runtime,
                target,
                targs.session_id.as_deref(),
                targs.session_name.as_deref(),
            )
            .await?;
            let session_windows =
                service::list_windows(&runtime.client, target, Some(&session_id)).await?;
            if !session_windows.iter().any(|window| window.id == id) {
                return Err(TmuxMcpError::TargetConflict(format!(
                    "windowId {id} does not belong to session {session_id}"
                )));
            }
        }
        return Ok(id.to_string());
    }
    if !targs.has_session_target() {
        return Err(TmuxMcpError::InvalidParameter(
            "window target required: provide windowId, sessionId, or sessionName".to_string(),
        ));
    }
    let session_id = resolve_session(
        runtime,
        target,
        targs.session_id.as_deref(),
        targs.session_name.as_deref(),
    )
    .await?;
    let windows = service::list_windows(&runtime.client, target, Some(&session_id)).await?;
    if windows.is_empty() {
        return Err(TmuxMcpError::WindowNotFound(format!(
            "no windows in session {session_id}"
        )));
    }
    let active: Vec<&crate::tmux::models::TmuxWindow> =
        windows.iter().filter(|window| window.active).collect();
    if active.len() != 1 {
        return Err(TmuxMcpError::TargetConflict(format!(
            "session {session_id} has {} active windows; provide windowId explicitly",
            active.len()
        )));
    }
    Ok(active[0].id.clone())
}

pub async fn resolve_pane(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    targs: &TargetArgs,
) -> Result<String> {
    if let Some(id) = targs.pane_id.as_deref() {
        if !crate::tmux::parser::is_pane_id(id) {
            return Err(invalid("paneId", "must be a %N pane ID"));
        }
        let info = crate::tmux::pane_state::read_pane_info(&runtime.client, target, id).await?;
        if let Some(window_id) = targs.window_id.as_deref() {
            if info.window_id != window_id {
                return Err(TmuxMcpError::TargetConflict(format!(
                    "paneId {id} belongs to window {}, not {window_id}",
                    info.window_id
                )));
            }
        }
        if targs.has_session_target() {
            let session_id = resolve_session(
                runtime,
                target,
                targs.session_id.as_deref(),
                targs.session_name.as_deref(),
            )
            .await?;
            let windows = service::list_windows(&runtime.client, target, Some(&session_id)).await?;
            if !windows.iter().any(|w| w.id == info.window_id) {
                return Err(TmuxMcpError::TargetConflict(format!(
                    "paneId {id} is not in a window of session {session_id}"
                )));
            }
        }
        return Ok(id.to_string());
    }
    let window_id = if let Some(id) = targs.window_id.as_deref() {
        id.to_string()
    } else if targs.has_session_target() {
        resolve_window(runtime, target, targs).await?
    } else {
        return Err(TmuxMcpError::InvalidParameter(
            "pane target required: provide paneId, windowId, sessionId, or sessionName".to_string(),
        ));
    };
    let panes = service::list_panes(&runtime.client, target, Some(&window_id)).await?;
    if panes.is_empty() {
        return Err(TmuxMcpError::PaneNotFound(format!(
            "no panes in window {window_id}"
        )));
    }
    let active: Vec<&crate::tmux::models::TmuxPane> =
        panes.iter().filter(|pane| pane.active).collect();
    if active.len() != 1 {
        return Err(TmuxMcpError::TargetConflict(format!(
            "window {window_id} has {} active panes; provide paneId explicitly",
            active.len()
        )));
    }
    Ok(active[0].id.clone())
}

fn pretty_json<T: serde::Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)?)
}

fn value_of<T: serde::Serialize>(value: &T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub async fn dispatch(runtime: &ToolRuntime, name: &str, args: &Value) -> Result<CallToolResult> {
    match name {
        "list-sessions" => handle_list_sessions(runtime, args).await,
        "find-session" => handle_find_session(runtime, args).await,
        "list-windows" => handle_list_windows(runtime, args).await,
        "list-panes" => handle_list_panes(runtime, args).await,
        "capture-pane" => handle_capture_pane(runtime, args).await,
        "create-session" => handle_create_session(runtime, args).await,
        "create-window" => handle_create_window(runtime, args).await,
        "kill-session" => handle_kill_session(runtime, args).await,
        "kill-window" => handle_kill_window(runtime, args).await,
        "kill-pane" => handle_kill_pane(runtime, args).await,
        "split-pane" => handle_split_pane(runtime, args).await,
        "execute-command" => handle_execute_command(runtime, args).await,
        "get-command-result" => handle_get_command_result(runtime, args).await,
        "run-command" => pane::handle_run_command(runtime, args).await,
        "snapshot-pane" => pane::handle_snapshot_pane(runtime, args).await,
        "capture-since" => pane::handle_capture_since(runtime, args).await,
        "wait-for-text" => pane::handle_wait_for_text(runtime, args).await,
        "wait-for-channel" => pane::handle_wait_for_channel(runtime, args).await,
        "send-keys" => pane::handle_send_keys(runtime, args).await,
        "display-message" => pane::handle_display_message(runtime, args).await,
        "search-panes" => pane::handle_search_panes(runtime, args).await,
        "get-pane-info" => pane::handle_get_pane_info(runtime, args).await,
        "resize-pane" => pane::handle_resize_pane(runtime, args).await,
        "clear-pane" => pane::handle_clear_pane(runtime, args).await,
        "respawn-pane" => pane::handle_respawn_pane(runtime, args).await,
        "paste-buffer" => config_buf::handle_paste_buffer(runtime, args).await,
        "list-servers" => session_window::handle_list_servers(runtime, args).await,
        "get-server-info" => session_window::handle_get_server_info(runtime, args).await,
        "get-session-info" => session_window::handle_get_session_info(runtime, args).await,
        "get-window-info" => session_window::handle_get_window_info(runtime, args).await,
        "rename-session" => session_window::handle_rename_session(runtime, args).await,
        "rename-window" => session_window::handle_rename_window(runtime, args).await,
        "select-window" => session_window::handle_select_window(runtime, args).await,
        "select-pane" => session_window::handle_select_pane(runtime, args).await,
        "resize-window" => session_window::handle_resize_window(runtime, args).await,
        "select-layout" => session_window::handle_select_layout(runtime, args).await,
        "kill-server" => session_window::handle_kill_server(runtime, args).await,
        "show-option" => config_buf::handle_show_option(runtime, args).await,
        "set-option" => config_buf::handle_set_option(runtime, args).await,
        "show-environment" => config_buf::handle_show_environment(runtime, args).await,
        "set-environment" => config_buf::handle_set_environment(runtime, args).await,
        "load-buffer" => config_buf::handle_load_buffer(runtime, args).await,
        "show-buffer" => config_buf::handle_show_buffer(runtime, args).await,
        "delete-buffer" => config_buf::handle_delete_buffer(runtime, args).await,
        "show-hooks" => config_buf::handle_show_hooks(runtime, args).await,
        "show-hook" => config_buf::handle_show_hook(runtime, args).await,
        "call-read-tools-batch" => batch::handle_batch(runtime, args).await,
        _ => Err(TmuxMcpError::InvalidParameter(format!(
            "Unknown tool: {name}"
        ))),
    }
}

async fn handle_list_sessions(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let sessions = service::list_sessions(&runtime.client, &target).await?;
    Ok(CallToolResult::ok_text(
        pretty_json(&sessions)?,
        Some(json!({"sessions": sessions})),
    ))
}

async fn handle_find_session(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let session = service::find_session_by_name(&runtime.client, &target, &name).await?;
    let found = session.is_some();
    let text = match &session {
        Some(session) => pretty_json(session)?,
        None => format!("Session not found: {name}"),
    };
    Ok(CallToolResult::ok_text(
        text,
        Some(json!({"session": session, "found": found})),
    ))
}

async fn handle_list_windows(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    if targs.window_id.is_some() || targs.pane_id.is_some() {
        return Err(invalid(
            "windowId",
            "list-windows only accepts sessionId/sessionName scope (or neither for global list)",
        ));
    }
    let target = targs.target(&runtime.config)?;
    let session_id = match (targs.session_id.as_deref(), targs.session_name.as_deref()) {
        (Some(id), None) => Some(id.to_string()),
        (None, None) => None,
        (sid, name) => Some(resolve_session(runtime, &target, sid, name).await?),
    };
    let windows = service::list_windows(&runtime.client, &target, session_id.as_deref()).await?;
    Ok(CallToolResult::ok_text(
        pretty_json(&windows)?,
        Some(json!({"windows": windows})),
    ))
}

async fn handle_list_panes(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    if targs.session_id.is_some() || targs.session_name.is_some() || targs.pane_id.is_some() {
        return Err(invalid(
            "windowId",
            "list-panes only accepts windowId scope (or no windowId for global enumeration); session scope is unsupported",
        ));
    }
    let target = targs.target(&runtime.config)?;
    let panes = service::list_panes(&runtime.client, &target, targs.window_id.as_deref()).await?;
    Ok(CallToolResult::ok_text(
        pretty_json(&panes)?,
        Some(json!({"panes": panes})),
    ))
}

async fn handle_capture_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let pane_id = arg_required_str(args, "paneId")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let lines = match args.get("lines") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(
            n.as_u64()
                .ok_or_else(|| invalid("lines", "must be a positive integer"))?
                as usize,
        ),
        Some(Value::String(s)) => Some(
            s.trim()
                .parse::<usize>()
                .map_err(|_| invalid("lines", "must be a positive integer"))?,
        ),
        Some(_) => return Err(invalid("lines", "must be a positive integer")),
    }
    .filter(|v| *v > 0);
    let colors = arg_bool(args, "colors", false)?;
    let content =
        service::capture_pane_content(&runtime.client, &target, &pane_id, lines, colors).await?;
    Ok(CallToolResult::ok_text(
        content.clone(),
        Some(json!({"pane_id": pane_id, "content": content})),
    ))
}

async fn handle_create_session(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let start_directory = arg_start_directory(args)?;
    let environment = arg_environment(args)?;
    let suppress = arg_bool(args, "suppressPersistentHistory", false)?;
    let environment = prepare_spawn_environment(environment, suppress)?;
    let session = service::create_session(
        &runtime.client,
        &target,
        &name,
        start_directory.as_deref(),
        environment.as_ref(),
    )
    .await?;
    Ok(CallToolResult::ok_text(
        format!(
            "Session created: {}",
            serde_json::to_string_pretty(&session)?
        ),
        Some(json!({"session": session})),
    ))
}

async fn handle_create_window(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let session_id = resolve_session(
        runtime,
        &target,
        targs.session_id.as_deref(),
        targs.session_name.as_deref(),
    )
    .await?;
    let start_directory = arg_start_directory(args)?;
    let environment = arg_environment(args)?;
    let suppress = arg_bool(args, "suppressPersistentHistory", false)?;
    let environment = prepare_spawn_environment(environment, suppress)?;
    let window = service::create_window(
        &runtime.client,
        &target,
        &session_id,
        &name,
        start_directory.as_deref(),
        environment.as_ref(),
    )
    .await?;
    Ok(CallToolResult::ok_text(
        format!("Window created: {}", serde_json::to_string_pretty(&window)?),
        Some(json!({"window": window})),
    ))
}

async fn handle_kill_session(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let session_id = arg_required_str(args, "sessionId")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    guard_kill_session(&runtime.client, &target, &runtime.caller, &session_id).await?;
    service::kill_session(&runtime.client, &target, &session_id).await?;
    Ok(CallToolResult::ok_text(
        format!("Session {session_id} has been killed"),
        Some(json!({"session_id": session_id})),
    ))
}

async fn handle_kill_window(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let window_id = arg_required_str(args, "windowId")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    guard_kill_window(&runtime.client, &target, &runtime.caller, &window_id).await?;
    service::kill_window(&runtime.client, &target, &window_id).await?;
    Ok(CallToolResult::ok_text(
        format!("Window {window_id} has been killed"),
        Some(json!({"window_id": window_id})),
    ))
}

async fn handle_kill_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let pane_id = arg_required_str(args, "paneId")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    guard_kill_pane(&runtime.client, &target, &runtime.caller, &pane_id).await?;
    service::kill_pane(&runtime.client, &target, &pane_id).await?;
    Ok(CallToolResult::ok_text(
        format!("Pane {pane_id} has been killed"),
        Some(json!({"pane_id": pane_id})),
    ))
}

async fn handle_split_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let _ = arg_required_str(args, "paneId")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let direction = arg_opt_str(args, "direction")?.unwrap_or_else(|| "vertical".to_string());
    if direction != "horizontal" && direction != "vertical" {
        return Err(invalid("direction", "must be 'horizontal' or 'vertical'"));
    }
    let size = arg_u64(args, "size")?.map(|v| v as u8);
    let start_directory = arg_start_directory(args)?;
    let environment = arg_environment(args)?;
    let suppress = arg_bool(args, "suppressPersistentHistory", false)?;
    let environment = prepare_spawn_environment(environment, suppress)?;
    let pane = service::split_pane(
        &runtime.client,
        &target,
        &pane_id,
        &direction,
        size,
        start_directory.as_deref(),
        environment.as_ref(),
    )
    .await?;
    Ok(CallToolResult::ok_text(
        format!(
            "Pane split successfully. New pane: {}",
            serde_json::to_string_pretty(&pane)?
        ),
        Some(json!({"pane": pane})),
    ))
}

async fn handle_execute_command(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let pane_id = arg_required_str(args, "paneId")?;
    let command = arg_required_str(args, "command")?;
    let raw_mode = arg_bool(args, "rawMode", false)?;
    let no_enter = arg_bool(args, "noEnter", false)?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let command_id = command::execute_command(
        runtime.registry.clone(),
        &runtime.client,
        target.clone(),
        pane_id.clone(),
        command,
        raw_mode,
        no_enter,
        runtime.config.shell_type,
        runtime.config.suppress_history,
    )
    .await?;
    let structured = json!({
        "command_id": command_id,
        "pane_id": pane_id,
        "raw_mode": raw_mode || no_enter,
        "no_enter": no_enter,
    });
    if raw_mode || no_enter {
        let mode_text = if no_enter {
            "Keys sent without Enter"
        } else {
            "Interactive command started (rawMode)"
        };
        Ok(CallToolResult::ok_text(
            format!(
                "{}\n\nStatus tracking is disabled.\nUse 'capture-pane' with paneId '{}' to verify the command outcome.\n\nCommand ID: {}",
                mode_text, pane_id, command_id
            ),
            Some(structured),
        ))
    } else {
        let resource_uri = format!("tmux://command/{}/result", command_id);
        Ok(CallToolResult::ok_text(
            format!(
                "Command execution started.\n\nTo get results, subscribe to and read resource: {}\n\nStatus will change from 'pending' to 'completed' or 'error' when finished.",
                resource_uri
            ),
            Some(structured),
        ))
    }
}

async fn handle_get_command_result(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let command_id = arg_required_str(args, "commandId")?;
    let execution = command::check_command_status(
        runtime.registry.clone(),
        &runtime.client,
        command_id.clone(),
    )
    .await?;
    let Some(exec) = execution else {
        return Err(TmuxMcpError::CommandNotFound(command_id));
    };
    let text = if exec.status == crate::tmux::models::CommandStatus::Pending {
        if let Some(result) = &exec.result {
            format!(
                "Status: pending\nCommand: {}\n\n--- Message ---\n{}",
                exec.command, result
            )
        } else {
            format!(
                "Command still executing...\nStarted: {}\nCommand: {}",
                exec.start_time.to_rfc3339(),
                exec.command
            )
        }
    } else {
        format!(
            "Status: {:?}\nExit code: {}\nCommand: {}\n\n--- Output ---\n{}",
            exec.status,
            exec.exit_code.unwrap_or(-1),
            exec.command,
            exec.result.clone().unwrap_or_default()
        )
    };
    let structured = json!({
        "id": exec.id,
        "pane_id": exec.pane_id,
        "command": exec.command,
        "status": exec.status,
        "exit_code": exec.exit_code,
        "result": exec.result,
        "raw_mode": exec.raw_mode,
        "output_complete": exec.output_complete,
        "start_time": exec.start_time,
    });
    Ok(CallToolResult::ok_text(text, Some(structured)))
}

pub(super) fn ok_value<T: serde::Serialize>(value: T) -> Result<CallToolResult> {
    Ok(CallToolResult::ok_json(value_of(&value)?))
}
