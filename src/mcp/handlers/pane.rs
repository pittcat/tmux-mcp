use regex::Regex;
use serde_json::{json, Value};

use crate::error::Result;
use crate::mcp::handlers::{
    arg_bool, arg_environment, arg_f64, arg_i64, arg_opt_nonempty, arg_opt_str, arg_required_str,
    arg_start_directory, arg_u64, invalid, ok_value, resolve_pane, TargetArgs, ToolRuntime,
};
use crate::mcp::tool_result::CallToolResult;
use crate::tmux::capture_since::{capture_since_for_pane, decode_cursor};
use crate::tmux::command;
use crate::tmux::history::prepare_spawn_environment;
use crate::tmux::models::{PaneContentMatch, SearchPanesResult};
use crate::tmux::pane_state::{parse_capture_output, read_pane_info, read_pane_snapshot};
use crate::tmux::service;
use crate::tmux::wait::{wait_for_channel, wait_for_text};

fn nullable_limit(args: &Value, key: &str, default: Option<usize>) -> Result<Option<usize>> {
    match args.get(key) {
        None => Ok(default),
        Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let v = n
                .as_u64()
                .ok_or_else(|| invalid(key, "must be a positive integer or null"))?;
            if v == 0 {
                return Err(invalid(key, "must be positive or null"));
            }
            Ok(Some(v as usize))
        }
        Some(Value::String(s)) => {
            let v = s
                .trim()
                .parse::<usize>()
                .map_err(|_| invalid(key, "must be a positive integer or null"))?;
            if v == 0 {
                return Err(invalid(key, "must be positive or null"));
            }
            Ok(Some(v))
        }
        Some(_) => Err(invalid(key, "must be a positive integer or null")),
    }
}

pub async fn handle_run_command(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let command_text = arg_required_str(args, "command")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let timeout = arg_f64(args, "timeoutSeconds")?.unwrap_or(30.0);
    let max_lines = match arg_u64(args, "maxLines")? {
        Some(0) => return Err(invalid("maxLines", "must be at least 1")),
        Some(v) => v as usize,
        None => 500,
    };
    let suppress = match args.get("suppressHistory") {
        None | Some(Value::Null) => runtime.config.suppress_history,
        Some(_) => arg_bool(args, "suppressHistory", runtime.config.suppress_history)?,
    };
    let result = command::run_command_sync(
        &runtime.client,
        &target,
        &pane_id,
        &command_text,
        timeout,
        max_lines,
        suppress,
        runtime.config.shell_type,
        runtime.config.wait_max_seconds,
    )
    .await?;
    ok_value(result)
}

pub async fn handle_snapshot_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let max_lines = nullable_limit(args, "maxLines", Some(500))?;
    let snapshot = read_pane_snapshot(&runtime.client, &target, &pane_id, max_lines).await?;
    ok_value(snapshot)
}

pub async fn handle_capture_since(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let cursor_raw = arg_opt_nonempty(args, "cursor")?;
    let cursor = match cursor_raw.as_deref() {
        Some(raw) => Some(decode_cursor(raw)?),
        None => None,
    };
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = if let Some(cursor) = &cursor {
        if !targs.has_any_pane_target() {
            cursor.pane_id.clone()
        } else {
            resolve_pane(runtime, &target, &targs).await?
        }
    } else {
        resolve_pane(runtime, &target, &targs).await?
    };
    let max_lines = nullable_limit(args, "maxLines", Some(500))?;
    let max_bytes = nullable_limit(args, "maxBytes", Some(128_000))?;
    let result = capture_since_for_pane(
        &runtime.client,
        &target,
        &pane_id,
        cursor.as_ref(),
        max_lines,
        max_bytes,
    )
    .await?;
    ok_value(result)
}

fn string_array(args: &Value, key: &str) -> Result<Vec<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Value::String(s) = item else {
                    return Err(invalid(key, "must be an array of strings"));
                };
                out.push(s.clone());
            }
            Ok(out)
        }
        Some(_) => Err(invalid(key, "must be an array of strings")),
    }
}

fn optional_patterns(args: &Value) -> Result<Option<Vec<String>>> {
    match args.get("patterns") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(_)) => Ok(Some(string_array(args, "patterns")?)),
        Some(_) => Err(invalid("patterns", "must be an array of strings or null")),
    }
}

