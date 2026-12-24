use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::time::timeout_at;
use uuid::Uuid;

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::state::command_registry::CommandRegistry;
use crate::tmux::client::{
    build_argv, canonical_or_raw, shell_join_args, shell_quote, TmuxClient, TmuxRunError,
    TmuxSocket, TmuxTarget,
};
use crate::tmux::models::{CommandExecution, CommandStatus, RunCommandResult, ShellType};
use crate::tmux::pane_state::{parse_capture_output, read_pane_info};
use crate::tmux::service;

pub const CHILD_INTERPRETER_COMPAT: &str = "Executed in a child shell (-c) with the command as one quoted argument: pane cwd and environment are inherited and child exit status is authoritative. Changes to cwd/env/aliases/functions and shell history do not propagate to the outer pane shell; use rawMode or send-keys for interactive state changes.";

const OUTPUT_INCOMPLETE_NOTE: &str = "Command output boundaries were missing or truncated by history; captured tail may be incomplete.";

#[derive(Debug, Clone)]
pub struct RunPayload {
    pub payload: String,
    pub channel: String,
    pub option: String,
    pub start_marker: String,
    pub end_marker: String,
}

fn shell_cmd_prefix(client_bin: &str, target: &TmuxTarget) -> String {
    let mut full = vec![client_bin.to_string()];
    full.extend(build_argv(target, &[]));
    shell_join_args(&full)
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub fn resolve_executable(bin: &str) -> Option<String> {
    if bin.contains('/') {
        return std::fs::canonicalize(bin)
            .ok()
            .filter(|p| is_executable_file(p))
            .map(|p| p.to_string_lossy().to_string());
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for fallback in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(fallback));
    }
    for dir in dirs {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            if let Ok(canon) = std::fs::canonicalize(&candidate) {
                return Some(canon.to_string_lossy().to_string());
            }
        }
    }
    None
}

fn quote_for_outer(value: &str, shell: ShellType) -> String {
    if shell == ShellType::Fish {
        format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
    } else {
        shell_quote(value)
    }
}

fn is_unset_option_error(err: &TmuxMcpError) -> bool {
    matches!(err, TmuxMcpError::TmuxError(msg) if msg.contains("invalid option"))
}

fn default_interp_path(shell: ShellType) -> String {
    let name = match shell {
        ShellType::Bash => "bash",
        ShellType::Zsh => "zsh",
        ShellType::Fish => "fish",
    };
    resolve_executable(name).unwrap_or_else(|| name.to_string())
}

async fn shell_target_for_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    fallback_shell: ShellType,
) -> Result<(String, ShellType)> {
    let info = read_pane_info(client, target, pane_id).await?;
    if info.pane_dead {
        return Err(TmuxMcpError::PaneNotFound(format!(
            "pane {pane_id} is dead; run-command requires a live shell pane"
        )));
    }
    if info.alternate_on {
        return Err(TmuxMcpError::InvalidParameter(
            "pane is in an alternate-screen application (editor/pager/TUI); use rawMode or send-keys instead"
                .to_string(),
        ));
    }
    let raw_name = info
        .current_command
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_start_matches('-');
    let resolved = match raw_name {
        "zsh" => Some(("zsh", ShellType::Zsh)),
        "bash" => Some(("bash", ShellType::Bash)),
        "sh" => Some(("sh", ShellType::Bash)),
        "fish" => Some(("fish", ShellType::Fish)),
        "" => Some((
            match fallback_shell {
                ShellType::Bash => "bash",
                ShellType::Zsh => "zsh",
                ShellType::Fish => "fish",
            },
            fallback_shell,
        )),
        _ => None,
    };
    let Some((interp_name, shell_type)) = resolved else {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "pane foreground '{}' is not a supported interactive shell (bash, sh, zsh, fish); command receipt mode refused",
            info.current_command
        )));
    };
    let interp_path = resolve_executable(interp_name).ok_or_else(|| {
        TmuxMcpError::InvalidParameter(format!(
            "could not verify an executable for shell interpreter {interp_name}"
        ))
    })?;
    Ok((interp_path, shell_type))
}

