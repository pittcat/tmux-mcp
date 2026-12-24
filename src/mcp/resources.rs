use serde_json::{json, Value};

use crate::error::{Result, TmuxMcpError};
use crate::mcp::handlers::ToolRuntime;
use crate::tmux::command;
use crate::tmux::models::CommandExecution;
use crate::tmux::pane_state::read_pane_info;
use crate::tmux::service;
use crate::transport::http::TransportState;

fn is_valid_id(prefix: char, value: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn template(uri: &str, name: &str, description: &str, mime_type: &str) -> Value {
    json!({
        "uriTemplate": uri,
        "name": name,
        "description": description,
        "mimeType": mime_type,
    })
}

pub fn list_templates() -> Value {
    json!({
        "resourceTemplates": [
            template("tmux://sessions/{sessionId}", "Session detail with windows", "Session metadata and its windows", "application/json"),
            template("tmux://sessions/{sessionId}/windows", "Session windows", "Windows in a session", "application/json"),
            template("tmux://windows/{windowId}", "Window detail with panes", "Window metadata and its panes", "application/json"),
            template("tmux://panes/{paneId}", "Pane info", "Pane geometry, cursor, mode, and process metadata", "application/json"),
            template("tmux://panes/{paneId}/content", "Pane content", "Captured content of a pane", "text/plain"),
            template("tmux://command/{commandId}/result", "Command execution result", "Result of a command started by execute-command", "text/plain"),
        ]
    })
}

fn resource(uri: String, name: String, description: String, mime_type: &str) -> Value {
    json!({
        "uri": uri,
        "name": name,
        "description": description,
        "mimeType": mime_type,
    })
}

pub async fn list_resources(state: &TransportState) -> Result<Value> {
    let runtime = ToolRuntime::new(
        state.command_registry.clone(),
        state.config.clone(),
        state.caller.clone(),
    );
    let target = runtime.config.resolve_target_checked(None, None)?;
    let mut resources = vec![resource(
        "tmux://sessions".to_string(),
        "Tmux Sessions".to_string(),
        "List of all tmux sessions".to_string(),
        "application/json",
    )];

    match service::list_sessions(&runtime.client, &target).await {
        Ok(sessions) => {
            let windows = service::list_windows(&runtime.client, &target, None).await?;
            let panes = service::list_panes(&runtime.client, &target, None).await?;
            let session_names: std::collections::HashMap<&str, &str> = sessions
                .iter()
                .map(|s| (s.id.as_str(), s.name.as_str()))
                .collect();
            let window_sessions: std::collections::HashMap<&str, &str> = windows
                .iter()
                .map(|w| (w.id.as_str(), w.session_id.as_str()))
                .collect();
            for pane in &panes {
                let Some(session_name) = window_sessions
                    .get(pane.window_id.as_str())
                    .and_then(|sid| session_names.get(sid))
                else {
                    return Err(TmuxMcpError::TmuxError(
                        "pane references a window or session missing from the same enumeration"
                            .to_string(),
                    ));
                };
                resources.push(resource(
                    format!("tmux://panes/{}/content", pane.id),
                    format!("Pane: {} - {} {}", session_name, pane.id, pane.title),
                    format!(
                        "Content from pane {} - {} in session {}",
                        pane.id, pane.title, session_name
                    ),
                    "text/plain",
                ));
            }
        }
        Err(TmuxMcpError::TmuxNotAvailable) => {}
        Err(err) => return Err(err),
    }

    state.command_registry.cleanup_expired();
    for exec in state.command_registry.list_active() {
        let preview: String = exec.command.chars().take(30).collect();
        let label = if exec.command.chars().count() > 30 {
            format!("{preview}...")
        } else {
            preview
        };
        resources.push(resource(
            format!("tmux://command/{}/result", exec.id),
            format!("Command: {label}"),
            format!("Execution status: {:?}", exec.status),
            "text/plain",
        ));
    }

    Ok(json!({ "resources": resources }))
}

fn result_content(uri: &str, mime_type: &str, text: String) -> Value {
    json!({
        "contents": [{
            "uri": uri,
            "mimeType": mime_type,
            "text": text,
        }]
    })
}

fn command_result_text(exec: &CommandExecution) -> String {
    if exec.status == crate::tmux::models::CommandStatus::Pending {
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
            "Status: {:?}\nExit code: {}\nCommand: {}\n\n--- Output ---\n{}{}",
            exec.status,
            exec.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            exec.command,
            exec.result.clone().unwrap_or_default(),
            if exec.output_complete == Some(false) {
                "\n[output boundaries incomplete; do not assume output is complete]"
            } else {
                ""
            },
        )
    }
}

