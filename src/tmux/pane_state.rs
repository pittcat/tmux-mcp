use sha2::{Digest, Sha256};

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::tmux::client::{TmuxClient, TmuxTarget};
use crate::tmux::models::{PaneInfo, PaneSnapshot, PaneState};
use crate::tmux::parser::FIELD_SEP;

pub const PANE_STATE_FORMAT: &str =
    "#{history_size}|#{cursor_y}|#{pane_height}|#{pane_pid}|#{pane_dead}|#{alternate_on}";
pub const HISTORY_LIMIT_FORMAT: &str = "#{history_limit}";

pub const PANE_INFO_FORMAT: &str = "#{pane_id}␞#{session_id}␞#{window_id}␞#{pane_index}␞#{pane_active}␞#{pane_title}␞#{pane_width}␞#{pane_height}␞#{pane_left}␞#{pane_top}␞#{pane_right}␞#{pane_bottom}␞#{cursor_x}␞#{cursor_y}␞#{pane_in_mode}␞#{pane_mode}␞#{scroll_position}␞#{history_size}␞#{pane_current_command}␞#{pane_current_path}␞#{pane_tty}␞#{pane_pid}␞#{pane_dead}␞#{alternate_on}␞#{pane_at_left}␞#{pane_at_right}␞#{pane_at_top}␞#{pane_at_bottom}";

pub fn parse_pane_state(raw: &str) -> PaneState {
    let parts: Vec<&str> = raw.trim().split('|').collect();
    let get = |idx: usize| parts.get(idx).copied().unwrap_or("");
    PaneState {
        history_size: get(0).parse().unwrap_or(0),
        cursor_y: get(1).parse().unwrap_or(0),
        pane_height: get(2).parse().unwrap_or(0),
        pane_pid: get(3).trim().to_string(),
        pane_dead: get(4) == "1",
        alternate_on: get(5) == "1",
    }
}

pub async fn read_pane_state(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<PaneState> {
    let raw = client
        .run(
            target,
            &["display-message", "-p", "-t", pane_id, PANE_STATE_FORMAT],
        )
        .await?;
    Ok(parse_pane_state(&raw))
}

pub async fn read_history_limit(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<i64> {
    let raw = client
        .run(
            target,
            &["display-message", "-p", "-t", pane_id, HISTORY_LIMIT_FORMAT],
        )
        .await?;
    Ok(raw.trim().parse().unwrap_or(0))
}

pub fn ensure_pane_alive(state: &PaneState, pane_id: &str, baseline_pid: &str) -> Result<()> {
    if state.pane_dead {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "pane {pane_id} died; cursor/baseline anchor is no longer valid"
        )));
    }
    if state.pane_pid != baseline_pid {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "pane {pane_id} was respawned (pid {baseline_pid} -> {}); cursor/baseline anchor is no longer valid",
            state.pane_pid
        )));
    }
    Ok(())
}

pub fn line_hash(line: &str) -> String {
    let digest = Sha256::digest(line.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn parse_capture_output(stdout: &str) -> Vec<String> {
    let mut lines: Vec<String> = stdout.split('\n').map(str::to_string).collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

pub async fn capture_rows(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    start: Option<i64>,
    end: Option<i64>,
) -> Result<Vec<String>> {
    let start_value = start.map(|v| v.to_string());
    let end_value = end.map(|v| v.to_string());
    let mut args = vec!["capture-pane", "-p", "-J", "-t", pane_id];
    if let Some(start_value) = start_value.as_deref() {
        args.push("-S");
        args.push(start_value);
    }
    if let Some(end_value) = end_value.as_deref() {
        args.push("-E");
        args.push(end_value);
    }
    let out = client.run(target, &args).await?;
    Ok(parse_capture_output(&out))
}

pub async fn capture_visible(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<Vec<String>> {
    capture_rows(client, target, pane_id, None, None).await
}

fn parse_u32(value: &str) -> u32 {
    value.trim().parse().unwrap_or(0)
}

fn parse_i32(value: &str) -> i32 {
    value.trim().parse().unwrap_or(0)
}

fn parse_u64(value: &str) -> u64 {
    value.trim().parse().unwrap_or(0)
}

pub fn parse_pane_info(raw: &str) -> PaneInfo {
    let parts: Vec<&str> = raw.trim().split(FIELD_SEP).collect();
    let get = |idx: usize| parts.get(idx).copied().unwrap_or("").trim();
    PaneInfo {
        id: get(0).to_string(),
        session_id: get(1).to_string(),
        window_id: get(2).to_string(),
        index: get(3).to_string(),
        active: get(4) == "1",
        title: get(5).to_string(),
        width: parse_u32(get(6)),
        height: parse_u32(get(7)),
        left: parse_i32(get(8)),
        top: parse_i32(get(9)),
        right: parse_i32(get(10)),
        bottom: parse_i32(get(11)),
        cursor_x: parse_u32(get(12)),
        cursor_y: parse_u32(get(13)),
        in_mode: get(14) == "1",
        mode: get(15).to_string(),
        scroll_position: parse_u32(get(16)),
        history_size: parse_u64(get(17)),
        current_command: get(18).to_string(),
        current_path: get(19).to_string(),
        tty: get(20).to_string(),
        pane_pid: get(21).to_string(),
        pane_dead: get(22) == "1",
        alternate_on: get(23) == "1",
        at_left: get(24) == "1",
        at_right: get(25) == "1",
        at_top: get(26) == "1",
        at_bottom: get(27) == "1",
    }
}

pub async fn read_pane_info(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<PaneInfo> {
    let raw = client
        .run(
            target,
            &["display-message", "-p", "-t", pane_id, PANE_INFO_FORMAT],
        )
        .await?;
    Ok(parse_pane_info(&raw))
}

pub async fn read_pane_snapshot(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    max_lines: Option<usize>,
) -> Result<PaneSnapshot> {
    let info = read_pane_info(client, target, pane_id).await?;
    let rows = capture_visible(client, target, pane_id).await?;
    let limited = limit_lines(rows, max_lines, None);
    Ok(PaneSnapshot {
        info,
        content: limited.lines.join("\n"),
        content_truncated: limited.truncated,
        content_truncated_lines: limited.truncated_lines,
    })
}
