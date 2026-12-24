use sha2::{Digest, Sha256};

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::tmux::client::{strip_one_eol, TmuxClient, TmuxTarget};
use crate::tmux::models::{PaneInfo, PaneSnapshot, PaneState};
use crate::tmux::parser;

pub const PANE_STATE_VARS: [&str; 6] = [
    "#{history_size}",
    "#{cursor_y}",
    "#{pane_height}",
    "#{pane_pid}",
    "#{pane_dead}",
    "#{alternate_on}",
];
pub const HISTORY_LIMIT_VAR: &str = "#{history_limit}";

pub fn pane_state_format(sep: &str) -> String {
    parser::build_format(sep, &PANE_STATE_VARS)
}

pub fn pane_info_vars() -> [&'static str; 28] {
    [
        "#{pane_id}",
        "#{session_id}",
        "#{window_id}",
        "#{pane_index}",
        "#{pane_active}",
        "#{pane_title}",
        "#{pane_width}",
        "#{pane_height}",
        "#{pane_left}",
        "#{pane_top}",
        "#{pane_right}",
        "#{pane_bottom}",
        "#{cursor_x}",
        "#{cursor_y}",
        "#{pane_in_mode}",
        "#{pane_mode}",
        "#{scroll_position}",
        "#{history_size}",
        "#{pane_current_command}",
        "#{pane_current_path}",
        "#{pane_tty}",
        "#{pane_pid}",
        "#{pane_dead}",
        "#{alternate_on}",
        "#{pane_at_left}",
        "#{pane_at_right}",
        "#{pane_at_top}",
        "#{pane_at_bottom}",
    ]
}

pub fn pane_info_format(sep: &str) -> String {
    parser::build_format(sep, &pane_info_vars())
}

pub fn parse_pane_state(raw: &str, sep: &str) -> Result<PaneState> {
    let line = strip_one_eol(raw.to_string());
    let parts: Vec<&str> = line.split(sep).collect();
    if parts.len() != 6 {
        return Err(parser::format_error(
            "pane-state",
            Some(1),
            6,
            parts.len(),
            "column count mismatch",
        ));
    }
    let history_size = parts[0]
        .parse::<i64>()
        .ok()
        .filter(|v| *v >= 0)
        .ok_or_else(|| parser::format_error("pane-state", Some(1), 6, 6, "invalid history_size"))?;
    let cursor_y = parts[1]
        .parse::<i64>()
        .ok()
        .filter(|v| *v >= 0)
        .ok_or_else(|| parser::format_error("pane-state", Some(1), 6, 6, "invalid cursor_y"))?;
    let pane_height = parts[2]
        .parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| parser::format_error("pane-state", Some(1), 6, 6, "invalid pane_height"))?;
    if !parser::is_pane_pid(parts[3]) {
        return Err(parser::format_error(
            "pane-state",
            Some(1),
            6,
            6,
            "invalid pane_pid",
        ));
    }
    let pane_dead = match parts[4] {
        "0" => false,
        "1" => true,
        _ => {
            return Err(parser::format_error(
                "pane-state",
                Some(1),
                6,
                6,
                "pane_dead must be 0 or 1",
            ))
        }
    };
    let alternate_on = match parts[5] {
        "0" => false,
        "1" => true,
        _ => {
            return Err(parser::format_error(
                "pane-state",
                Some(1),
                6,
                6,
                "alternate_on must be 0 or 1",
            ))
        }
    };
    Ok(PaneState {
        history_size,
        cursor_y,
        pane_height,
        pane_pid: parts[3].to_string(),
        pane_dead,
        alternate_on,
    })
}

