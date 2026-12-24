use std::collections::BTreeMap;

use crate::error::{Result, TmuxMcpError};
use crate::tmux::client::{escape_tmux_format, TmuxClient, TmuxTarget};
use crate::tmux::models::{ShellType, TmuxPane, TmuxSession, TmuxWindow};
use crate::tmux::parser;

fn env_args(environment: Option<&BTreeMap<String, String>>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(map) = environment {
        for (key, value) in map {
            args.push("-e".to_string());
            args.push(format!("{key}={value}"));
        }
    }
    args
}

fn push_opt(args: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(value) = value {
        args.push(flag.to_string());
        args.push(value.to_string());
    }
}

fn args_refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

pub async fn list_sessions(client: &TmuxClient, target: &TmuxTarget) -> Result<Vec<TmuxSession>> {
    let sep = parser::new_boundary();
    let format = parser::sessions_format(&sep);
    let output = client
        .run(target, &["list-sessions", "-F", &format])
        .await?;
    parser::parse_sessions(&output, &sep)
}

pub async fn read_server_identity(
    client: &TmuxClient,
    target: &TmuxTarget,
) -> Result<(String, u32, u64, String)> {
    let sep = parser::new_boundary();
    let format = parser::build_format(&sep, &parser::SERVER_VARS);
    let output = client
        .run(target, &["display-message", "-p", &format])
        .await?;
    parser::parse_server_identity(&output, &sep)
}

pub async fn read_server_identity_bounded(
    client: &TmuxClient,
    target: &TmuxTarget,
    budget: std::time::Duration,
) -> std::result::Result<(String, u32, u64, String), crate::tmux::client::TmuxRunError> {
    let sep = parser::new_boundary();
    let format = parser::build_format(&sep, &parser::SERVER_VARS);
    let output = client
        .run_bounded(target, &["display-message", "-p", &format], budget)
        .await?;
    parser::parse_server_identity(&output, &sep).map_err(crate::tmux::client::TmuxRunError::Tmux)
}

pub async fn find_session_by_name(
    client: &TmuxClient,
    target: &TmuxTarget,
    name: &str,
) -> Result<Option<TmuxSession>> {
    let sessions = list_sessions(client, target).await?;
    Ok(sessions.into_iter().find(|s| s.name == name))
}

pub async fn list_windows(
    client: &TmuxClient,
    target: &TmuxTarget,
    session_id: Option<&str>,
) -> Result<Vec<TmuxWindow>> {
    match session_id {
        Some(session_id) => {
            let sep = parser::new_boundary();
            let format = parser::windows_format(&sep);
            let output = client
                .run(target, &["list-windows", "-t", session_id, "-F", &format])
                .await?;
            parser::parse_windows(&output, session_id, &sep)
        }
        None => {
            let sep = parser::new_boundary();
            let format = parser::global_windows_format(&sep);
            let output = client
                .run(target, &["list-windows", "-a", "-F", &format])
                .await?;
            parser::parse_windows_all(&output, &sep)
        }
    }
}

pub async fn list_panes(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: Option<&str>,
) -> Result<Vec<TmuxPane>> {
    match window_id {
        Some(window_id) => {
            let sep = parser::new_boundary();
            let format = parser::panes_format(&sep);
            let output = client
                .run(target, &["list-panes", "-t", window_id, "-F", &format])
                .await?;
            parser::parse_panes(&output, window_id, &sep)
        }
        None => {
            let sep = parser::new_boundary();
            let format = parser::global_panes_format(&sep);
            let output = client
                .run(target, &["list-panes", "-a", "-F", &format])
                .await?;
            parser::parse_panes_all(&output, &sep)
        }
    }
}

pub async fn capture_pane_content(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    lines: Option<usize>,
    include_colors: bool,
) -> Result<String> {
    let lines = lines.unwrap_or(200);
    let start = format!("-{lines}");
    let mut args = vec!["capture-pane", "-p", "-N"];
    if include_colors {
        args.push("-e");
    }
    args.extend(["-t", pane_id, "-S", &start, "-E", "-"]);
    let raw = client.run(target, &args).await?;
    Ok(crate::tmux::pane_state::parse_capture_output(&raw).join("\n"))
}

