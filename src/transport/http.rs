//! HTTP Transport Layer for MCP

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_stream::{wrappers::IntervalStream, StreamExt};

use crate::config::Config;
use crate::error::TmuxMcpError;
use crate::mcp::handlers::{dispatch, ToolRuntime};
use crate::mcp::prompts;
use crate::mcp::registry::{find_spec, tool_specs};
use crate::mcp::resources;
use crate::mcp::tool_result::{limit_tool_result, redact_args, CallToolResult};
use crate::state::command_registry::CommandRegistry;
use crate::tmux::safety::CallerIdentity;

const SUPPORTED_PROTOCOL_VERSION: &str = "2025-03-26";
const PROTOCOL_VERSION_HEADER: &str = "MCP-Protocol-Version";
const BASE_INSTRUCTIONS: &str = "tmux MCP server for tmux sessions, windows, and panes. Prefer paneId (e.g. '%1') for targeting. Use run-command for authored shell commands that need exit status and output; use wait-for-text only for output you did not author; use capture-since for repeated observation/tailing; use snapshot-pane for content plus cursor/mode/scroll state. Read list-sessions/list-windows/list-panes before targeting when IDs are unknown. Tool errors return isError=true with agent-correctable guidance; fix the call rather than retrying blindly. Toolsets gate advertised tools, not tmux authority.";
const INSTRUCTIONS_MAX_BYTES: usize = 2048;

#[derive(Clone)]
pub struct TransportState {
    pub command_registry: Arc<CommandRegistry>,
    pub config: Arc<Config>,
    pub caller: CallerIdentity,
}

#[derive(Debug, Deserialize)]
pub struct JsonRpcMessage {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

const JSONRPC_VERSION: &str = "2.0";

pub async fn handle_json_rpc(
    State(state): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req = match serde_json::from_slice::<JsonRpcMessage>(&body) {
        Ok(req) => req,
        Err(error) => {
            return protocol_error_response(
                StatusCode::BAD_REQUEST,
                None,
                JsonRpcError {
                    code: -32700,
                    message: format!("Invalid JSON body: {error}"),
                    data: None,
                },
            );
        }
    };

    let id = req.id.clone();

    if req.jsonrpc != JSONRPC_VERSION {
        return protocol_error_response(
            StatusCode::BAD_REQUEST,
            id,
            JsonRpcError {
                code: -32600,
                message: "Invalid JSON-RPC version".to_string(),
                data: None,
            },
        );
    }

    if req.method != "initialize" {
        if let Err(message) = validate_protocol_version_header(&headers) {
            return protocol_error_response(
                StatusCode::BAD_REQUEST,
                id,
                JsonRpcError {
                    code: -32600,
                    message,
                    data: None,
                },
            );
        }
    }

    let result = match req.method.as_str() {
        "initialize" => handle_initialize(&state, &req.params),
        "notifications/initialized" => Ok(json!({})),
        "tools/list" => handle_tools_list(&state),
        "tools/call" => handle_tools_call(&state, req.params, id.as_ref()).await,
        "resources/list" => handle_resources_list(&state).await,
        "resources/read" => handle_resources_read(&state, req.params).await,
        "resources/templates/list" => Ok(resources::list_templates()),
        "prompts/list" => Ok(prompts::list_prompts()),
        "prompts/get" => handle_prompts_get(req.params),
        "ping" => Ok(json!({ "pong": true })),
        _ => Err(JsonRpcError {
            code: -32601,
            message: format!("Method not found: {}", req.method),
            data: None,
        }),
    };

    if let Some(id) = id {
        match result {
            Ok(result) => create_protocol_json_response(
                StatusCode::OK,
                JsonRpcResponse {
                    jsonrpc: JSONRPC_VERSION.to_string(),
                    id,
                    result: Some(result),
                    error: None,
                },
            ),
            Err(error) => create_protocol_json_response(
                StatusCode::OK,
                JsonRpcResponse {
                    jsonrpc: JSONRPC_VERSION.to_string(),
                    id,
                    result: None,
                    error: Some(error),
                },
            ),
        }
    } else {
        match result {
            Ok(_) => with_protocol_version_header((StatusCode::ACCEPTED, "").into_response()),
            Err(error) => protocol_error_response(StatusCode::BAD_REQUEST, None, error),
        }
    }
}

pub async fn handle_sse_stream() -> impl IntoResponse {
    let stream = IntervalStream::new(tokio::time::interval(Duration::from_secs(30)))
        .map(|_| Ok::<Event, Infallible>(Event::default().comment("keep-alive")));

    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    );

