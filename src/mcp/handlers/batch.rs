use serde_json::{json, Value};

use crate::error::{Result, TmuxMcpError};
use crate::mcp::handlers::{arg_opt_str, invalid, ok_value, ToolRuntime};
use crate::mcp::registry::find_spec;
use crate::mcp::tool_result::{limit_tool_result, CallToolResult};
use crate::mcp::toolset::Toolset;
use crate::tmux::models::{ToolCallBatchResult, ToolCallOperationResult};

const MAX_BATCH_OPERATIONS: usize = 1000;

fn serialize_len(result: &ToolCallBatchResult) -> usize {
    serde_json::to_vec(result)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
}

fn result_is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

fn result_error_text(result: &CallToolResult) -> Option<String> {
    let text: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    if !text.is_empty() {
        Some(text.join("\n"))
    } else if result_is_error(result) {
        Some("Tool call returned an error result.".to_string())
    } else {
        None
    }
}

pub async fn handle_batch(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let operations = args
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("operations", "must be an array"))?;
    if operations.is_empty() {
        return Err(invalid("operations", "must not be empty"));
    }
    if operations.len() > MAX_BATCH_OPERATIONS {
        return Err(invalid(
            "operations",
            &format!("must contain at most {MAX_BATCH_OPERATIONS} entries"),
        ));
    }
    let on_error = arg_opt_str(args, "onError")?.unwrap_or_else(|| "stop".to_string());
    if on_error != "stop" && on_error != "continue" {
        return Err(invalid("onError", "must be 'stop' or 'continue'"));
    }

    let mut parsed: Vec<(String, Value)> = Vec::with_capacity(operations.len());
    for operation in operations {
        let tool = operation
            .get("tool")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid("operations", "each operation requires a string tool"))?
            .to_string();
        let arguments = match operation.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(Value::Object(_)) => operation
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({})),
            Some(_) => {
                return Err(invalid(
                    "operations",
                    "each operation arguments field must be an object",
                ))
            }
        };
        parsed.push((tool, arguments));
    }

    let mut results: Vec<ToolCallOperationResult> = Vec::with_capacity(parsed.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut stopped_at: Option<usize> = None;

    for (index, (tool, arguments)) in parsed.into_iter().enumerate() {
        let rejection: Option<String> = if tool == "call-read-tools-batch" {
            Some("Batch tools cannot call batch tools recursively.".to_string())
        } else {
            match find_spec(&tool) {
                None => Some(format!("Unknown tool: {tool}")),
                Some(spec) => {
                    if !runtime.config.is_tool_enabled(spec.name, spec.toolset) {
                        Some(format!("Tool '{tool}' is not enabled."))
                    } else if spec.toolset != Toolset::Inspect {
                        Some(format!(
                            "Tool '{tool}' is not an inspect tool, so it cannot run in a read batch. Call it directly."
                        ))
                    } else if tool == "wait-for-text" || tool == "wait-for-channel" {
                        Some(format!(
                            "Tool '{tool}' enforces its own wait ceiling and cannot be batched; call it directly."
                        ))
                    } else {
                        None
                    }
                }
            }
        };

        if let Some(message) = rejection {
            failed += 1;
            results.push(ToolCallOperationResult {
                index,
                tool,
                success: false,
                error: Some(message),
                content: vec![],
                structured_content: None,
            });
            if on_error == "stop" {
                stopped_at = Some(index);
                break;
            }
            continue;
        }

        match Box::pin(super::dispatch(runtime, &tool, &arguments)).await {
            Ok(call_result) => {
                let call_result = limit_tool_result(call_result, runtime.config.max_response_bytes);
                let error = result_error_text(&call_result);
                let success = !result_is_error(&call_result);
                if success {
                    succeeded += 1;
                } else {
                    failed += 1;
                }
                results.push(ToolCallOperationResult {
                    index,
                    tool,
                    success,
                    error: if success { None } else { error },
                    content: call_result.content,
                    structured_content: call_result.structured_content,
                });
                if !success && on_error == "stop" {
                    stopped_at = Some(index);
                    break;
                }
            }
            Err(err) => {
                failed += 1;
                results.push(ToolCallOperationResult {
                    index,
                    tool,
                    success: false,
                    error: Some(err.to_string()),
                    content: vec![],
                    structured_content: None,
                });
                if on_error == "stop" {
                    stopped_at = Some(index);
                    break;
                }
            }
        }
    }

    let mut batch = ToolCallBatchResult {
        results,
        succeeded,
        failed,
        stopped_at,
        response_truncated: false,
        response_truncated_bytes: 0,
    };

    let max_bytes = runtime.config.max_response_bytes;
    if serialize_len(&batch) > max_bytes {
        batch.response_truncated = true;
        for index in 0..batch.results.len() {
            if batch.results[index].content.is_empty()
                && batch.results[index].structured_content.is_none()
            {
                continue;
            }
            let before = serialize_len(&batch);
            batch.results[index].content = vec![json!({
                "type": "text",
                "text": "[... batch truncated nested content ...]"
            })];
            batch.results[index].structured_content = None;
            let after = serialize_len(&batch);
            batch.response_truncated_bytes += before.saturating_sub(after);
            if after <= max_bytes {
                break;
            }
        }
    }

    let _ = TmuxMcpError::InvalidParameter(String::new());
    ok_value(batch)
}
