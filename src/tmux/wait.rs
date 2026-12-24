use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};

use crate::error::{Result, TmuxMcpError};
use crate::limits::limit_lines;
use crate::tmux::client::strip_one_eol;
use crate::tmux::client::{TmuxClient, TmuxRunError, TmuxTarget};
use crate::tmux::models::{WaitForChannelResult, WaitForTextResult};
use crate::tmux::pane_state::parse_capture_output;
use crate::tmux::pane_state::{
    ensure_pane_alive, pane_state_format, parse_pane_state, HISTORY_LIMIT_VAR,
};
use crate::tmux::parser;

const TAIL_MAX_LINES: usize = 20;
const TAIL_MAX_BYTES: usize = 2000;

async fn bounded_run(
    client: &TmuxClient,
    target: &TmuxTarget,
    args: &[&str],
    deadline: Instant,
) -> Result<String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "tmux {} did not return before the wait deadline",
            args.first().copied().unwrap_or("")
        )));
    }
    let budget = remaining
        .min(Duration::from_secs(5))
        .max(Duration::from_millis(250));
    match client.run_bounded(target, args, budget).await {
        Ok(value) => Ok(value),
        Err(TmuxRunError::Timeout) => Err(TmuxMcpError::InvalidParameter(format!(
            "tmux {} did not return within {:.2}s; the tmux server is unresponsive",
            args.first().copied().unwrap_or(""),
            budget.as_secs_f64()
        ))),
        Err(TmuxRunError::Tmux(err)) => Err(err),
    }
}

async fn bounded_state(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    deadline: Instant,
) -> Result<crate::tmux::models::PaneState> {
    let sep = parser::new_boundary();
    let format = pane_state_format(&sep);
    let raw = bounded_run(
        client,
        target,
        &["display-message", "-p", "-t", pane_id, &format],
        deadline,
    )
    .await?;
    parse_pane_state(&raw, &sep)
}

async fn bounded_history_limit(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    deadline: Instant,
) -> Result<i64> {
    let raw = bounded_run(
        client,
        target,
        &["display-message", "-p", "-t", pane_id, HISTORY_LIMIT_VAR],
        deadline,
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

async fn bounded_capture(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    start: i64,
    deadline: Instant,
) -> Result<Vec<String>> {
    let start_value = start.to_string();
    let raw = bounded_run(
        client,
        target,
        &[
            "capture-pane",
            "-p",
            "-J",
            "-N",
            "-t",
            pane_id,
            "-S",
            &start_value,
        ],
        deadline,
    )
    .await?;
    Ok(parse_capture_output(&raw))
}

fn compile_patterns(
    values: &[String],
    label: &str,
    regex: bool,
    match_case: bool,
) -> Result<Vec<Regex>> {
    let mut compiled = Vec::with_capacity(values.len());
    for value in values {
        if value.is_empty() {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "{label}: pattern must be a non-empty string"
            )));
        }
        let source = if regex {
            value.clone()
        } else {
            regex::escape(value)
        };
        match RegexBuilder::new(&source)
            .case_insensitive(!match_case)
            .build()
        {
            Ok(re) => compiled.push(re),
            Err(err) => {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "Invalid regex pattern: {err}"
                )));
            }
        }
    }
    Ok(compiled)
}