    with_protocol_version_header(sse.into_response())
}

pub async fn handle_auth_discovery() -> Response {
    with_protocol_version_header(
        (
            StatusCode::OK,
            Json(json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32601,
                    "message": "OAuth authentication is not supported by this server. This is a local tmux MCP server that does not require authentication."
                }
            })),
        )
            .into_response(),
    )
}

fn create_protocol_json_response(status: StatusCode, body: JsonRpcResponse) -> Response {
    with_protocol_version_header((status, Json(body)).into_response())
}

fn protocol_error_response(status: StatusCode, id: Option<Value>, error: JsonRpcError) -> Response {
    if let Some(id) = id {
        create_protocol_json_response(
            status,
            JsonRpcResponse {
                jsonrpc: JSONRPC_VERSION.to_string(),
                id,
                result: None,
                error: Some(error),
            },
        )
    } else {
        with_protocol_version_header(
            (
                status,
                Json(json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "error": error,
                })),
            )
                .into_response(),
        )
    }
}

fn with_protocol_version_header(mut response: Response) -> Response {
    response.headers_mut().insert(
        PROTOCOL_VERSION_HEADER,
        HeaderValue::from_static(SUPPORTED_PROTOCOL_VERSION),
    );
    response
}

fn validate_protocol_version_header(headers: &HeaderMap) -> Result<(), String> {
    let Some(value) = headers.get(PROTOCOL_VERSION_HEADER) else {
        return Ok(());
    };

    let value = value
        .to_str()
        .map_err(|_| format!("Invalid {PROTOCOL_VERSION_HEADER} header encoding"))?;

    if !is_valid_protocol_version(value) {
        return Err(format!("Invalid {PROTOCOL_VERSION_HEADER} header value"));
    }

    if value != SUPPORTED_PROTOCOL_VERSION {
        return Err(format!(
            "Unsupported {PROTOCOL_VERSION_HEADER} header value: {value}"
        ));
    }

    Ok(())
}

fn is_valid_protocol_version(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(idx, byte)| matches!(idx, 4 | 7) || byte.is_ascii_digit())
}

fn tmux_error_to_rpc(err: TmuxMcpError) -> JsonRpcError {
    JsonRpcError {
        code: -32000,
        message: err.to_string(),
        data: None,
    }
}

fn instructions_for(state: &TransportState) -> String {
    let mut instructions = BASE_INSTRUCTIONS.to_string();
    if let Some(pane_id) = &state.caller.pane_id {
        let extra = format!("\n\nAgent context: this MCP runs inside tmux pane {pane_id}.");
        if instructions.len() + extra.len() <= INSTRUCTIONS_MAX_BYTES {
            instructions.push_str(&extra);
        }
    }
    if instructions.len() > INSTRUCTIONS_MAX_BYTES {
        let mut end = INSTRUCTIONS_MAX_BYTES;
        while end > 0 && !instructions.is_char_boundary(end) {
            end -= 1;
        }
        instructions.truncate(end);
    }
    instructions
}

fn handle_initialize(state: &TransportState, params: &Value) -> Result<Value, JsonRpcError> {
    let negotiated_protocol_version = negotiate_protocol_version(params)?;

    Ok(json!({
        "protocolVersion": negotiated_protocol_version,
        "capabilities": {
            "tools": {},
            "resources": {},
            "prompts": {}
        },
        "enabledToolCount": tool_specs()
            .into_iter()
            .filter(|spec| state.config.is_tool_enabled(spec.name, spec.toolset))
            .count(),
        "serverInfo": {
            "name": "tmux-mcp-server",
            "version": "1.0.0"
        },
        "instructions": instructions_for(state)
    }))
}

fn negotiate_protocol_version(params: &Value) -> Result<&'static str, JsonRpcError> {
    let requested = params
        .get("protocolVersion")
        .and_then(|value| value.as_str())
        .unwrap_or(SUPPORTED_PROTOCOL_VERSION);

    if !is_valid_protocol_version(requested) {
        return Err(JsonRpcError {
            code: -32602,
            message: "Invalid protocolVersion".to_string(),
            data: None,
        });
    }

    if requested < SUPPORTED_PROTOCOL_VERSION {
        return Err(JsonRpcError {
            code: -32602,
            message: format!("Unsupported protocolVersion: {requested}"),
            data: None,
        });
    }

    Ok(SUPPORTED_PROTOCOL_VERSION)
}

