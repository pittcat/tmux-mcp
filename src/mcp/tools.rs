use axum::extract::{Path, State};
use axum::response::Json as AxumJson;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{Result, TmuxMcpError};
use crate::mcp::handlers::{dispatch, ToolRuntime};
use crate::mcp::registry::{find_spec, tool_specs};
use crate::mcp::tool_result::limit_tool_result;
use crate::transport::http::TransportState;

#[derive(Debug, Deserialize)]
pub struct CallToolRequest {
    #[serde(flatten)]
    pub params: Value,
}

pub async fn list_tools(State(state): State<TransportState>) -> AxumJson<Value> {
    let tools: Vec<Value> = tool_specs()
        .into_iter()
        .filter(|spec| state.config.is_tool_enabled(spec.name, spec.toolset))
        .map(|spec| spec.to_json())
        .collect();
    AxumJson(json!({ "tools": tools }))
}

pub async fn call_tool(
    Path(name): Path<String>,
    State(state): State<TransportState>,
    AxumJson(req): AxumJson<CallToolRequest>,
) -> Result<AxumJson<Value>> {
    let Some(spec) = find_spec(&name) else {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "Unknown tool: {name}"
        )));
    };
    if !state.config.is_tool_enabled(spec.name, spec.toolset) {
        return Err(TmuxMcpError::InvalidParameter(format!(
            "Tool not enabled: {name}"
        )));
    }
    let runtime = ToolRuntime::new(
        state.command_registry.clone(),
        state.config.clone(),
        state.caller.clone(),
    );
    let result = dispatch(&runtime, &name, &req.params).await?;
    let limited = limit_tool_result(result, state.config.max_response_bytes);
    Ok(AxumJson(serde_json::to_value(limited)?))
}
