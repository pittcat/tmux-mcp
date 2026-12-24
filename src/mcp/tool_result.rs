use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::TmuxMcpError;
use crate::limits::tail_truncate_text;

#[derive(Clone, Debug, Serialize)]
pub struct CallToolResult {
    pub content: Vec<Value>,
    #[serde(rename = "structuredContent", skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(rename = "isError", skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl CallToolResult {
    pub fn ok_text(text: impl Into<String>, structured: Option<Value>) -> Self {
        Self {
            content: vec![json!({"type": "text", "text": text.into()})],
            structured_content: structured,
            is_error: None,
            meta: None,
        }
    }

    pub fn ok_json(structured: Value) -> Self {
        let text = serde_json::to_string_pretty(&structured).unwrap_or_default();
        Self::ok_text(text, Some(structured))
    }

    pub fn error(err: &TmuxMcpError) -> Self {
        let mut meta = serde_json::Map::new();
        meta.insert("tmuxMcp/errorType".to_string(), json!(error_type(err)));
        meta.insert("expected".to_string(), json!(error_expected(err)));
        if let Some(suggestion) = error_suggestion(err) {
            meta.insert("suggestion".to_string(), json!(suggestion));
        } else if let TmuxMcpError::TmuxFormatError { suggestion, .. } = err {
            meta.insert("suggestion".to_string(), json!(suggestion));
        }
        if matches!(err, TmuxMcpError::WriteOutcomeUnknown(_)) {
            meta.insert("writeOutcome".to_string(), json!("unknown"));
            meta.insert("retrySafe".to_string(), json!(false));
        }
        if let TmuxMcpError::TmuxFormatError {
            operation,
            line,
            expected_fields,
            actual_fields,
            ..
        } = err
        {
            meta.insert("operation".to_string(), json!(operation));
            meta.insert("line".to_string(), json!(line));
            meta.insert("expectedFields".to_string(), json!(expected_fields));
            meta.insert("actualFields".to_string(), json!(actual_fields));
        }
        if matches!(err, TmuxMcpError::WriteOutcomeUnknown(_)) {
            meta.insert("writeOutcome".to_string(), json!("unknown"));
            meta.insert("retrySafe".to_string(), json!(false));
        }
        Self {
            content: vec![json!({"type": "text", "text": err.to_string()})],
            structured_content: None,
            is_error: Some(true),
            meta: Some(Value::Object(meta)),
        }
    }
}

pub fn error_type(err: &TmuxMcpError) -> &'static str {
    match err {
        TmuxMcpError::TmuxError(_) => "tmux_error",
        TmuxMcpError::TmuxTimeout(_) => "tmux_timeout",
        TmuxMcpError::TmuxNotAvailable => "tmux_not_available",
        TmuxMcpError::SessionNotFound(_) => "session_not_found",
        TmuxMcpError::WindowNotFound(_) => "window_not_found",
        TmuxMcpError::PaneNotFound(_) => "pane_not_found",
        TmuxMcpError::CommandNotFound(_) => "command_not_found",
        TmuxMcpError::InvalidParameter(_) => "invalid_parameter",
        TmuxMcpError::CommandExecutionError(_) => "command_execution_error",
        TmuxMcpError::InternalError(_) => "internal_error",
        TmuxMcpError::SerializationError(_) => "serialization_error",
        TmuxMcpError::TmuxFormatError { .. } => "tmux_format_error",
        TmuxMcpError::SnapshotUnstable(_) => "snapshot_unstable",
        TmuxMcpError::TargetConflict(_) => "target_conflict",
        TmuxMcpError::WriteOutcomeUnknown(_) => "write_outcome_unknown",
    }
}

pub fn error_expected(err: &TmuxMcpError) -> bool {
    matches!(
        err,
        TmuxMcpError::SnapshotUnstable(_)
            | TmuxMcpError::TargetConflict(_)
            | TmuxMcpError::SessionNotFound(_)
            | TmuxMcpError::WindowNotFound(_)
            | TmuxMcpError::PaneNotFound(_)
            | TmuxMcpError::CommandNotFound(_)
            | TmuxMcpError::InvalidParameter(_)
            | TmuxMcpError::TmuxTimeout(_)
    )
}

