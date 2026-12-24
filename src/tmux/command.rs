use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use uuid::Uuid;

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::state::command_registry::CommandRegistry;
use crate::tmux::client::{build_argv, shell_join_args, TmuxClient, TmuxRunError, TmuxTarget};
use crate::tmux::models::{CommandExecution, CommandStatus, RunCommandResult, ShellType};
use crate::tmux::pane_state::capture_visible;
use crate::tmux::{parser, service};

#[derive(Debug, Clone)]
pub struct RunPayload {
    pub payload: String,
    pub channel: String,
    pub option: String,
    #[allow(dead_code)]
    pub id: String,
}

fn shell_cmd(client_bin: &str, target: &TmuxTarget, args: &[&str]) -> String {
    let mut full = vec![client_bin.to_string()];
    full.extend(build_argv(target, args));
    shell_join_args(&full)
}

pub fn build_run_payload(
    client_bin: &str,
    target: &TmuxTarget,
    pane_id: &str,
    command: &str,
    shell: ShellType,
    suppress_history: bool,
    id: &str,
) -> Result<RunPayload> {
    if command.trim().is_empty() {
        return Err(TmuxMcpError::InvalidParameter(
            "command: must not be empty".to_string(),
        ));
    }
    if command.contains('\n') || command.contains('\r') {
        return Err(TmuxMcpError::InvalidParameter(
            "command: must be a single line; use execute-command for multiline input".to_string(),
        ));
    }
    let channel = format!("tmux_mcp_r_{id}");
    let option = format!("@tmux_mcp_status_{id}");
    let status_cmd = shell_cmd(
        client_bin,
        target,
        &["set-option", "-p", "-t", pane_id, option.as_str()],
    );
    let signal_cmd = shell_cmd(client_bin, target, &["wait-for", "-S", channel.as_str()]);
    let history_prefix = if suppress_history { " " } else { "" };
    let payload = match shell {
        ShellType::Fish => format!(
            "{history_prefix}begin; {command}; end; set __tmux_mcp_s $status; {status_cmd} $__tmux_mcp_s; {signal_cmd}"
        ),
        ShellType::Bash | ShellType::Zsh => format!(
            "{history_prefix}( {command} ); __tmux_mcp_s=$?; {status_cmd} \"$__tmux_mcp_s\"; {signal_cmd}"
        ),
    };
    Ok(RunPayload {
        payload,
        channel,
        option,
        id: id.to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn run_command_sync(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    command: &str,
    timeout_seconds: f64,
    max_lines: usize,
    suppress_history: bool,
    shell: ShellType,
    wait_ceiling: f64,
) -> Result<RunCommandResult> {
    if !timeout_seconds.is_finite() || timeout_seconds <= 0.0 {
        return Err(TmuxMcpError::InvalidParameter(
            "timeoutSeconds: must be positive".to_string(),
        ));
    }
    if max_lines == 0 {
        return Err(TmuxMcpError::InvalidParameter(
            "maxLines: must be at least 1".to_string(),
        ));
    }
    let effective_timeout = timeout_seconds.min(wait_ceiling);
    let id = &Uuid::new_v4().simple().to_string()[..10];
    let payload = build_run_payload(
        &client.bin,
        target,
        pane_id,
        command,
        shell,
        suppress_history,
        id,
    )?;
    let started = Instant::now();
    service::send_keys_literal(client, target, pane_id, &payload.payload, true).await?;

    let wait_result = client
        .run_bounded(
            target,
            &["wait-for", payload.channel.as_str()],
            Duration::from_secs_f64(effective_timeout),
        )
        .await;

    let mut timed_out = false;
    let mut exit_status: Option<i32> = None;
    match wait_result {
        Ok(_) => {
            let value = client
                .run(
                    target,
                    &[
                        "show-option",
                        "-p",
                        "-v",
                        "-t",
                        pane_id,
                        payload.option.as_str(),
                    ],
                )
                .await?;
            let parsed = value.trim().parse::<i32>().map_err(|_| {
                TmuxMcpError::InvalidParameter("run-command could not read exit status".to_string())
            })?;
            exit_status = Some(parsed);
            let _ = client
                .run(
                    target,
                    &[
                        "set-option",
                        "-p",
                        "-u",
                        "-t",
                        pane_id,
                        payload.option.as_str(),
                    ],
                )
                .await;
        }
        Err(TmuxRunError::Timeout) => {
            timed_out = true;
        }
        Err(TmuxRunError::Tmux(err)) => return Err(err),
    }

    let rows = capture_visible(client, target, pane_id).await?;
    let mut filtered: Vec<String> = rows
        .into_iter()
        .filter(|line| {
            !line.contains("__tmux_mcp_s")
                && !line.contains("@tmux_mcp_status_")
                && !line.contains("tmux_mcp_r_")
        })
        .collect();
    while filtered.last().is_some_and(|line| line.trim().is_empty()) {
        filtered.pop();
    }
    let limited = limit_lines(filtered, Some(max_lines), None);
    Ok(RunCommandResult {
        pane_id: pane_id.to_string(),
        exit_status,
        timed_out,
        elapsed_seconds: started.elapsed().as_secs_f64(),
        output: limited.lines.join("\n"),
        output_truncated: limited.truncated,
        output_truncated_lines: limited.truncated_lines,
        effective_timeout,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_command(
    registry: Arc<CommandRegistry>,
    client: &TmuxClient,
    target: TmuxTarget,
    pane_id: String,
    command: String,
    raw_mode: bool,
    no_enter: bool,
    shell_type: ShellType,
) -> Result<String> {
    let command_id = Uuid::new_v4().to_string();

    let server_identity = service::read_server_identity(client, &target).await?;
    let execution = CommandExecution {
        id: command_id.clone(),
        pane_id: pane_id.clone(),
        command: command.clone(),
        status: CommandStatus::Pending,
        start_time: Utc::now(),
        result: None,
        exit_code: None,
        raw_mode: raw_mode || no_enter,
        target: target.clone(),
        server_pid: Some(server_identity.1),
        server_start_time: Some(server_identity.2),
        server_socket: Some(crate::tmux::client::canonical_or_raw(&server_identity.0)),
    };

    registry.insert(command_id.clone(), execution);

    if no_enter {
        let special_keys = [
            "Up", "Down", "Left", "Right", "Escape", "Tab", "Enter", "Space", "BSpace", "Delete",
            "Home", "End", "PageUp", "PageDown", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8",
            "F9", "F10", "F11", "F12",
        ];
        if special_keys.contains(&command.as_str()) {
            client
                .run(&target, &["send-keys", "-t", &pane_id, command.as_str()])
                .await?;
        } else {
            service::send_keys_raw(client, &target, &pane_id, &command, false, true, false).await?;
        }
    } else if raw_mode {
        service::send_keys_enter(client, &target, &pane_id, &command).await?;
    } else {
        let start_marker = "TMUX_MCP_START";
        let end_marker = service::get_end_marker_text(shell_type);
        let full_command = format!(
            "echo \"{}\"; {}; echo \"{}\"",
            start_marker, command, end_marker
        );
        service::send_keys_enter(client, &target, &pane_id, &full_command).await?;
    }

    Ok(command_id)
}

pub async fn check_command_status(
    registry: Arc<CommandRegistry>,
    client: &TmuxClient,
    command_id: String,
) -> Result<Option<CommandExecution>> {
    let mut execution = match registry.get(&command_id) {
        Some(exec) => exec,
        None => return Ok(None),
    };

    if execution.status != CommandStatus::Pending {
        return Ok(Some(execution));
    }

    if execution.raw_mode {
        execution.result = Some(
            "Status tracking unavailable for rawMode commands. Use capture-pane to monitor interactive apps instead."
                .to_string(),
        );
        return Ok(Some(execution));
    }

    if let (Some(expected_pid), Some(expected_start)) =
        (execution.server_pid, execution.server_start_time)
    {
        let current = service::read_server_identity(client, &execution.target).await?;
        if current.1 != expected_pid || current.2 != expected_start {
            return Err(TmuxMcpError::TargetConflict(
                "tmux server instance changed since command was registered".to_string(),
            ));
        }
    }

    let content = service::capture_pane_content(
        client,
        &execution.target,
        &execution.pane_id,
        Some(1000),
        false,
    )
    .await?;

    let start_marker = "TMUX_MCP_START";
    let end_marker_prefix = "TMUX_MCP_DONE_";

    match parser::parse_command_output(&content, start_marker, end_marker_prefix) {
        Ok((result, code)) => {
            execution.status = if code == 0 {
                CommandStatus::Completed
            } else {
                CommandStatus::Error
            };
            execution.exit_code = Some(code);
            execution.result = Some(result);
            registry.insert(command_id, execution.clone());
        }
        Err(_) => {
            execution.result = Some("Command output could not be captured properly".to_string());
        }
    }

    Ok(Some(execution))
}
