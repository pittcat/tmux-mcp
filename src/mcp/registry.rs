use serde::Serialize;
use serde_json::{json, Value};

use crate::mcp::toolset::Toolset;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

pub const INSPECT: ToolAnnotations = ToolAnnotations {
    read_only_hint: true,
    destructive_hint: false,
    idempotent_hint: true,
    open_world_hint: true,
};
pub const INSPECT_NON_IDEMPOTENT: ToolAnnotations = ToolAnnotations {
    read_only_hint: true,
    destructive_hint: false,
    idempotent_hint: false,
    open_world_hint: true,
};
pub const MANAGE: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: false,
    idempotent_hint: true,
    open_world_hint: true,
};
pub const EXECUTE: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: true,
    idempotent_hint: false,
    open_world_hint: true,
};
pub const TEARDOWN: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: true,
    idempotent_hint: false,
    open_world_hint: true,
};

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub toolset: Toolset,
    pub input_schema: Value,
    pub output_schema: Value,
    pub annotations: ToolAnnotations,
}

impl ToolSpec {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.input_schema,
            "outputSchema": self.output_schema,
            "annotations": self.annotations,
        })
    }
}

fn socket_prop() -> Value {
    json!({
        "type": "string",
        "description": "Optional tmux socket name (-L, name only, no paths); mutually exclusive with socketPath"
    })
}

fn socket_path_prop() -> Value {
    json!({
        "type": "string",
        "description": "Optional absolute tmux socket path (-S); mutually exclusive with socketName"
    })
}

fn target_props() -> Value {
    json!({
        "socketName": socket_prop(), "socketPath": socket_path_prop(),
        "paneId": {"type": "string", "description": "Pane ID (e.g. '%1')"},
        "windowId": {"type": "string", "description": "Window ID (e.g. '@0')"},
        "sessionId": {"type": "string", "description": "Session ID (e.g. '$0')"},
        "sessionName": {"type": "string", "description": "Exact session name"}
    })
}

fn merge_props(extra: Value) -> Value {
    let mut map = target_props().as_object().cloned().unwrap_or_default();
    if let Some(extra_map) = extra.as_object() {
        for (k, v) in extra_map {
            map.insert(k.clone(), v.clone());
        }
    }
    Value::Object(map)
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "allOf": [{"not": {"required": ["socketName", "socketPath"]}}],
    })
}

fn simple_schema(extra: Value, required: &[&str]) -> Value {
    schema(merge_props(extra), required)
}

fn output_generic() -> Value {
    json!({"type": "object", "additionalProperties": true})
}

fn output_with(fields: &[&str]) -> Value {
    let mut props = serde_json::Map::new();
    for field in fields {
        props.insert(
            (*field).to_string(),
            json!({"description": format!("Result field {field}")}),
        );
    }
    json!({"type": "object", "properties": props, "required": fields})
}

fn output_run_command() -> Value {
    let mut props = serde_json::Map::new();
    props.insert("pane_id".into(), json!({"type": "string"}));
    props.insert("exit_status".into(), json!({"type": ["integer", "null"]}));
    props.insert("timed_out".into(), json!({"type": "boolean"}));
    props.insert("elapsed_seconds".into(), json!({"type": "number"}));
    props.insert("output".into(), json!({"type": "string"}));
    props.insert("output_truncated".into(), json!({"type": "boolean"}));
    props.insert("output_truncated_lines".into(), json!({"type": "integer"}));
    props.insert("effective_timeout".into(), json!({"type": "number"}));
    props.insert("output_complete".into(), json!({"type": "boolean"}));
    props.insert("receipt_source".into(), json!({"type": "string"}));
    props.insert("compatibility".into(), json!({"type": "string"}));
    json!({
        "type": "object",
        "properties": props,
        "required": ["pane_id","exit_status","timed_out","elapsed_seconds","output","output_truncated","output_truncated_lines","effective_timeout","output_complete","receipt_source","compatibility"]
    })
}

fn spec(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    toolset: Toolset,
    input_schema: Value,
    output_schema: Value,
    annotations: ToolAnnotations,
) -> ToolSpec {
    ToolSpec {
        name,
        title,
        description,
        toolset,
        input_schema,
        output_schema,
        annotations,
    }
}

pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "list-sessions",
            "List sessions",
            "List all active tmux sessions",
            Toolset::Inspect,
            schema(json!({"socketName": socket_prop(), "socketPath": socket_path_prop()}), &[]),
            output_with(&["sessions"]),
            INSPECT,
        ),
        spec(
            "find-session",
            "Find session",
            "Find a tmux session by exact name",
            Toolset::Inspect,
            schema(
                json!({
                    "name": {"type": "string", "description": "Name of the tmux session to find"},
                    "socketName": socket_prop(), "socketPath": socket_path_prop()
                }),
                &["name"],
            ),
            output_with(&["session", "found"]),
            INSPECT,
        ),
        spec(
            "list-windows",
            "List windows",
            "List tmux windows in a session, or across all sessions when sessionId is omitted",
            Toolset::Inspect,
            schema(
                json!({
                    "sessionId": {"type": "string"},
                    "sessionName": {"type": "string"},
                    "socketName": socket_prop(), "socketPath": socket_path_prop()
                }),
                &[],
            ),
            output_with(&["windows"]),
            INSPECT,
        ),
        spec(
            "list-panes",
            "List panes",
            "List tmux panes in a window, or across all windows when windowId is omitted",
            Toolset::Inspect,
            schema(
                json!({
                    "windowId": {"type": "string"},
                    "socketName": socket_prop(), "socketPath": socket_path_prop()
                }),
                &[],
            ),
            output_with(&["panes"]),
            INSPECT,
        ),
        spec(
            "capture-pane",
            "Capture pane",
            "Capture content from a tmux pane",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "lines": {"type": "number", "minimum": 1, "description": "Number of lines to capture"},
                    "colors": {"type": "boolean", "description": "Include color/escape sequences"}
                }),
                &["paneId"],
            ),
            output_generic(),
            INSPECT,
        ),
        spec(
            "create-session",
            "Create session",
            "Create a new tmux session",
            Toolset::Execute,
            simple_schema(
                json!({
                    "name": {"type": "string", "description": "Name for the new tmux session"},
                    "startDirectory": {"type": "string"},
                    "environment": {"type": ["object", "string"]},
                    "suppressPersistentHistory": {"type": "boolean"}
                }),
                &["name"],
            ),
            output_with(&["session"]),
            EXECUTE,
        ),
        spec(
            "create-window",
            "Create window",
            "Create a new window in a tmux session",
            Toolset::Execute,
            simple_schema(
                json!({
                    "name": {"type": "string", "description": "Name for the new window"},
                    "sessionId": {"type": "string"},
                    "sessionName": {"type": "string"},
                    "startDirectory": {"type": "string"},
                    "environment": {"type": ["object", "string"]},
                    "suppressPersistentHistory": {"type": "boolean"}
                }),
                &["name"],
            ),
            output_with(&["window"]),
            EXECUTE,
        ),
        spec(
            "kill-session",
            "Kill session",
            "Kill a tmux session by ID",
            Toolset::Teardown,
            simple_schema(json!({}), &["sessionId"]),
            output_generic(),
            TEARDOWN,
        ),
        spec(
            "kill-window",
            "Kill window",
            "Kill a tmux window by ID",
            Toolset::Teardown,
            simple_schema(json!({}), &["windowId"]),
            output_generic(),
            TEARDOWN,
        ),
        spec(
            "kill-pane",
            "Kill pane",
            "Kill a tmux pane by ID",
            Toolset::Teardown,
            simple_schema(json!({}), &["paneId"]),
            output_generic(),
            TEARDOWN,
        ),
        spec(
            "split-pane",
            "Split pane",
            "Split a tmux pane horizontally or vertically",
            Toolset::Execute,
            simple_schema(
                json!({
                    "direction": {"type": "string", "description": "Split direction: 'horizontal' or 'vertical'"},
                    "size": {"type": "number", "description": "Size of new pane as percentage (1-99)"},
                    "startDirectory": {"type": "string"},
                    "environment": {"type": ["object", "string"]},
                    "suppressPersistentHistory": {"type": "boolean"}
                }),
                &["paneId"],
            ),
            output_with(&["pane"]),
            EXECUTE,
        ),
        spec(
            "execute-command",
            "Execute command (async)",
            "Execute a command in a tmux pane and track its result asynchronously. Prefer run-command for authored shell commands.",
            Toolset::Execute,
            simple_schema(
                json!({
                    "command": {"type": "string", "description": "Command to execute"},
                    "rawMode": {"type": "boolean", "description": "Execute without wrapper markers"},
                    "noEnter": {"type": "boolean", "description": "Send keystrokes without pressing Enter"}
                }),
                &["paneId", "command"],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "get-command-result",
            "Get command result",
            "Get the result of a command started by execute-command",
            Toolset::Inspect,
            simple_schema(json!({}), &["commandId"]),
            output_generic(),
            INSPECT,
        ),
        spec(
            "run-command",
            "Run command",
            "Run a single-line shell command in a pane, wait for completion, and return exit status and tail-preserved output",
            Toolset::Execute,
            simple_schema(
                json!({
                    "command": {"type": "string", "description": "Single-line shell command"},
                    "timeoutSeconds": {"type": "number", "exclusiveMinimum": 0, "default": 30.0},
                    "maxLines": {"type": "integer", "minimum": 1, "default": 500},
                    "suppressHistory": {"type": "boolean"}
                }),
                &["command"],
            ),
            output_run_command(),
            EXECUTE,
        ),
        spec(
            "snapshot-pane",
            "Snapshot pane",
            "Snapshot a tmux pane: visible content, cursor, mode, scroll, geometry and process state",
            Toolset::Inspect,
            simple_schema(json!({"maxLines": {"type": ["integer", "null"], "default": 500}}), &[]),
            output_generic(),
            INSPECT,
        ),
        spec(
            "capture-since",
            "Capture since cursor",
            "Capture new tmux pane output since an opaque cursor; first call returns a cursor and visible content",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "cursor": {"type": "string"},
                    "maxLines": {"type": ["integer", "null"], "default": 500},
                    "maxBytes": {"type": ["integer", "null"], "default": 128000}
                }),
                &[],
            ),
            output_with(&["pane_id", "cursor", "lines", "elapsed_seconds", "lines_missed", "truncated", "truncated_lines", "truncated_bytes"]),
            INSPECT,
        ),
        spec(
            "wait-for-text",
            "Wait for text",
            "Wait for NEW pane output matching patterns or stop markers; use for output you did not author (bounded wait)",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "patterns": {"type": ["array", "null"], "items": {"type": "string"}},
                    "stop": {"type": "array", "items": {"type": "string"}},
                    "regex": {"type": "boolean", "default": false},
                    "matchCase": {"type": "boolean", "default": false},
                    "timeoutSeconds": {"type": "number", "default": 8.0, "exclusiveMinimum": 0},
                    "intervalSeconds": {"type": "number", "default": 0.05, "minimum": 0.01}
                }),
                &[],
            ),
            output_with(&["pane_id", "found", "outcome", "matched_index", "matched_lines", "saw_new_output", "matched_at_entry", "alternate_screen", "tail", "elapsed_seconds", "effective_timeout"]),
            INSPECT_NON_IDEMPOTENT,
        ),
        spec(
            "wait-for-channel",
            "Wait for channel",
            "Block until a tmux wait-for channel is signalled (deterministic synchronization)",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "channel": {"type": "string", "description": "tmux wait-for channel name"},
                    "timeoutSeconds": {"type": "number", "default": 30.0, "exclusiveMinimum": 0}
                }),
                &["channel"],
            ),
            output_with(&["channel", "signalled", "timed_out", "effective_timeout", "elapsed_seconds"]),
            INSPECT_NON_IDEMPOTENT,
        ),
        spec(
            "list-servers",
            "List tmux servers",
            "Discover live tmux servers (sockets) under TMUX_TMPDIR or /tmp",
            Toolset::Inspect,
            schema(json!({}), &[]),
            output_with(&["servers"]),
            INSPECT,
        ),
        spec(
            "get-server-info",
            "Get server info",
            "Get identity and version information for the target tmux server",
            Toolset::Inspect,
            schema(json!({"socketName": socket_prop(), "socketPath": socket_path_prop()}), &[]),
            output_with(&["socket_path", "server_pid", "start_time", "version", "session_count"]),
            INSPECT,
        ),
        spec(
            "send-keys",
            "Send keys",
            "Send raw keys or literal text to a tmux pane",
            Toolset::Execute,
            simple_schema(
                json!({
                    "keys": {"type": "string"},
                    "enter": {"type": "boolean", "default": true},
                    "literal": {"type": "boolean", "default": false},
                    "suppressHistory": {"type": "boolean", "default": false}
                }),
                &["keys"],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "display-message",
            "Display message",
            "Read tmux format variables against a pane; only '#{variable}' references and literal text are accepted",
            Toolset::Inspect,
            simple_schema(
                json!({"formatString": {"type": "string"}}),
                &["formatString"],
            ),
            output_with(&["pane_id", "value"]),
            INSPECT,
        ),
        spec(
            "search-panes",
            "Search panes",
            "Search visible terminal content across panes with bounded, paginated results",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "pattern": {"type": "string", "minLength": 1, "maxLength": 1000},
                    "regex": {"type": "boolean", "default": false},
                    "matchCase": {"type": "boolean", "default": false},
                    "contentStart": {"type": "integer"},
                    "contentEnd": {"type": "integer"},
                    "maxMatchedLinesPerPane": {"type": "integer", "default": 50, "minimum": 1},
                    "limit": {"type": ["integer", "null"], "default": 500},
                    "offset": {"type": "integer", "default": 0, "minimum": 0}
                }),
                &["pattern"],
            ),
            output_with(&["matches", "total_panes_matched", "truncated", "truncated_panes", "offset", "limit"]),
            INSPECT,
        ),
        spec(
            "get-session-info",
            "Get session info",
            "Return metadata for a single tmux session",
            Toolset::Inspect,
            simple_schema(json!({}), &[]),
            output_with(&["session"]),
            INSPECT,
        ),
        spec(
            "get-window-info",
            "Get window info",
            "Return metadata for a single tmux window",
            Toolset::Inspect,
            simple_schema(json!({}), &[]),
            output_with(&["window"]),
            INSPECT,
        ),
        spec(
            "get-pane-info",
            "Get pane info",
            "Return pane geometry, cursor, process, and mode metadata",
            Toolset::Inspect,
            simple_schema(json!({}), &[]),
            output_with(&["pane"]),
            INSPECT,
        ),
        spec(
            "rename-session",
            "Rename session",
            "Rename a tmux session",
            Toolset::Manage,
            simple_schema(json!({"newName": {"type": "string"}}), &["newName"]),
            output_with(&["session"]),
            MANAGE,
        ),
        spec(
            "rename-window",
            "Rename window",
            "Rename a tmux window",
            Toolset::Manage,
            simple_schema(json!({"newName": {"type": "string"}}), &["newName"]),
            output_with(&["window"]),
            MANAGE,
        ),
        spec(
            "select-window",
            "Select window",
            "Make a tmux window active",
            Toolset::Manage,
            simple_schema(json!({}), &[]),
            output_generic(),
            MANAGE,
        ),
        spec(
            "select-pane",
            "Select pane",
            "Make a tmux pane active",
            Toolset::Manage,
            simple_schema(json!({}), &[]),
            output_generic(),
            MANAGE,
        ),
        spec(
            "resize-pane",
            "Resize pane",
            "Resize a tmux pane by direction/adjustment or absolute width/height",
            Toolset::Manage,
            simple_schema(
                json!({
                    "direction": {"type": "string", "enum": ["left", "right", "up", "down"]},
                    "adjustment": {"type": "integer", "default": 1},
                    "width": {"type": "integer", "minimum": 1},
                    "height": {"type": "integer", "minimum": 1}
                }),
                &[],
            ),
            output_generic(),
            MANAGE,
        ),
        spec(
            "resize-window",
            "Resize window",
            "Resize a tmux window to the given width and/or height",
            Toolset::Manage,
            simple_schema(
                json!({
                    "width": {"type": "integer", "minimum": 1},
                    "height": {"type": "integer", "minimum": 1}
                }),
                &[],
            ),
            output_generic(),
            MANAGE,
        ),
        spec(
            "select-layout",
            "Select layout",
            "Apply a tmux layout preset or layout string to a window",
            Toolset::Manage,
            simple_schema(json!({"layout": {"type": "string"}}), &["layout"]),
            output_generic(),
            MANAGE,
        ),
        spec(
            "respawn-pane",
            "Respawn pane",
            "Respawn a pane process, optionally killing the current one",
            Toolset::Execute,
            simple_schema(
                json!({
                    "kill": {"type": "boolean", "default": false},
                    "command": {"type": "string"},
                    "startDirectory": {"type": "string"},
                    "environment": {"type": ["object", "string"]},
                    "suppressPersistentHistory": {"type": "boolean"}
                }),
                &[],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "clear-pane",
            "Clear pane",
            "Clear the visible screen of a tmux pane",
            Toolset::Execute,
            simple_schema(json!({}), &[]),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "kill-server",
            "Kill server",
            "Kill the target tmux server and all its sessions",
            Toolset::Teardown,
            schema(json!({"socketName": socket_prop(), "socketPath": socket_path_prop()}), &[]),
            output_generic(),
            TEARDOWN,
        ),
        spec(
            "show-option",
            "Show option",
            "Show a tmux option value at server, session, window, or pane scope",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "name": {"type": "string"},
                    "scope": {"type": "string", "enum": ["server", "session", "window", "pane"], "default": "server"}
                }),
                &["name"],
            ),
            output_generic(),
            INSPECT,
        ),
        spec(
            "set-option",
            "Set option",
            "Set or unset a tmux option at server, session, window, or pane scope",
            Toolset::Execute,
            simple_schema(
                json!({
                    "name": {"type": "string"},
                    "value": {"type": "string"},
                    "unset": {"type": "boolean", "default": false},
                    "scope": {"type": "string", "enum": ["server", "session", "window", "pane"], "default": "session"}
                }),
                &["name"],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "show-environment",
            "Show environment",
            "Show tmux session or global environment variables",
            Toolset::Inspect,
            simple_schema(json!({"name": {"type": "string"}}), &[]),
            output_with(&["variables"]),
            INSPECT,
        ),
        spec(
            "set-environment",
            "Set environment",
            "Set or unset a tmux session or global environment variable",
            Toolset::Execute,
            simple_schema(
                json!({
                    "name": {"type": "string"},
                    "value": {"type": "string"},
                    "unset": {"type": "boolean", "default": false}
                }),
                &["name"],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "load-buffer",
            "Load buffer",
            "Load text into a named tmux paste buffer",
            Toolset::Manage,
            simple_schema(
                json!({"bufferName": {"type": "string"}, "data": {"type": "string"}}),
                &["bufferName", "data"],
            ),
            output_generic(),
            MANAGE,
        ),
        spec(
            "paste-buffer",
            "Paste buffer",
            "Paste a named tmux buffer into a pane",
            Toolset::Execute,
            simple_schema(
                json!({
                    "bufferName": {"type": "string"},
                    "bracketed": {"type": "boolean", "default": false}
                }),
                &["bufferName"],
            ),
            output_generic(),
            EXECUTE,
        ),
        spec(
            "show-buffer",
            "Show buffer",
            "Return the contents of a named tmux paste buffer",
            Toolset::Inspect,
            schema(json!({"bufferName": {"type": "string"}, "socketName": socket_prop(), "socketPath": socket_path_prop()}), &["bufferName"]),
            output_generic(),
            INSPECT,
        ),
        spec(
            "delete-buffer",
            "Delete buffer",
            "Delete a named tmux paste buffer",
            Toolset::Teardown,
            schema(json!({"bufferName": {"type": "string"}, "socketName": socket_prop(), "socketPath": socket_path_prop()}), &["bufferName"]),
            output_generic(),
            TEARDOWN,
        ),
        spec(
            "show-hooks",
            "Show hooks",
            "List tmux hooks at global, session, window, or pane scope",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "scope": {"type": "string", "enum": ["global", "session", "window", "pane"], "default": "global"},
                    "hook": {"type": "string"}
                }),
                &[],
            ),
            output_generic(),
            INSPECT,
        ),
        spec(
            "show-hook",
            "Show hook",
            "Show one tmux hook value",
            Toolset::Inspect,
            simple_schema(
                json!({
                    "name": {"type": "string"},
                    "scope": {"type": "string", "enum": ["global", "session", "window", "pane"], "default": "global"}
                }),
                &["name"],
            ),
            output_generic(),
            INSPECT,
        ),
        spec(
            "call-read-tools-batch",
            "Batch read tools",
            "Call multiple inspect tools serially in one request; waits and non-inspect tools are rejected",
            Toolset::Inspect,
            schema(
                json!({
                    "operations": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": {"type": "string"},
                                "arguments": {"type": "object"}
                            },
                            "required": ["tool"]
                        }
                    },
                    "onError": {"type": "string", "enum": ["stop", "continue"], "default": "stop"}
                }),
                &["operations"],
            ),
            output_with(&["results", "succeeded", "failed", "stopped_at", "response_truncated", "response_truncated_bytes"]),
            INSPECT,
        ),
    ]
}

pub fn all_tool_names() -> Vec<&'static str> {
    tool_specs().into_iter().map(|spec| spec.name).collect()
}

pub fn find_spec(name: &str) -> Option<ToolSpec> {
    tool_specs().into_iter().find(|spec| spec.name == name)
}