pub async fn handle_wait_for_text(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let patterns = optional_patterns(args)?;
    let stop = string_array(args, "stop")?;
    let regex = arg_bool(args, "regex", false)?;
    let match_case = arg_bool(args, "matchCase", false)?;
    let timeout = arg_f64(args, "timeoutSeconds")?.unwrap_or(8.0);
    let interval = arg_f64(args, "intervalSeconds")?.unwrap_or(0.05);
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let result = wait_for_text(
        &runtime.client,
        &target,
        &pane_id,
        patterns,
        stop,
        regex,
        match_case,
        timeout,
        interval,
        runtime.config.wait_max_seconds,
    )
    .await?;
    ok_value(result)
}

pub async fn handle_wait_for_channel(
    runtime: &ToolRuntime,
    args: &Value,
) -> Result<CallToolResult> {
    let channel = arg_required_str(args, "channel")?;
    let timeout = arg_f64(args, "timeoutSeconds")?.unwrap_or(30.0);
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let result = wait_for_channel(
        &runtime.client,
        &target,
        &channel,
        timeout,
        runtime.config.wait_max_seconds,
    )
    .await?;
    ok_value(result)
}

pub async fn handle_send_keys(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let keys = match arg_opt_str(args, "keys")? {
        Some(value) => value,
        None => return Err(invalid("keys", "required string")),
    };
    let enter = arg_bool(args, "enter", true)?;
    let literal = arg_bool(args, "literal", false)?;
    let suppress_history = arg_bool(args, "suppressHistory", false)?;
    if keys.is_empty() && !enter {
        return Err(invalid("keys", "must be non-empty when enter is false"));
    }
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    service::send_keys_raw(
        &runtime.client,
        &target,
        &pane_id,
        &keys,
        enter,
        literal,
        suppress_history,
    )
    .await?;
    ok_value(json!({
        "pane_id": pane_id,
        "keys_sent": true,
        "enter": enter,
        "literal": literal,
        "suppress_history": suppress_history,
    }))
}

pub async fn handle_display_message(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let format_string = arg_required_str(args, "formatString")?;
    let allowed = Regex::new(r"#\{[A-Za-z_@][A-Za-z0-9_-]*\}").expect("valid regex");
    let remainder = allowed.replace_all(&format_string, "");
    if remainder.contains('#') {
        return Err(invalid(
            "formatString",
            "accepts literal text and '#{variable}' references only; modifiers, conditionals, and jobs are refused",
        ));
    }
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let value = runtime
        .client
        .run(
            &target,
            &["display-message", "-p", "-t", &pane_id, &format_string],
        )
        .await?;
    let value = crate::tmux::client::strip_one_eol(value);
    Ok(CallToolResult::ok_text(
        value.clone(),
        Some(json!({"pane_id": pane_id, "value": value})),
    ))
}

pub fn numeric_pane_sort_key(pane_id: &str) -> (u8, String) {
    let stripped = pane_id.trim_start_matches('%');
    if !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_digit()) {
        match stripped.parse::<u64>() {
            Ok(n) => (0, format!("{n:09}")),
            Err(_) => (1, pane_id.to_string()),
        }
    } else {
        (1, pane_id.to_string())
    }
}