fn first_match(patterns: &[Regex], lines: &[String]) -> Option<(usize, Vec<String>)> {
    for (index, pattern) in patterns.iter().enumerate() {
        let hits: Vec<String> = lines
            .iter()
            .filter(|line| pattern.is_match(line))
            .cloned()
            .collect();
        if !hits.is_empty() {
            return Some((index, hits));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub async fn wait_for_text(
    client: &TmuxClient,
    target: &TmuxTarget,
    pane_id: &str,
    patterns: Option<Vec<String>>,
    stop: Vec<String>,
    regex: bool,
    match_case: bool,
    timeout: f64,
    interval: f64,
    wait_ceiling: f64,
) -> Result<WaitForTextResult> {
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err(TmuxMcpError::InvalidParameter(
            "timeoutSeconds: must be positive".to_string(),
        ));
    }
    if !interval.is_finite() || interval < 0.01 {
        return Err(TmuxMcpError::InvalidParameter(
            "intervalSeconds: must be at least 0.01".to_string(),
        ));
    }
    if patterns.as_ref().is_some_and(Vec::is_empty) {
        return Err(TmuxMcpError::InvalidParameter(
            "patterns: must be a non-empty list, or null to wait for any new output".to_string(),
        ));
    }
    let effective_timeout = timeout.min(wait_ceiling);
    let pattern_list = patterns.clone().unwrap_or_default();
    let compiled_patterns = compile_patterns(&pattern_list, "patterns", regex, match_case)?;
    let compiled_stop = compile_patterns(&stop, "stop", regex, match_case)?;

    let started = Instant::now();
    let deadline = started + Duration::from_secs_f64(effective_timeout);

    let entry_deadline = Instant::now() + Duration::from_secs(10);
    let entry = bounded_state(client, target, pane_id, entry_deadline).await?;
    ensure_pane_alive(&entry, pane_id, &entry.pane_pid)?;
    let baseline_abs = entry.history_size + entry.cursor_y;
    let baseline_pid = entry.pane_pid.clone();
    let _baseline_hlimit = bounded_history_limit(client, target, pane_id, entry_deadline).await?;
    let entry_rows =
        bounded_capture(client, target, pane_id, entry.cursor_y, entry_deadline).await?;
    let entry_set: std::collections::HashSet<String> = entry_rows.into_iter().collect();
    let visible_rows = bounded_capture(client, target, pane_id, 0, entry_deadline).await?;
    let stale_at_entry = first_match(&compiled_patterns, &visible_rows).is_some();

    let mut matched_lines: Vec<String> = Vec::new();
    let mut outcome = "timeout";
    let mut matched_index: Option<usize> = None;
    let mut saw_new_output = false;
    let mut saw_alternate_screen = entry.alternate_on;
    let mut last_rows: Vec<String> = Vec::new();

    loop {
        if Instant::now() >= deadline {
            break;
        }
        let state = match bounded_state(client, target, pane_id, deadline).await {
            Ok(state) => state,
            Err(err) if Instant::now() >= deadline => {
                let _ = err;
                break;
            }
            Err(err) => return Err(err),
        };
        ensure_pane_alive(&state, pane_id, &baseline_pid)?;
        if state.alternate_on {
            saw_alternate_screen = true;
        }
        if state.history_size < entry.history_size && state.pane_height <= entry.pane_height {
            return Err(TmuxMcpError::InvalidParameter(format!(
                "pane {pane_id} history shrank below entry baseline (history_size {} -> {}); baseline anchor lost — re-arm wait_for_text or use wait_for_channel for deterministic synchronization",
                entry.history_size, state.history_size
            )));
        }
        let start_line = baseline_abs - state.history_size;
        let rows = if start_line >= state.pane_height || Instant::now() >= deadline {
            Vec::new()
        } else {
            match bounded_capture(client, target, pane_id, start_line, deadline).await {
                Ok(rows) => rows,
                Err(err) if Instant::now() >= deadline => {
                    let _ = err;
                    break;
                }
                Err(err) => return Err(err),
            }
        };
        last_rows = rows.clone();
        let new_lines: Vec<String> = rows
            .into_iter()
            .filter(|line| !entry_set.contains(line))
            .collect();
        if !new_lines.is_empty() {
            saw_new_output = true;
        }
        if state.alternate_on {
            if Instant::now() >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(remaining.min(Duration::from_secs_f64(interval))).await;
            continue;
        }
        let stop_hit = first_match(&compiled_stop, &new_lines);
        let pattern_hit = first_match(&compiled_patterns, &new_lines);
        if let Some((index, lines)) = stop_hit {
            matched_index = Some(index);
            matched_lines = lines;
            outcome = "stopped";
            break;
        }
        if let Some((index, lines)) = pattern_hit {
            matched_index = Some(index);
            matched_lines = lines;
            outcome = "matched";
            break;
        }
        if patterns.is_none() && !new_lines.is_empty() {
            matched_lines = new_lines;
            outcome = "any_output";
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(remaining.min(Duration::from_secs_f64(interval))).await;
    }

    let mut found = outcome == "matched" || outcome == "any_output";
    if outcome == "timeout" && saw_alternate_screen {
        outcome = "alternate_screen";
        found = false;
    }
    let limited_tail = limit_lines(last_rows, Some(TAIL_MAX_LINES), Some(TAIL_MAX_BYTES));
    let limited_matches = limit_lines(matched_lines, Some(TAIL_MAX_LINES), Some(TAIL_MAX_BYTES));
    Ok(WaitForTextResult {
        pane_id: pane_id.to_string(),
        found,
        outcome: outcome.to_string(),
        matched_index,
        matched_lines: limited_matches.lines,
        saw_new_output,
        matched_at_entry: stale_at_entry && !found,
        alternate_screen: saw_alternate_screen,
        tail: limited_tail.lines,
        elapsed_seconds: (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        effective_timeout,
    })
}

pub async fn wait_for_channel(
    client: &TmuxClient,
    target: &TmuxTarget,
    channel: &str,
    timeout: f64,
    wait_ceiling: f64,
) -> Result<WaitForChannelResult> {
    if channel.is_empty() || channel.len() > 128 {
        return Err(TmuxMcpError::InvalidParameter(
            "channel: must be 1 to 128 bytes".to_string(),
        ));
    }
    if channel.chars().any(|c| c.is_control()) {
        return Err(TmuxMcpError::InvalidParameter(
            "channel: must not contain control characters".to_string(),
        ));
    }
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err(TmuxMcpError::InvalidParameter(
            "timeoutSeconds: must be positive".to_string(),
        ));
    }
    let effective_timeout = timeout.min(wait_ceiling);
    let started = Instant::now();
    let result = client
        .run_bounded(
            target,
            &["wait-for", channel],
            Duration::from_secs_f64(effective_timeout),
        )
        .await;
    let elapsed = started.elapsed().as_secs_f64();
    match result {
        Ok(_) => Ok(WaitForChannelResult {
            channel: channel.to_string(),
            signalled: true,
            timed_out: false,
            effective_timeout,
            elapsed_seconds: elapsed,
        }),
        Err(TmuxRunError::Timeout) => Ok(WaitForChannelResult {
            channel: channel.to_string(),
            signalled: false,
            timed_out: true,
            effective_timeout,
            elapsed_seconds: elapsed,
        }),
        Err(TmuxRunError::Tmux(err)) => Err(err),
    }
}