pub async fn read_resource(state: &TransportState, uri: &str) -> Result<Value> {
    let runtime = ToolRuntime::new(
        state.command_registry.clone(),
        state.config.clone(),
        state.caller.clone(),
    );
    let target = runtime.config.resolve_target_checked(None, None)?;

    if uri == "tmux://sessions" {
        let sessions = service::list_sessions(&runtime.client, &target).await?;
        return Ok(result_content(
            uri,
            "application/json",
            serde_json::to_string_pretty(&sessions)?,
        ));
    }

    if let Some(rest) = uri.strip_prefix("tmux://sessions/") {
        if let Some(session_id) = rest.strip_suffix("/windows") {
            if !is_valid_id('$', session_id) {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "Unknown resource URI: {uri}"
                )));
            }
            let windows = service::list_windows(&runtime.client, &target, Some(session_id)).await?;
            return Ok(result_content(
                uri,
                "application/json",
                serde_json::to_string_pretty(&windows)?,
            ));
        }
        if !is_valid_id('$', rest) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "Unknown resource URI: {uri}"
            )));
        }
        let sessions = service::list_sessions(&runtime.client, &target).await?;
        let session = sessions
            .into_iter()
            .find(|s| s.id == rest)
            .ok_or_else(|| TmuxMcpError::SessionNotFound(rest.to_string()))?;
        let windows = service::list_windows(&runtime.client, &target, Some(rest)).await?;
        let payload = json!({"session": session, "windows": windows});
        return Ok(result_content(
            uri,
            "application/json",
            serde_json::to_string_pretty(&payload)?,
        ));
    }

    if let Some(window_id) = uri.strip_prefix("tmux://windows/") {
        if !is_valid_id('@', window_id) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "Unknown resource URI: {uri}"
            )));
        }
        let windows = service::list_windows(&runtime.client, &target, None).await?;
        let window = windows
            .into_iter()
            .find(|w| w.id == window_id)
            .ok_or_else(|| TmuxMcpError::WindowNotFound(window_id.to_string()))?;
        let panes = service::list_panes(&runtime.client, &target, Some(window_id)).await?;
        let payload = json!({"window": window, "panes": panes});
        return Ok(result_content(
            uri,
            "application/json",
            serde_json::to_string_pretty(&payload)?,
        ));
    }

    if let Some(rest) = uri.strip_prefix("tmux://panes/") {
        if let Some(pane_id) = rest.strip_suffix("/content") {
            if !is_valid_id('%', pane_id) {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "Unknown resource URI: {uri}"
                )));
            }
            let content =
                service::capture_pane_content(&runtime.client, &target, pane_id, Some(200), false)
                    .await?;
            return Ok(result_content(uri, "text/plain", content));
        }
        if !is_valid_id('%', rest) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "Unknown resource URI: {uri}"
            )));
        }
        let info = read_pane_info(&runtime.client, &target, rest).await?;
        return Ok(result_content(
            uri,
            "application/json",
            serde_json::to_string_pretty(&info)?,
        ));
    }

    if let Some(pane_id) = uri.strip_prefix("tmux://pane/") {
        if !is_valid_id('%', pane_id) {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "Unknown resource URI: {uri}"
            )));
        }
        let content =
            service::capture_pane_content(&runtime.client, &target, pane_id, Some(200), false)
                .await?;
        return Ok(result_content(uri, "text/plain", content));
    }

    if let Some(rest) = uri.strip_prefix("tmux://command/") {
        let Some(command_id) = rest.strip_suffix("/result") else {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "Unknown resource URI: {uri}"
            )));
        };
        let execution = command::check_command_status(
            state.command_registry.clone(),
            &runtime.client,
            command_id.to_string(),
        )
        .await?;
        let Some(exec) = execution else {
            return Err(TmuxMcpError::CommandNotFound(command_id.to_string()));
        };
        return Ok(result_content(
            uri,
            "text/plain",
            command_result_text(&exec),
        ));
    }

    Err(TmuxMcpError::InvalidParameter(format!(
        "Unknown resource URI: {uri}"
    )))
}