pub fn error_suggestion(err: &TmuxMcpError) -> Option<String> {
    match err {
        TmuxMcpError::SessionNotFound(_) => {
            Some("Call list-sessions to discover valid session IDs.".to_string())
        }
        TmuxMcpError::WindowNotFound(_) => {
            Some("Call list-windows with a valid sessionId.".to_string())
        }
        TmuxMcpError::PaneNotFound(_) => Some("Call list-panes with a valid windowId.".to_string()),
        TmuxMcpError::CommandNotFound(_) => {
            Some("Call execute-command or run-command to start a command.".to_string())
        }
        TmuxMcpError::SnapshotUnstable(_) => {
            Some("Retry snapshot-pane after pane output and resizing settle.".to_string())
        }
        TmuxMcpError::TargetConflict(_) => Some(
            "Re-read list-servers/list-sessions/list-windows/list-panes on one explicit socketPath and pass consistent IDs."
                .to_string(),
        ),
        TmuxMcpError::WriteOutcomeUnknown(_) => Some(
            "Do not repeat the write automatically. Inspect the target socket with list-sessions/list-windows/list-panes to confirm whether it committed."
                .to_string(),
        ),
        _ => None,
    }
}

fn sha_prefix(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(8);
    for byte in digest.iter().take(4) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn redact_args(args: &Value) -> String {
    let sensitive = [
        "command",
        "keys",
        "text",
        "formatString",
        "data",
        "value",
        "environment",
    ];
    let Some(map) = args.as_object() else {
        let serialized = serde_json::to_vec(args).unwrap_or_default();
        return json!({"len": serialized.len(), "sha256": sha_prefix(&serialized)}).to_string();
    };
    let mut summary = serde_json::Map::new();
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    for key in keys {
        let value = &map[key];
        let rendered = match value {
            Value::Bool(b) => json!(b),
            Value::Number(n) => json!(n),
            Value::String(s) => {
                if !sensitive.contains(&key.as_str()) && s.len() <= 64 {
                    json!(s)
                } else {
                    json!({"len": s.len(), "sha256": sha_prefix(s.as_bytes())})
                }
            }
            other => {
                let serialized = serde_json::to_vec(other).unwrap_or_default();
                json!({"len": serialized.len(), "sha256": sha_prefix(&serialized)})
            }
        };
        summary.insert(key.clone(), rendered);
    }
    Value::Object(summary).to_string()
}

fn serialized_len(result: &CallToolResult) -> usize {
    serde_json::to_vec(result)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
}

pub fn limit_tool_result(mut result: CallToolResult, max_bytes: usize) -> CallToolResult {
    if max_bytes == 0 || serialized_len(&result) <= max_bytes {
        return result;
    }

    let source_text = result
        .content
        .iter()
        .find_map(|block| block.get("text").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            result
                .structured_content
                .as_ref()
                .and_then(|value| serde_json::to_string_pretty(value).ok())
        })
        .unwrap_or_default();

    let headline = format!("[truncated: response exceeded {max_bytes} bytes; kept tail]\n");
    result.structured_content = None;

    let mut budget = max_bytes;
    let mut limited = loop {
        let tail = tail_truncate_text(&source_text, budget);
        let text = format!("{headline}{tail}");
        let candidate = CallToolResult {
            content: vec![json!({"type": "text", "text": text})],
            structured_content: None,
            is_error: result.is_error,
            meta: result.meta.clone(),
        };
        if serialized_len(&candidate) <= max_bytes || budget == 0 {
            break candidate;
        }
        let size = serialized_len(&candidate);
        let over = size.saturating_sub(max_bytes);
        budget = budget.saturating_sub(over.max(1));
        if budget > 0 {
            budget = budget.saturating_sub(tail.len().min(1));
        }
        if budget == 0 {
            let candidate = CallToolResult {
                content: vec![json!({"type": "text", "text": headline.clone()})],
                structured_content: None,
                is_error: result.is_error,
                meta: result.meta.clone(),
            };
            break candidate;
        }
    };
    if serialized_len(&limited) > max_bytes {
        limited.content = vec![json!({"type": "text", "text": ""})];
    }
    limited
}