pub async fn create_session(
    client: &TmuxClient,
    target: &TmuxTarget,
    name: &str,
    start_directory: Option<&str>,
    environment: Option<&BTreeMap<String, String>>,
) -> Result<TmuxSession> {
    let escaped_name = escape_tmux_format(name);
    let mut args: Vec<String> = vec![
        "new-session".to_string(),
        "-d".to_string(),
        "-s".to_string(),
        escaped_name,
    ];
    push_opt(&mut args, "-c", start_directory);
    args.extend(env_args(environment));
    client.run(target, &args_refs(&args)).await?;
    find_session_by_name(client, target, name)
        .await?
        .ok_or_else(|| TmuxMcpError::TmuxError("Failed to create session".to_string()))
}

pub async fn create_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    session_id: &str,
    name: &str,
    start_directory: Option<&str>,
    environment: Option<&BTreeMap<String, String>>,
) -> Result<TmuxWindow> {
    let escaped_name = escape_tmux_format(name);
    let mut args: Vec<String> = vec![
        "new-window".to_string(),
        "-t".to_string(),
        session_id.to_string(),
        "-n".to_string(),
        escaped_name,
    ];
    push_opt(&mut args, "-c", start_directory);
    args.extend(env_args(environment));
    client.run(target, &args_refs(&args)).await?;
    let windows = list_windows(client, target, Some(session_id)).await?;
    windows
        .into_iter()
        .find(|w| w.name == name)
        .ok_or_else(|| TmuxMcpError::TmuxError("Failed to create window".to_string()))
}

pub async fn rename_session(
    client: &TmuxClient,
    target: &TmuxTarget,
    session_id: &str,
    new_name: &str,
) -> Result<()> {
    let escaped = escape_tmux_format(new_name);
    client
        .run(
            target,
            &["rename-session", "-t", session_id, escaped.as_str()],
        )
        .await
        .map(|_| ())
}

pub async fn rename_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: &str,
    new_name: &str,
) -> Result<()> {
    let escaped = escape_tmux_format(new_name);
    client
        .run(
            target,
            &["rename-window", "-t", window_id, escaped.as_str()],
        )
        .await
        .map(|_| ())
}

pub async fn kill_session(
    client: &TmuxClient,
    target: &TmuxTarget,
    session_id: &str,
) -> Result<()> {
    client
        .run(target, &["kill-session", "-t", session_id])
        .await
        .map(|_| ())
}

pub async fn kill_window(client: &TmuxClient, target: &TmuxTarget, window_id: &str) -> Result<()> {
    client
        .run(target, &["kill-window", "-t", window_id])
        .await
        .map(|_| ())
}

pub async fn kill_pane(client: &TmuxClient, target: &TmuxTarget, pane_id: &str) -> Result<()> {
    client
        .run(target, &["kill-pane", "-t", pane_id])
        .await
        .map(|_| ())
}

pub async fn kill_server(client: &TmuxClient, target: &TmuxTarget) -> Result<()> {
    client.run(target, &["kill-server"]).await.map(|_| ())
}

pub async fn split_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    target_pane_id: &str,
    direction: &str,
    size: Option<u8>,
    start_directory: Option<&str>,
    environment: Option<&BTreeMap<String, String>>,
) -> Result<TmuxPane> {
    let dir_flag = if direction == "horizontal" {
        "-h"
    } else {
        "-v"
    };
    let sep = parser::new_boundary();
    let format = parser::build_format(&sep, &parser::GLOBAL_PANE_VARS);
    let mut args: Vec<String> = vec![
        "split-window".to_string(),
        dir_flag.to_string(),
        "-P".to_string(),
        "-F".to_string(),
        format,
        "-t".to_string(),
        target_pane_id.to_string(),
    ];
    if let Some(size) = size.filter(|s| *s > 0 && *s < 100) {
        args.push("-p".to_string());
        args.push(size.to_string());
    }
    push_opt(&mut args, "-c", start_directory);
    args.extend(env_args(environment));

    let output = client.run(target, &args_refs(&args)).await?;
    parser::parse_pane(&output, &sep)
}

