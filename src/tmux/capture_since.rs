use std::time::Instant;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::tmux::client::{TmuxClient, TmuxTarget};
use crate::tmux::models::CaptureSinceResult;
use crate::tmux::pane_state::{
    capture_rows, capture_visible, ensure_pane_alive, line_hash, read_history_limit,
    read_pane_state,
};

const CURSOR_PREFIX: &str = "capture-since-v2:";
const STABLE_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureCursor {
    pub version: u32,
    pub socket_path: String,
    pub server_pid: u32,
    pub server_start_time: u64,
    pub pane_id: String,
    pub pane_pid: String,
    pub history_size: i64,
    pub pane_height: i64,
    pub anchor_abs: i64,
    pub anchor_hash: Option<String>,
    pub below_hashes: Vec<String>,
}

fn invalid_cursor(reason: &str) -> TmuxMcpError {
    TmuxMcpError::InvalidParameter(format!("invalid capture-since cursor: {reason}"))
}

pub fn decode_cursor(cursor: &str) -> Result<CaptureCursor> {
    if cursor.starts_with("capture-since-v1:") {
        return Err(invalid_cursor(
            "capture-since-v1 cursor is obsolete; re-capture without cursor to obtain a server-bound v2 cursor",
        ));
    }
    let encoded = cursor.strip_prefix(CURSOR_PREFIX).ok_or_else(|| {
        invalid_cursor(
            "unsupported cursor format (expected capture-since-v2); re-capture without cursor",
        )
    })?;
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| invalid_cursor("could not decode payload"))?;
    let value: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| invalid_cursor("could not decode payload"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| invalid_cursor("payload is not an object"))?;
    let version = obj
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if version != 2 {
        return Err(invalid_cursor(
            "unsupported cursor version; re-capture without cursor",
        ));
    }
    let get_str = |key: &str| -> Result<String> {
        obj.get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .ok_or_else(|| invalid_cursor(&format!("missing or invalid {key}")))
    };
    let get_int = |key: &str| -> Result<i64> {
        obj.get(key)
            .and_then(serde_json::Value::as_i64)
            .filter(|v| *v >= 0)
            .ok_or_else(|| invalid_cursor(&format!("missing or invalid {key}")))
    };
    let anchor_hash = match obj.get("anchor_hash") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Err(invalid_cursor("missing or invalid anchor_hash")),
    };
    let below_hashes = obj
        .get("below_hashes")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .map(|v| v.as_str().map(str::to_string))
                .collect::<Option<Vec<String>>>()
        })
        .ok_or_else(|| invalid_cursor("missing or invalid below_hashes"))?;
    let server_pid = get_int("server_pid")?;
    let server_start_time = get_int("server_start_time")?;
    if server_pid <= 0 || server_start_time <= 0 {
        return Err(invalid_cursor("invalid server identity"));
    }
    Ok(CaptureCursor {
        version: 2,
        socket_path: get_str("socket_path")?,
        server_pid: server_pid as u32,
        server_start_time: server_start_time as u64,
        pane_id: get_str("pane_id")?,
        pane_pid: get_str("pane_pid")?,
        history_size: get_int("history_size")?,
        pane_height: get_int("pane_height")?,
        anchor_abs: get_int("anchor_abs")?,
        anchor_hash,
        below_hashes,
    })
}