pub async fn handle_search_panes(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let pattern = arg_required_str(args, "pattern")?;
    if pattern.len() > 1000 {
        return Err(invalid("pattern", "must be at most 1000 bytes"));
    }
    let use_regex = arg_bool(args, "regex", false)?;
    let match_case = arg_bool(args, "matchCase", false)?;
    let content_start = arg_i64(args, "contentStart")?;
    let content_end = arg_i64(args, "contentEnd")?;
    let max_per_pane = match arg_u64(args, "maxMatchedLinesPerPane")? {
        Some(0) => return Err(invalid("maxMatchedLinesPerPane", "must be at least 1")),
        Some(v) => v as usize,
        None => 50,
    };
    let limit = match args.get("limit") {
        None | Some(Value::Null) => {
            if args.get("limit").is_some() {
                None
            } else {
                Some(500)
            }
        }
        Some(Value::Number(n)) => {
            let v = n
                .as_u64()
                .ok_or_else(|| invalid("limit", "must be a non-negative integer or null"))?;
            Some(v as usize)
        }
        Some(Value::String(s)) => Some(
            s.trim()
                .parse::<usize>()
                .map_err(|_| invalid("limit", "must be a non-negative integer or null"))?,
        ),
        Some(_) => return Err(invalid("limit", "must be a non-negative integer or null")),
    };
    let offset = arg_u64(args, "offset")?.unwrap_or(0) as usize;

    let source = if use_regex {
        pattern.clone()
    } else {
        regex::escape(&pattern)
    };
    let re = regex::RegexBuilder::new(&source)
        .case_insensitive(!match_case)
        .build()
        .map_err(|err| invalid("pattern", &format!("Invalid regex pattern: {err}")))?;

    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let all_panes = service::list_panes(&runtime.client, &target, None).await?;
    let panes = if targs.has_session_target() {
        let session_id = super::resolve_session(
            runtime,
            &target,
            targs.session_id.as_deref(),
            targs.session_name.as_deref(),
        )
        .await?;
        let windows = service::list_windows(&runtime.client, &target, Some(&session_id)).await?;
        let ids: std::collections::HashSet<String> = windows.into_iter().map(|w| w.id).collect();
        all_panes
            .into_iter()
            .filter(|pane| ids.contains(&pane.window_id))
            .collect()
    } else {
        all_panes
    };
    let mut panes = panes;
    panes.sort_by_key(|pane| numeric_pane_sort_key(&pane.id));

    let mut matches: Vec<PaneContentMatch> = Vec::new();
    for pane in panes {
        let start_value = content_start.map(|v| v.to_string());
        let end_value = content_end.map(|v| v.to_string());
        let mut argv = vec!["capture-pane", "-p", "-J", "-N", "-t", pane.id.as_str()];
        if let Some(value) = start_value.as_deref() {
            argv.push("-S");
            argv.push(value);
        }
        if let Some(value) = end_value.as_deref() {
            argv.push("-E");
            argv.push(value);
        }
        let out = runtime.client.run(&target, &argv).await?;
        let lines = parse_capture_output(&out);
        let matched: Vec<String> = lines.into_iter().filter(|line| re.is_match(line)).collect();
        if matched.is_empty() {
            continue;
        }
        let limited = crate::limits::limit_lines(matched, Some(max_per_pane), None);
        matches.push(PaneContentMatch {
            pane_id: pane.id,
            matched_lines: limited.lines,
            matched_lines_truncated: limited.truncated,
        });
    }
    let total = matches.len();
    let sliced: Vec<PaneContentMatch> = matches
        .into_iter()
        .skip(offset)
        .take(limit.unwrap_or(usize::MAX))
        .collect();
    let truncated = offset + sliced.len() < total;
    let result = SearchPanesResult {
        truncated_panes: total.saturating_sub(offset + sliced.len()),
        matches: sliced,
        total_panes_matched: total,
        truncated,
        offset,
        limit,
    };
    ok_value(result)
}

pub async fn handle_get_pane_info(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let info = read_pane_info(&runtime.client, &target, &pane_id).await?;
    ok_value(json!({"pane": info}))
}

pub async fn handle_resize_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let direction = arg_opt_nonempty(args, "direction")?;
    let adjustment = arg_i64(args, "adjustment")?;
    let width = arg_u64(args, "width")?;
    let height = arg_u64(args, "height")?;
    match direction.as_deref() {
        Some("left" | "right" | "up" | "down") => {
            if width.is_some() || height.is_some() {
                return Err(invalid(
                    "direction",
                    "cannot be combined with width or height",
                ));
            }
        }
        Some(_) => return Err(invalid("direction", "must be left, right, up, or down")),
        None => {
            if adjustment.is_some() {
                return Err(invalid("adjustment", "requires direction"));
            }
            if width.is_none() && height.is_none() {
                return Err(invalid("width", "or height is required without direction"));
            }
        }
    }
    let adjustment = if direction.is_some() {
        Some(adjustment.unwrap_or(1))
    } else {
        None
    };
    if adjustment == Some(0) {
        return Err(invalid("adjustment", "must be non-zero"));
    }
    service::resize_pane(
        &runtime.client,
        &target,
        &pane_id,
        direction.as_deref(),
        adjustment,
        width.map(|v| v as u32),
        height.map(|v| v as u32),
    )
    .await?;
    ok_value(json!({"pane_id": pane_id}))
}

pub async fn handle_clear_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    service::clear_pane(&runtime.client, &target, &pane_id).await?;
    ok_value(json!({"pane_id": pane_id, "cleared": true}))
}

pub async fn handle_respawn_pane(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let kill = arg_bool(args, "kill", false)?;
    let command_text = arg_opt_nonempty(args, "command")?;
    let start_directory = arg_start_directory(args)?;
    let environment = arg_environment(args)?;
    let suppress = arg_bool(args, "suppressPersistentHistory", false)?;
    let environment = prepare_spawn_environment(environment, suppress)?;
    service::respawn_pane(
        &runtime.client,
        &target,
        &pane_id,
        kill,
        command_text.as_deref(),
        start_directory.as_deref(),
        environment.as_ref(),
    )
    .await?;
    ok_value(json!({"pane_id": pane_id, "respawned": true}))
}