#[allow(clippy::too_many_arguments)]
fn build_run_payload_for_interp(
    client_bin: &str,
    target: &TmuxTarget,
    pane_id: &str,
    command: &str,
    interp_path: &str,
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
    if command.contains('\0') {
        return Err(TmuxMcpError::InvalidParameter(
            "command: must not contain NUL bytes".to_string(),
        ));
    }
    let safe_id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    let safe_id = if safe_id.is_empty() {
        Uuid::new_v4().simple().to_string()[..16].to_string()
    } else {
        safe_id
    };
    let channel = format!("tmux_mcp_r_{safe_id}");
    let option = format!("@tmux_mcp_status_{safe_id}");
    let start_marker = format!("MCP{safe_id}B");
    let end_marker = format!("MCP{safe_id}E");
    let tmux_prefix = shell_cmd_prefix(client_bin, target);
    let interp_q = quote_for_outer(interp_path, shell);
    let command_q = quote_for_outer(command, shell);
    let pane_q = shell_quote(pane_id);
    let option_q = shell_quote(&option);
    let channel_q = shell_quote(&channel);
    let start_q = shell_quote(&start_marker);
    let end_q = shell_quote(&end_marker);
    let history_prefix = if suppress_history { " " } else { "" };

    let tail = format!(
        "set-option -p -t {pane_q} {option_q} \"$__tmux_mcp_s\"; {tmux_prefix} wait-for -S {channel_q}"
    );
    let payload = match shell {
        ShellType::Fish => {
            let tail = format!(
                "set-option -p -t {pane_q} {option_q} $__tmux_mcp_s; {tmux_prefix} wait-for -S {channel_q}"
            );
            format!(
                "{history_prefix}printf '%s\\n' {start_q}; {interp_q} -c {command_q}; set __tmux_mcp_s $status; printf '\\n%s\\n' {end_q}; {tmux_prefix} {tail}"
            )
        }
        ShellType::Bash | ShellType::Zsh => {
            format!(
                "{history_prefix}printf '%s\\n' {start_q}; {interp_q} -c {command_q}; __tmux_mcp_s=$?; printf '\\n%s\\n' {end_q}; {tmux_prefix} {tail}"
            )
        }
    };
    Ok(RunPayload {
        payload,
        channel,
        option,
        start_marker,
        end_marker,
    })
}

#[allow(dead_code)]
pub fn build_run_payload(
    client_bin: &str,
    target: &TmuxTarget,
    pane_id: &str,
    command: &str,
    shell: ShellType,
    suppress_history: bool,
    id: &str,
) -> Result<RunPayload> {
    let interp = default_interp_path(shell);
    build_run_payload_for_interp(
        client_bin,
        target,
        pane_id,
        command,
        &interp,
        shell,
        suppress_history,
        id,
    )
}

fn remaining_or_min(deadline: tokio::time::Instant, cap: Duration) -> Option<Duration> {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        None
    } else {
        Some(remaining.min(cap))
    }
}

fn extract_between_markers(
    rows: &[String],
    start_marker: &str,
    end_marker: &str,
) -> Option<Vec<String>> {
    let start_idx = rows.iter().rposition(|line| line == start_marker)?;
    let end_idx = ((start_idx + 1)..rows.len()).find(|&i| rows[i] == end_marker)?;
    let mut slice: Vec<String> = rows[(start_idx + 1)..end_idx].to_vec();
    if slice.last().is_some_and(|line| line.is_empty()) {
        slice.pop();
    }
    Some(slice)
}

async fn capture_full_rows(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<Vec<String>> {
    let raw = client
        .run_bounded(
            target,
            &["capture-pane", "-p", "-J", "-N", "-t", pane_id, "-S", "-"],
            Duration::from_secs(5),
        )
        .await
        .map_err(|err| match err {
            TmuxRunError::Timeout => TmuxMcpError::TmuxTimeout(5),
            TmuxRunError::Tmux(err) => err,
        })?;
    Ok(parse_capture_output(&raw))
}

async fn read_exit_option(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    option: &str,
    budget: Duration,
) -> std::result::Result<Option<i32>, TmuxMcpError> {
    let value = match client
        .run_bounded(
            target,
            &["show-options", "-p", "-v", "-t", pane_id, option],
            budget,
        )
        .await
    {
        Ok(v) => v,
        Err(TmuxRunError::Timeout) => return Err(TmuxMcpError::TmuxTimeout(1)),
        Err(TmuxRunError::Tmux(err)) if is_unset_option_error(&err) => return Ok(None),
        Err(TmuxRunError::Tmux(err)) => return Err(err),
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed.parse::<i32>().map(Some).map_err(|_| {
        TmuxMcpError::CommandExecutionError("exit status option is not an integer".to_string())
    })
}

async fn unset_option_best_effort(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    option: &str,
) {
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        client.run(target, &["set-option", "-p", "-u", "-t", pane_id, option]),
    )
    .await;
}

fn schedule_late_status_cleanup(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    option: &str,
) {
    let client = client.clone();
    let target = target.clone();
    let pane_id = pane_id.to_string();
    let option = option.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        unset_option_best_effort(&client, &target, &pane_id, &option).await;
    });
}