pub fn encode_cursor(cursor: &CaptureCursor) -> String {
    let json = serde_json::to_vec(cursor).unwrap_or_default();
    format!("{CURSOR_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
}

#[derive(Clone)]
struct PaneRead {
    state: crate::tmux::models::PaneState,
    cursor_rows: Vec<String>,
    lines: Vec<String>,
    lines_missed: bool,
}

async fn capture_all_rows(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
) -> Result<Vec<String>> {
    let out = client
        .run(
            target,
            &["capture-pane", "-p", "-J", "-N", "-t", pane_id, "-S", "-"],
        )
        .await?;
    Ok(crate::tmux::pane_state::parse_capture_output(&out))
}

async fn stable_visible(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    baseline_pid: Option<&str>,
) -> Result<PaneRead> {
    for _ in 0..STABLE_ATTEMPTS {
        let before = read_pane_state(client, target, pane_id).await?;
        if before.pane_dead {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "pane {pane_id} died during pane read"
            )));
        }
        let expected_pid = match baseline_pid {
            Some(pid) => {
                ensure_pane_alive(&before, pane_id, pid)?;
                pid
            }
            None => before.pane_pid.as_str(),
        };
        let lines = capture_visible(client, target, pane_id).await?;
        let cursor_rows =
            capture_rows(client, target, pane_id, Some(before.cursor_y), None).await?;
        let after = read_pane_state(client, target, pane_id).await?;
        ensure_pane_alive(&after, pane_id, expected_pid)?;
        if before == after {
            return Ok(PaneRead {
                state: after,
                cursor_rows,
                lines,
                lines_missed: false,
            });
        }
    }
    let state = read_pane_state(client, target, pane_id).await?;
    if let Some(pid) = baseline_pid {
        ensure_pane_alive(&state, pane_id, pid)?;
    } else if state.pane_dead {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "pane {pane_id} died during pane read"
        )));
    }
    let lines = capture_visible(client, target, pane_id).await?;
    let cursor_rows = capture_rows(client, target, pane_id, Some(state.cursor_y), None).await?;
    Ok(PaneRead {
        state,
        cursor_rows,
        lines,
        lines_missed: true,
    })
}

fn anchor_lost(cursor: &CaptureCursor, state: &crate::tmux::models::PaneState) -> bool {
    let bottom_abs = state.history_size + state.pane_height - 1;
    if cursor.anchor_abs > bottom_abs {
        return true;
    }
    if state.history_size == 0 && cursor.history_size > 0 {
        return true;
    }
    state.history_size < cursor.history_size && state.pane_height <= cursor.pane_height
}

fn trim_risk(cursor: &CaptureCursor, state: &crate::tmux::models::PaneState, limit: i64) -> bool {
    if limit <= 0 {
        return true;
    }
    let trim_batch = (limit / 10).max(1);
    let floor = limit - trim_batch;
    cursor.history_size >= floor || state.history_size >= floor
}

fn find_unique_match(rows: &[String], cursor: &CaptureCursor) -> Option<usize> {
    let anchor_hash = cursor.anchor_hash.as_ref()?;
    let fingerprint: Vec<&String> = std::iter::once(anchor_hash)
        .chain(cursor.below_hashes.iter())
        .collect();
    if rows.len() < fingerprint.len() {
        return None;
    }
    let mut found: Option<usize> = None;
    for index in 0..=rows.len() - fingerprint.len() {
        let matches = fingerprint
            .iter()
            .enumerate()
            .all(|(offset, expected)| line_hash(&rows[index + offset]) == **expected);
        if matches {
            if found.is_some() {
                return None;
            }
            found = Some(index);
        }
    }
    found
}

fn drop_seen_rows(rows: Vec<String>, cursor: &CaptureCursor) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut output = Vec::new();
    let mut rest: &[String] = &rows;
    let mut skip_first = false;
    if let Some(anchor_hash) = &cursor.anchor_hash {
        if line_hash(&rows[0]) == *anchor_hash {
            skip_first = true;
            rest = &rows[1..];
        }
    }
    if !skip_first {
        output.push(rows[0].clone());
        rest = &rows[1..];
    }
    let mut drop = 0usize;
    for (expected, line) in cursor.below_hashes.iter().zip(rest.iter()) {
        if line_hash(line) != *expected {
            break;
        }
        drop += 1;
    }
    output.extend(rest[drop..].iter().cloned());
    output
}

