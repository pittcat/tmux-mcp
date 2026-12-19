//! Tests for tool contract validation

use serde_json::json;

#[test]
fn test_tool_input_schema_structure() {
    // Test that tools have required inputSchema structure
    let tools = get_tool_definitions();

    for tool in &tools {
        assert!(tool["inputSchema"].is_object());
        assert!(tool["inputSchema"]["type"].is_string());
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
}

#[test]
fn test_list_sessions_tool_has_no_required_params() {
    let tools = get_tool_definitions();
    let tool = tools.iter().find(|t| t["name"] == "list-sessions").unwrap();

    if let Some(required) = tool["inputSchema"]["required"].as_array() {
        assert!(required.is_empty());
    } else {
        // If required field doesn't exist or isn't an array, that's also acceptable for no params
    }
}

#[test]
fn test_capture_pane_requires_pane_id() {
    let tools = get_tool_definitions();
    let tool = tools.iter().find(|t| t["name"] == "capture-pane").unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("paneId")));
}

#[test]
fn test_create_session_requires_name() {
    let tools = get_tool_definitions();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "create-session")
        .unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("name")));
}

#[test]
fn test_execute_command_requires_pane_id_and_command() {
    let tools = get_tool_definitions();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "execute-command")
        .unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("paneId")));
    assert!(required.contains(&json!("command")));
}

#[test]
fn test_execute_command_optional_raw_mode_and_no_enter() {
    let tools = get_tool_definitions();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "execute-command")
        .unwrap();

    let props = tool["inputSchema"]["properties"].as_object().unwrap();
    assert!(props.contains_key("rawMode"));
    assert!(props.contains_key("noEnter"));

    let raw_mode = &props["rawMode"];
    assert_eq!(raw_mode["type"], "boolean");

    let no_enter = &props["noEnter"];
    assert_eq!(no_enter["type"], "boolean");
}

#[test]
fn test_split_pane_requires_pane_id() {
    let tools = get_tool_definitions();
    let tool = tools.iter().find(|t| t["name"] == "split-pane").unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("paneId")));
}

#[test]
fn test_split_pane_direction_is_optional() {
    let tools = get_tool_definitions();
    let tool = tools.iter().find(|t| t["name"] == "split-pane").unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(!required.contains(&json!("direction")));
}

#[test]
fn test_get_command_result_requires_command_id() {
    let tools = get_tool_definitions();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "get-command-result")
        .unwrap();

    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("commandId")));
}

#[test]
fn test_tool_names_are_unique() {
    let tools = get_tool_definitions();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let mut sorted_names = names.clone();
    sorted_names.sort();
    sorted_names.dedup();
    assert_eq!(names.len(), sorted_names.len());
}

#[test]
fn test_all_tools_have_descriptions() {
    let tools = get_tool_definitions();

    for tool in &tools {
        assert!(tool["description"].is_string());
        assert!(!tool["description"].as_str().unwrap().is_empty());
    }
}

/// Helper to get tool definitions from the single registry source.
fn get_tool_definitions() -> Vec<serde_json::Value> {
    tmux_mcp_server::mcp::registry::tool_specs()
        .into_iter()
        .map(|spec| spec.to_json())
        .collect()
}