pub async fn select_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: &str,
) -> Result<()> {
    client
        .run(target, &["select-window", "-t", window_id])
        .await
        .map(|_| ())
}

pub async fn select_pane(client: &TmuxClient, target: &TmuxTarget, pane_id: &str) -> Result<()> {
    client
        .run(target, &["select-pane", "-t", pane_id])
        .await
        .map(|_| ())
}

pub async fn resize_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    direction: Option<&str>,
    adjustment: Option<i64>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<()> {
    let mut args: Vec<String> = vec![
        "resize-pane".to_string(),
        "-t".to_string(),
        pane_id.to_string(),
    ];
    if let Some(direction) = direction {
        let flag = match direction {
            "left" => "-L",
            "right" => "-R",
            "up" => "-U",
            "down" => "-D",
            _ => {
                return Err(TmuxMcpError::InvalidParameter(
                    "direction: must be left, right, up, or down".to_string(),
                ))
            }
        };
        args.push(flag.to_string());
        if let Some(adjustment) = adjustment {
            args.push(adjustment.to_string());
        }
    } else {
        if let Some(width) = width {
            args.push("-x".to_string());
            args.push(width.to_string());
        }
        if let Some(height) = height {
            args.push("-y".to_string());
            args.push(height.to_string());
        }
    }
    client.run(target, &args_refs(&args)).await.map(|_| ())
}

pub async fn resize_window(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<()> {
    let mut args: Vec<String> = vec![
        "resize-window".to_string(),
        "-t".to_string(),
        window_id.to_string(),
    ];
    if let Some(width) = width {
        args.push("-x".to_string());
        args.push(width.to_string());
    }
    if let Some(height) = height {
        args.push("-y".to_string());
        args.push(height.to_string());
    }
    client.run(target, &args_refs(&args)).await.map(|_| ())
}

pub async fn select_layout(
    client: &TmuxClient,
    target: &TmuxTarget,
    window_id: &str,
    layout: &str,
) -> Result<()> {
    client
        .run(target, &["select-layout", "-t", window_id, layout])
        .await
        .map(|_| ())
}

pub async fn respawn_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    kill: bool,
    command: Option<&str>,
    start_directory: Option<&str>,
    environment: Option<&BTreeMap<String, String>>,
) -> Result<()> {
    let mut args: Vec<String> = vec!["respawn-pane".to_string()];
    if kill {
        args.push("-k".to_string());
    }
    push_opt(&mut args, "-c", start_directory);
    args.extend(env_args(environment));
    args.push("-t".to_string());
    args.push(pane_id.to_string());
    if let Some(command) = command {
        args.push(command.to_string());
    }
    client.run(target, &args_refs(&args)).await.map(|_| ())
}

pub async fn clear_pane(client: &TmuxClient, target: &TmuxTarget, pane_id: &str) -> Result<()> {
    client
        .run(target, &["send-keys", "-t", pane_id, "C-l"])
        .await
        .map(|_| ())
}

pub async fn send_keys_raw(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    keys: &str,
    enter: bool,
    literal: bool,
    suppress_history: bool,
) -> Result<()> {
    let key_text = if suppress_history {
        format!(" {keys}")
    } else {
        keys.to_string()
    };
    let mut args: Vec<String> = vec![
        "send-keys".to_string(),
        "-t".to_string(),
        pane_id.to_string(),
    ];
    if literal {
        args.push("-l".to_string());
    }
    args.push(key_text);
    client.run(target, &args_refs(&args)).await?;
    if enter {
        client
            .run(target, &["send-keys", "-t", pane_id, "Enter"])
            .await?;
    }
    Ok(())
}

pub async fn send_keys_literal(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    text: &str,
    enter: bool,
) -> Result<()> {
    send_keys_raw(client, target, pane_id, text, enter, true, false).await
}

pub async fn send_keys_enter(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    command: &str,
) -> Result<()> {
    send_keys_literal(client, target, pane_id, command, true).await
}

pub fn get_end_marker_text(shell_type: ShellType) -> String {
    format!("TMUX_MCP_DONE_{}", shell_type.exit_code_var())
}