fn handle_tools_list(state: &TransportState) -> Result<Value, JsonRpcError> {
    let tools: Vec<Value> = tool_specs()
        .into_iter()
        .filter(|spec| state.config.is_tool_enabled(spec.name, spec.toolset))
        .map(|spec| spec.to_json())
        .collect();
    Ok(json!({ "tools": tools }))
}

async fn handle_tools_call(
    state: &TransportState,
    params: Value,
    request_id: Option<&Value>,
) -> Result<Value, JsonRpcError> {
    let tool_name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| JsonRpcError {
            code: -32602,
            message: "Missing tool name".to_string(),
            data: None,
        })?;
    let tool_args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let spec = find_spec(tool_name).ok_or_else(|| JsonRpcError {
        code: -32601,
        message: format!("Unknown tool: {tool_name}"),
        data: None,
    })?;
    if !state.config.is_tool_enabled(spec.name, spec.toolset) {
        return Err(JsonRpcError {
            code: -32601,
            message: format!("Tool not enabled: {tool_name}"),
            data: None,
        });
    }

    let runtime = ToolRuntime::new(
        state.command_registry.clone(),
        state.config.clone(),
        state.caller.clone(),
    );
    let started = Instant::now();
    let args_summary = redact_args(&tool_args);
    let outcome = dispatch(&runtime, tool_name, &tool_args).await;
    let (result, is_error) = match outcome {
        Ok(result) => {
            let is_error = result.is_error == Some(true);
            (result, is_error)
        }
        Err(err) => (CallToolResult::error(&err), true),
    };
    let limited = limit_tool_result(result, state.config.max_response_bytes);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    tracing::info!(
        tool = %tool_name,
        request_id = ?request_id,
        elapsed_ms,
        is_error,
        args = %args_summary,
        "tool call"
    );
    serde_json::to_value(limited).map_err(|err| JsonRpcError {
        code: -32603,
        message: format!("Serialization error: {err}"),
        data: None,
    })
}

async fn handle_resources_list(state: &TransportState) -> Result<Value, JsonRpcError> {
    resources::list_resources(state)
        .await
        .map_err(tmux_error_to_rpc)
}

async fn handle_resources_read(
    state: &TransportState,
    params: Value,
) -> Result<Value, JsonRpcError> {
    let uri = params
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or_else(|| JsonRpcError {
            code: -32602,
            message: "Missing uri parameter".to_string(),
            data: None,
        })?;
    resources::read_resource(state, uri)
        .await
        .map_err(tmux_error_to_rpc)
}

fn handle_prompts_get(params: Value) -> Result<Value, JsonRpcError> {
    prompts::get_prompt(&params).map_err(|(code, message)| JsonRpcError {
        code,
        message,
        data: None,
    })
}

async fn legacy_list_resources(
    State(state): State<TransportState>,
) -> Result<axum::response::Json<Value>, TmuxMcpError> {
    resources::list_resources(&state).await.map(Json)
}

async fn legacy_read_resource(
    Path(uri): Path<String>,
    State(state): State<TransportState>,
) -> Result<axum::response::Json<Value>, TmuxMcpError> {
    resources::read_resource(&state, &uri).await.map(Json)
}

pub fn create_transport_router(
    command_registry: Arc<CommandRegistry>,
    config: Arc<Config>,
) -> Router {
    let state = TransportState {
        command_registry,
        config,
        caller: CallerIdentity::from_env(),
    };
    Router::new()
        .route("/mcp", get(handle_sse_stream).post(handle_json_rpc))
        .route("/mcp/", get(handle_sse_stream).post(handle_json_rpc))
        .route(
            "/mcp/auth",
            get(handle_auth_discovery).post(handle_auth_discovery),
        )
        .route(
            "/mcp/auth/",
            get(handle_auth_discovery).post(handle_auth_discovery),
        )
        .route(
            "/oauth",
            get(handle_auth_discovery).post(handle_auth_discovery),
        )
        .route(
            "/oauth/",
            get(handle_auth_discovery).post(handle_auth_discovery),
        )
        .route(
            "/authorize",
            get(handle_auth_discovery).post(handle_auth_discovery),
        )
        .route("/mcp/tools", get(crate::mcp::tools::list_tools))
        .route("/mcp/tools/:name", post(crate::mcp::tools::call_tool))
        .route("/mcp/resources", get(legacy_list_resources))
        .route("/mcp/resources/:uri", get(legacy_read_resource))
        .with_state(state)
}