async fn read_delta(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    cursor: &CaptureCursor,
) -> Result<PaneRead> {
    let history_limit = read_history_limit(client, target, pane_id).await?;
    for _ in 0..STABLE_ATTEMPTS {
        let before = read_pane_state(client, target, pane_id).await?;
        ensure_pane_alive(&before, pane_id, &cursor.pane_pid)?;
        if anchor_lost(cursor, &before) {
            let mut read = stable_visible(client, target, pane_id, Some(&cursor.pane_pid)).await?;
            read.lines_missed = true;
            return Ok(read);
        }
        let risk = trim_risk(cursor, &before, history_limit);
        let start = cursor.anchor_abs - before.history_size;
        let rows = if risk {
            capture_all_rows(client, target, pane_id).await?
        } else if start >= before.pane_height {
            Vec::new()
        } else {
            capture_rows(client, target, pane_id, Some(start), None).await?
        };
        let cursor_rows =
            capture_rows(client, target, pane_id, Some(before.cursor_y), None).await?;
        let after = read_pane_state(client, target, pane_id).await?;
        ensure_pane_alive(&after, pane_id, &cursor.pane_pid)?;
        if before == after {
            let rows = if risk {
                match find_unique_match(&rows, cursor) {
                    Some(index) => rows[index..].to_vec(),
                    None => {
                        let mut read =
                            stable_visible(client, target, pane_id, Some(&cursor.pane_pid)).await?;
                        read.lines_missed = true;
                        return Ok(read);
                    }
                }
            } else {
                rows
            };
            return Ok(PaneRead {
                state: after,
                cursor_rows,
                lines: drop_seen_rows(rows, cursor),
                lines_missed: false,
            });
        }
    }
    let mut read = stable_visible(client, target, pane_id, Some(&cursor.pane_pid)).await?;
    read.lines_missed = true;
    Ok(read)
}

fn build_cursor(
    pane_id: &str,
    server: &(String, u32, u64, String),
    state: &crate::tmux::models::PaneState,
    cursor_rows: &[String],
) -> CaptureCursor {
    CaptureCursor {
        version: 2,
        socket_path: crate::tmux::client::canonical_or_raw(&server.0),
        server_pid: server.1,
        server_start_time: server.2,
        pane_id: pane_id.to_string(),
        pane_pid: state.pane_pid.clone(),
        history_size: state.history_size,
        pane_height: state.pane_height,
        anchor_abs: state.history_size + state.cursor_y,
        anchor_hash: cursor_rows.first().map(|line| line_hash(line)),
        below_hashes: cursor_rows
            .iter()
            .skip(1)
            .map(|line| line_hash(line))
            .collect(),
    }
}

pub async fn capture_since_for_pane(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    cursor: Option<&CaptureCursor>,
    max_lines: Option<usize>,
    max_bytes: Option<usize>,
) -> Result<CaptureSinceResult> {
    let start = Instant::now();
    let server = crate::tmux::service::read_server_identity(client, target).await?;
    let read = match cursor {
        None => stable_visible(client, target, pane_id, None).await?,
        Some(cursor) => {
            if cursor.socket_path != crate::tmux::client::canonical_or_raw(&server.0)
                || cursor.server_pid != server.1
                || cursor.server_start_time != server.2
            {
                return Err(invalid_cursor(
                    "server instance mismatch (server restarted or socket differs); re-capture without cursor",
                ));
            }
            if cursor.pane_id != pane_id {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "cursor pane {} does not match requested pane {pane_id}",
                    cursor.pane_id
                )));
            }
            read_delta(client, target, pane_id, cursor).await?
        }
    };
    let limited = limit_lines(read.lines, max_lines, max_bytes);
    let new_cursor = build_cursor(pane_id, &server, &read.state, &read.cursor_rows);
    Ok(CaptureSinceResult {
        pane_id: pane_id.to_string(),
        cursor: encode_cursor(&new_cursor),
        lines: limited.lines,
        elapsed_seconds: start.elapsed().as_secs_f64(),
        lines_missed: read.lines_missed,
        truncated: limited.truncated,
        truncated_lines: limited.truncated_lines,
        truncated_bytes: limited.truncated_bytes,
    })
}