pub async fn read_pane_state(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<PaneState> {
    let sep = parser::new_boundary();
    let format = pane_state_format(&sep);
    let raw = client
        .run(target, &["display-message", "-p", "-t", pane_id, &format])
        .await?;
    parse_pane_state(&raw, &sep)
}

pub async fn read_history_limit(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<i64> {
    let raw = client
        .run(
            target,
            &["display-message", "-p", "-t", pane_id, HISTORY_LIMIT_VAR],
        )
        .await?;
    strip_one_eol(raw)
        .parse::<i64>()
        .ok()
        .filter(|v| *v >= 0)
        .ok_or_else(|| {
            parser::format_error("history-limit", Some(1), 1, 1, "invalid history_limit")
        })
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
    for line in &mut lines {
        if line.ends_with('\r') {
            line.pop();
        }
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
    let mut args = vec!["capture-pane", "-p", "-J", "-N", "-t", pane_id];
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

fn parse_u32(value: &str) -> Option<u32> {
    value.parse().ok()
}

fn parse_u64(value: &str) -> Option<u64> {
    value.parse().ok()
}

fn parse_i32(value: &str) -> Option<i32> {
    value.parse().ok()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub fn parse_pane_info(raw: &str, sep: &str) -> Result<PaneInfo> {
    let line_text = strip_one_eol(raw.to_string());
    let parts: Vec<&str> = line_text.split(sep).collect();
    if parts.len() != 28 || line_text.contains('\n') {
        return Err(parser::format_error(
            "pane-info",
            Some(1),
            28,
            parts.len(),
            "pane info must be exactly one 28-column row",
        ));
    }
    let err = |reason: &str| parser::format_error("pane-info", Some(1), 28, 28, reason.to_string());
    if !parser::is_pane_id(parts[0]) {
        return Err(err("invalid pane_id"));
    }
    if !parser::is_session_id(parts[1]) {
        return Err(err("invalid session_id"));
    }
    if !parser::is_window_id(parts[2]) {
        return Err(err("invalid window_id"));
    }
    if parts[3].is_empty() || !parts[3].bytes().all(|b| b.is_ascii_digit()) {
        return Err(err("invalid pane_index"));
    }
    let active = parse_bool(parts[4]).ok_or_else(|| err("invalid pane_active"))?;
    let width = parse_u32(parts[6])
        .filter(|v| *v > 0)
        .ok_or_else(|| err("invalid pane_width"))?;
    let height = parse_u32(parts[7])
        .filter(|v| *v > 0)
        .ok_or_else(|| err("invalid pane_height"))?;
    let left = parse_i32(parts[8]).ok_or_else(|| err("invalid pane_left"))?;
    let top = parse_i32(parts[9]).ok_or_else(|| err("invalid pane_top"))?;
    let right = parse_i32(parts[10]).ok_or_else(|| err("invalid pane_right"))?;
    let bottom = parse_i32(parts[11]).ok_or_else(|| err("invalid pane_bottom"))?;
    let cursor_x = parse_u32(parts[12]).ok_or_else(|| err("invalid cursor_x"))?;
    let cursor_y = parse_u32(parts[13]).ok_or_else(|| err("invalid cursor_y"))?;
    let in_mode = parse_bool(parts[14]).ok_or_else(|| err("invalid pane_in_mode"))?;
    let scroll_position = if parts[16].is_empty() {
        0
    } else {
        parse_u32(parts[16]).ok_or_else(|| err("invalid scroll_position"))?
    };
    let history_size = parse_u64(parts[17]).ok_or_else(|| err("invalid history_size"))?;
    if !parser::is_pane_pid(parts[21]) {
        return Err(err("invalid pane_pid"));
    }
    let pane_dead = parse_bool(parts[22]).ok_or_else(|| err("invalid pane_dead"))?;
    let alternate_on = parse_bool(parts[23]).ok_or_else(|| err("invalid alternate_on"))?;
    let at_left = parse_bool(parts[24]).ok_or_else(|| err("invalid pane_at_left"))?;
    let at_right = parse_bool(parts[25]).ok_or_else(|| err("invalid pane_at_right"))?;
    let at_top = parse_bool(parts[26]).ok_or_else(|| err("invalid pane_at_top"))?;
    let at_bottom = parse_bool(parts[27]).ok_or_else(|| err("invalid pane_at_bottom"))?;

    Ok(PaneInfo {
        id: parts[0].to_string(),
        session_id: parts[1].to_string(),
        window_id: parts[2].to_string(),
        index: parts[3].to_string(),
        active,
        title: parts[5].to_string(),
        width,
        height,
        left,
        top,
        right,
        bottom,
        cursor_x,
        cursor_y,
        in_mode,
        mode: parts[15].to_string(),
        scroll_position,
        history_size,
        current_command: parts[18].to_string(),
        current_path: parts[19].to_string(),
        tty: parts[20].to_string(),
        pane_pid: parts[21].to_string(),
        pane_dead,
        alternate_on,
        at_left,
        at_right,
        at_top,
        at_bottom,
    })
}

pub async fn read_pane_info(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<PaneInfo> {
    let sep = parser::new_boundary();
    let format = pane_info_format(&sep);
    let raw = client
        .run(target, &["display-message", "-p", "-t", pane_id, &format])
        .await?;
    let info = parse_pane_info(&raw, &sep)?;
    if info.id != pane_id {
        return Err(TmuxMcpError::PaneNotFound(format!(
            "pane identity mismatch: requested {pane_id}, server returned {}",
            info.id
        )));
    }
    Ok(info)
}

fn same_snapshot_identity(a: &PaneInfo, b: &PaneInfo) -> bool {
    a.id == b.id
        && a.pane_pid == b.pane_pid
        && a.session_id == b.session_id
        && a.window_id == b.window_id
        && a.width == b.width
        && a.height == b.height
        && a.pane_dead == b.pane_dead
}

pub async fn read_pane_snapshot(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    max_lines: Option<usize>,
) -> Result<PaneSnapshot> {
    for _ in 0..3 {
        let server_before = crate::tmux::service::read_server_identity(client, target).await?;
        let before = read_pane_info(client, target, pane_id).await?;
        let rows = capture_visible(client, target, pane_id).await?;
        let after = read_pane_info(client, target, pane_id).await?;
        let server_after = crate::tmux::service::read_server_identity(client, target).await?;
        if before.id == pane_id
            && after.id == pane_id
            && server_before == server_after
            && same_snapshot_identity(&before, &after)
        {
            let mut content_rows = rows;
            while content_rows.last().is_some_and(|line| line.is_empty()) {
                content_rows.pop();
            }
            let limited = limit_lines(content_rows, max_lines, None);
            let id = after.id.clone();
            return Ok(PaneSnapshot {
                pane_id: id.clone(),
                info: after,
                content: limited.lines.join("\n"),
                content_truncated: limited.truncated,
                content_truncated_lines: limited.truncated_lines,
            });
        }
    }
    Err(TmuxMcpError::SnapshotUnstable(format!(
        "pane {pane_id} identity, geometry, process, or server identity changed across snapshot retries"
    )))
}