fn command_token(command_id: &str) -> String {
    command_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(20)
        .collect()
}

fn compatibility_string() -> String {
    CHILD_INTERPRETER_COMPAT.to_string()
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
    if !effective_timeout.is_finite() || effective_timeout <= 0.0 {
        return Err(TmuxMcpError::InvalidParameter(
            "effective timeout must be positive".to_string(),
        ));
    }
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(effective_timeout);

    let id = &Uuid::new_v4().simple().to_string()[..20];
    let tmux_bin = resolve_executable(&client.bin).ok_or(TmuxMcpError::TmuxNotAvailable)?;

    let preflight = async {
        let (interp_path, shell_type) =
            shell_target_for_pane(client, target, pane_id, shell).await?;
        let server = service::read_server_identity(client, target).await?;
        let explicit_target = TmuxTarget {
            socket: Some(TmuxSocket::Path(canonical_or_raw(&server.0))),
        };
        let payload = build_run_payload_for_interp(
            &tmux_bin,
            &explicit_target,
            pane_id,
            command,
            &interp_path,
            shell_type,
            suppress_history,
            id,
        )?;
        Ok::<_, TmuxMcpError>((explicit_target, payload))
    };
    let (explicit_target, payload) = match timeout_at(deadline, preflight).await {
        Ok(Ok(v)) => v,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Ok(RunCommandResult {
                pane_id: pane_id.to_string(),
                exit_status: None,
                timed_out: true,
                elapsed_seconds: started.elapsed().as_secs_f64(),
                output: String::new(),
                output_truncated: false,
                output_truncated_lines: 0,
                effective_timeout,
                output_complete: false,
                receipt_source: "preflight_timeout_not_sent".to_string(),
                compatibility: compatibility_string(),
            })
        }
    };

    let lock = service::delivery_lock(&explicit_target, pane_id);
    let guard = timeout_at(deadline, lock.lock()).await;
    let _guard = match guard {
        Ok(g) => g,
        Err(_) => {
            return Ok(RunCommandResult {
                pane_id: pane_id.to_string(),
                exit_status: None,
                timed_out: true,
                elapsed_seconds: started.elapsed().as_secs_f64(),
                output: String::new(),
                output_truncated: false,
                output_truncated_lines: 0,
                effective_timeout,
                output_complete: false,
                receipt_source: "lock_timeout_not_sent".to_string(),
                compatibility: compatibility_string(),
            })
        }
    };

    let text_args = vec!["-t", pane_id, "-l", payload.payload.as_str()];
    let mut send_argv = vec!["send-keys"];
    send_argv.extend(text_args);
    match timeout_at(deadline, client.run(&explicit_target, &send_argv)).await {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Ok(RunCommandResult {
                pane_id: pane_id.to_string(),
                exit_status: None,
                timed_out: true,
                elapsed_seconds: started.elapsed().as_secs_f64(),
                output: String::new(),
                output_truncated: false,
                output_truncated_lines: 0,
                effective_timeout,
                output_complete: false,
                receipt_source: "send_timeout_before_enter_unknown".to_string(),
                compatibility: compatibility_string(),
            })
        }
    }

    match timeout_at(
        deadline,
        client.run(&explicit_target, &["send-keys", "-t", pane_id, "Enter"]),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => {
            return Err(TmuxMcpError::WriteOutcomeUnknown(format!(
                "Enter send failed after payload text: {err}"
            )))
        }
        Err(_) => {
            return Ok(RunCommandResult {
                pane_id: pane_id.to_string(),
                exit_status: None,
                timed_out: true,
                elapsed_seconds: started.elapsed().as_secs_f64(),
                output: String::new(),
                output_truncated: false,
                output_truncated_lines: 0,
                effective_timeout,
                output_complete: false,
                receipt_source: "enter_timeout_delivery_unknown".to_string(),
                compatibility: compatibility_string(),
            })
        }
    }

    let mut confirmed_code: Option<i32> = None;
    loop {
        if let Some(budget) = remaining_or_min(deadline, Duration::from_millis(600)) {
            match read_exit_option(client, &explicit_target, pane_id, &payload.option, budget).await
            {
                Ok(Some(code)) => {
                    confirmed_code = Some(code);
                    break;
                }
                Ok(None) => {}
                Err(TmuxMcpError::TmuxTimeout(_)) => {}
                Err(TmuxMcpError::PaneNotFound(_)) | Err(TmuxMcpError::TmuxNotAvailable) => {
                    schedule_late_status_cleanup(
                        client,
                        &explicit_target,
                        pane_id,
                        &payload.option,
                    );
                    let rows = capture_full_rows(client, &explicit_target, pane_id)
                        .await
                        .ok();
                    let (output, complete) = match rows {
                        Some(rows) => extract_between_markers(
                            &rows,
                            &payload.start_marker,
                            &payload.end_marker,
                        )
                        .map(|r| (r.join("\n"), true))
                        .unwrap_or((String::new(), false)),
                        None => (String::new(), false),
                    };
                    return Ok(RunCommandResult {
                        pane_id: pane_id.to_string(),
                        exit_status: None,
                        timed_out: false,
                        elapsed_seconds: started.elapsed().as_secs_f64(),
                        output,
                        output_truncated: false,
                        output_truncated_lines: 0,
                        effective_timeout,
                        output_complete: complete,
                        receipt_source: "pane_or_server_lost".to_string(),
                        compatibility: compatibility_string(),
                    });
                }
                Err(err) => {
                    schedule_late_status_cleanup(
                        client,
                        &explicit_target,
                        pane_id,
                        &payload.option,
                    );
                    return Err(err);
                }
            }
        }

        let Some(slice) = remaining_or_min(deadline, Duration::from_millis(100)) else {
            break;
        };
        let wait_args = ["wait-for", payload.channel.as_str()];
        tokio::select! {
            _ = client.run_bounded(&explicit_target, &wait_args, slice) => {}
            _ = tokio::time::sleep(slice) => {}
        }
    }

    if confirmed_code.is_none() {
        if let Some(budget) = remaining_or_min(deadline, Duration::from_millis(200)) {
            if let Ok(Some(code)) =
                read_exit_option(client, &explicit_target, pane_id, &payload.option, budget).await
            {
                confirmed_code = Some(code);
            }
        }
    }

    let timed_out = confirmed_code.is_none();
    let receipt_source = if confirmed_code.is_some() {
        "tmux_option".to_string()
    } else {
        "timeout_unconfirmed".to_string()
    };
    if timed_out {
        schedule_late_status_cleanup(client, &explicit_target, pane_id, &payload.option);
    }

    let capture_budget = if timed_out {
        Duration::from_millis(1500)
    } else {
        remaining_or_min(deadline, Duration::from_millis(1500))
            .unwrap_or(Duration::from_millis(800))
    };
    let rows = tokio::time::timeout(
        capture_budget,
        capture_full_rows(client, &explicit_target, pane_id),
    )
    .await
    .ok()
    .and_then(|r| r.ok());

    let mut output_truncated = false;
    let mut output_truncated_lines = 0usize;
    let (output, mut output_complete) = match &rows {
        Some(rows) => {
            match extract_between_markers(rows, &payload.start_marker, &payload.end_marker) {
                Some(bounded) => {
                    let limited = limit_lines(bounded, Some(max_lines), None);
                    output_truncated = limited.truncated;
                    output_truncated_lines = limited.truncated_lines;
                    (limited.lines.join("\n"), !timed_out)
                }
                None => {
                    let mut fallback = rows.clone();
                    while fallback.last().is_some_and(|line| line.is_empty()) {
                        fallback.pop();
                    }
                    let limited = limit_lines(fallback, Some(max_lines), None);
                    output_truncated = limited.truncated;
                    output_truncated_lines = limited.truncated_lines;
                    (limited.lines.join("\n"), false)
                }
            }
        }
        None => (String::new(), false),
    };

    if confirmed_code.is_some() {
        unset_option_best_effort(client, &explicit_target, pane_id, &payload.option).await;
    } else {
        output_complete = false;
    }

    Ok(RunCommandResult {
        pane_id: pane_id.to_string(),
        exit_status: confirmed_code,
        timed_out,
        elapsed_seconds: started.elapsed().as_secs_f64(),
        output,
        output_truncated,
        output_truncated_lines,
        effective_timeout,
        output_complete,
        receipt_source,
        compatibility: compatibility_string(),
    })
}

fn failure_execution(
    command_id: &str,
    pane_id: &str,
    command: &str,
    raw_mode: bool,
    target: &TmuxTarget,
    server_identity: &(String, u32, u64, String),
    message: String,
) -> CommandExecution {
    CommandExecution {
        id: command_id.to_string(),
        pane_id: pane_id.to_string(),
        command: command.to_string(),
        status: CommandStatus::Error,
        start_time: Utc::now(),
        result: Some(message),
        exit_code: None,
        raw_mode,
        target: target.clone(),
        server_pid: Some(server_identity.1),
        server_start_time: Some(server_identity.2),
        server_socket: Some(canonical_or_raw(&server_identity.0)),
        output_complete: None,
    }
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
    suppress_history: bool,
) -> Result<String> {
    let command_id = Uuid::new_v4().to_string();
    let tmux_bin = resolve_executable(&client.bin).ok_or(TmuxMcpError::TmuxNotAvailable)?;
    let server_identity = service::read_server_identity(client, &target).await?;
    let explicit_target = TmuxTarget {
        socket: Some(TmuxSocket::Path(canonical_or_raw(&server_identity.0))),
    };

    if no_enter {
        let special_keys = [
            "Up", "Down", "Left", "Right", "Escape", "Tab", "Enter", "Space", "BSpace", "Delete",
            "Home", "End", "PageUp", "PageDown", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8",
            "F9", "F10", "F11", "F12",
        ];
        let lock = service::delivery_lock(&explicit_target, &pane_id);
        let _guard = lock.lock().await;
        let result = if special_keys.contains(&command.as_str()) {
            client
                .run(
                    &explicit_target,
                    &["send-keys", "-t", &pane_id, command.as_str()],
                )
                .await
                .map(|_| ())
        } else {
            service::send_keys_raw_unlocked(
                client,
                &explicit_target,
                &pane_id,
                &command,
                false,
                true,
                false,
            )
            .await
        };
        if let Err(err) = result {
            registry.insert(
                command_id.clone(),
                failure_execution(
                    &command_id,
                    &pane_id,
                    &command,
                    true,
                    &explicit_target,
                    &server_identity,
                    format!("send failed before delivery completed: {err}"),
                ),
            );
            return Err(err);
        }
    } else if raw_mode {
        if let Err(err) =
            service::send_keys_enter(client, &explicit_target, &pane_id, &command).await
        {
            registry.insert(
                command_id.clone(),
                failure_execution(
                    &command_id,
                    &pane_id,
                    &command,
                    true,
                    &explicit_target,
                    &server_identity,
                    format!("raw delivery failed: {err}"),
                ),
            );
            return Err(err);
        }
    } else {
        let (interp_path, actual_shell) =
            shell_target_for_pane(client, &explicit_target, &pane_id, shell_type).await?;
        let payload = build_run_payload_for_interp(
            &tmux_bin,
            &explicit_target,
            &pane_id,
            &command,
            &interp_path,
            actual_shell,
            suppress_history,
            &command_token(&command_id),
        )?;
        let lock = service::delivery_lock(&explicit_target, &pane_id);
        let _guard = lock.lock().await;
        let text_res = client
            .run(
                &explicit_target,
                &["send-keys", "-t", &pane_id, "-l", &payload.payload],
            )
            .await;
        if let Err(err) = text_res {
            registry.insert(
                command_id.clone(),
                failure_execution(
                    &command_id,
                    &pane_id,
                    &command,
                    false,
                    &explicit_target,
                    &server_identity,
                    format!("command text send failed before Enter: {err}"),
                ),
            );
            return Err(err);
        }
        if let Err(err) = client
            .run(&explicit_target, &["send-keys", "-t", &pane_id, "Enter"])
            .await
        {
            registry.insert(
                command_id.clone(),
                failure_execution(
                    &command_id,
                    &pane_id,
                    &command,
                    false,
                    &explicit_target,
                    &server_identity,
                    format!("Enter send failed after text; delivery outcome unknown: {err}"),
                ),
            );
            return Err(TmuxMcpError::WriteOutcomeUnknown(format!(
                "execute-command Enter delivery failed after text: {err}"
            )));
        }
    }

    let execution = CommandExecution {
        id: command_id.clone(),
        pane_id: pane_id.clone(),
        command: command.clone(),
        status: CommandStatus::Pending,
        start_time: Utc::now(),
        result: None,
        exit_code: None,
        raw_mode: raw_mode || no_enter,
        target: explicit_target,
        server_pid: Some(server_identity.1),
        server_start_time: Some(server_identity.2),
        server_socket: Some(canonical_or_raw(&server_identity.0)),
        output_complete: None,
    };
    registry.insert(command_id.clone(), execution);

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

    match service::read_server_identity(client, &execution.target).await {
        Ok(current) => {
            if execution.server_pid != Some(current.1)
                || execution.server_start_time != Some(current.2)
            {
                execution.status = CommandStatus::Error;
                execution.exit_code = None;
                execution.result = Some(
                    "tmux server instance changed (restart or socket change); command outcome unknown"
                        .to_string(),
                );
                registry.insert(command_id, execution.clone());
                return Ok(Some(execution));
            }
        }
        Err(TmuxMcpError::TmuxNotAvailable) => {
            execution.status = CommandStatus::Error;
            execution.exit_code = None;
            execution.result = Some(
                "tmux server is unreachable; command outcome unknown (do not assume it failed to start)"
                    .to_string(),
            );
            registry.insert(command_id, execution.clone());
            return Ok(Some(execution));
        }
        Err(err) => return Err(err),
    }

    let safe_id = command_token(&execution.id);
    let option = format!("@tmux_mcp_status_{safe_id}");
    let start_marker = format!("MCP{safe_id}B");
    let end_marker = format!("MCP{safe_id}E");

    let value = match client
        .run_bounded(
            &execution.target,
            &[
                "show-options",
                "-p",
                "-v",
                "-t",
                &execution.pane_id,
                &option,
            ],
            Duration::from_secs(5),
        )
        .await
    {
        Ok(v) => v,
        Err(TmuxRunError::Timeout) => return Ok(Some(execution)),
        Err(TmuxRunError::Tmux(ref err)) if is_unset_option_error(err) => {
            match crate::tmux::pane_state::read_pane_state(
                client,
                &execution.target,
                &execution.pane_id,
            )
            .await
            {
                Ok(state) if !state.pane_dead => return Ok(Some(execution)),
                _ => {
                    execution.status = CommandStatus::Error;
                    execution.exit_code = None;
                    execution.result = Some("pane disappeared or died before command receipt was confirmed; command outcome unknown".to_string());
                    registry.insert(command_id, execution.clone());
                    return Ok(Some(execution));
                }
            }
        }
        Err(TmuxRunError::Tmux(
            err @ (TmuxMcpError::PaneNotFound(_)
            | TmuxMcpError::SessionNotFound(_)
            | TmuxMcpError::TmuxNotAvailable),
        )) => {
            execution.status = CommandStatus::Error;
            execution.exit_code = None;
            execution.result = Some(format!(
                "pane or server disappeared before command receipt was confirmed ({err}); command outcome unknown"
            ));
            registry.insert(command_id, execution.clone());
            return Ok(Some(execution));
        }
        Err(TmuxRunError::Tmux(err)) => return Err(err),
    };

    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(Some(execution));
    }
    let code = trimmed.parse::<i32>().map_err(|_| {
        TmuxMcpError::CommandExecutionError("exit status option is not an integer".to_string())
    })?;

    let rows = capture_full_rows(client, &execution.target, &execution.pane_id)
        .await
        .unwrap_or_default();
    let (result_text, complete) = match extract_between_markers(&rows, &start_marker, &end_marker) {
        Some(slice) => (slice.join("\n"), true),
        None => (rows.join("\n"), false),
    };

    unset_option_best_effort(client, &execution.target, &execution.pane_id, &option).await;

    execution.status = if code == 0 {
        CommandStatus::Completed
    } else {
        CommandStatus::Error
    };
    execution.exit_code = Some(code);
    execution.result = Some(if complete {
        result_text
    } else {
        format!("{result_text}\n[{OUTPUT_INCOMPLETE_NOTE}]")
    });
    execution.output_complete = Some(complete);
    registry.insert(command_id, execution.clone());

    Ok(Some(execution))
}
