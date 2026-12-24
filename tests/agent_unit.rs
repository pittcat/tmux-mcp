use std::collections::BTreeMap;

use serde_json::json;
use tmux_mcp_server::error::TmuxMcpError;
use tmux_mcp_server::limits::{limit_lines, tail_truncate_text};
use tmux_mcp_server::mcp::handlers::pane::numeric_pane_sort_key;
use tmux_mcp_server::mcp::tool_result::{redact_args, CallToolResult};
use tmux_mcp_server::tmux::capture_since::{decode_cursor, encode_cursor, CaptureCursor};
use tmux_mcp_server::tmux::client::{build_argv, shell_join_args, TmuxSocket, TmuxTarget};
use tmux_mcp_server::tmux::command::build_run_payload;
use tmux_mcp_server::tmux::history::{prepare_spawn_environment, prepare_start_directory};
use tmux_mcp_server::tmux::models::ShellType;

#[test]
fn argv_builder_is_literal_and_socket_aware() {
    let target = TmuxTarget::default();
    let args = ["new-session", "-d", "-s", "a'; touch x"];
    assert_eq!(
        build_argv(&target, &args),
        vec!["-u", "new-session", "-d", "-s", "a'; touch x"]
    );
    let named = TmuxTarget {
        socket: Some(TmuxSocket::Name("s".to_string())),
    };
    assert_eq!(
        build_argv(&named, &["list-sessions"])[..3],
        ["-L", "s", "-u"]
    );
    let path = TmuxTarget {
        socket: Some(TmuxSocket::Path("/tmp/s".to_string())),
    };
    assert_eq!(build_argv(&path, &["list-sessions"])[..2], ["-S", "/tmp/s"]);
    assert_eq!(
        shell_join_args(&["a'b".to_string(), "x y".to_string()]),
        "'a'\\''b' 'x y'"
    );
}

#[test]
fn run_command_payload_shape_and_validation() {
    let target = TmuxTarget::default();
    let bash = build_run_payload(
        "tmux",
        &target,
        "%1",
        "echo hi",
        ShellType::Bash,
        true,
        "abc",
    )
    .unwrap();
    assert!(bash.payload.starts_with(" printf"), "{}", bash.payload);
    assert!(bash.payload.contains(" -c "));
    assert!(bash.payload.contains("__tmux_mcp_s"));
    assert!(bash.payload.contains("@tmux_mcp_status_abc"));
    assert!(bash.payload.contains("tmux_mcp_r_abc"));
    let no_suppress = build_run_payload(
        "tmux",
        &target,
        "%1",
        "echo hi",
        ShellType::Zsh,
        false,
        "def",
    )
    .unwrap();
    assert!(!no_suppress.payload.starts_with(' '));
    let fish = build_run_payload(
        "tmux",
        &target,
        "%1",
        "echo hi",
        ShellType::Fish,
        false,
        "ghi",
    )
    .unwrap();
    assert!(fish.payload.starts_with("printf"), "{}", fish.payload);
    assert!(fish.payload.contains("set __tmux_mcp_s $status"));
    assert!(fish.payload.contains("$__tmux_mcp_s"));

    let multiline = build_run_payload(
        "tmux",
        &target,
        "%1",
        "echo a\necho b",
        ShellType::Bash,
        false,
        "id",
    );
    assert!(matches!(multiline, Err(TmuxMcpError::InvalidParameter(_))));
    let empty = build_run_payload("tmux", &target, "%1", "   ", ShellType::Bash, false, "id");
    assert!(matches!(empty, Err(TmuxMcpError::InvalidParameter(_))));
}

#[test]
fn line_limits_are_tail_preserving_and_utf8_safe() {
    let limited = limit_lines(vec!["a".into(), "b".into(), "c".into()], Some(2), None);
    assert_eq!(limited.lines, vec!["b", "c"]);
    assert!(limited.truncated);
    assert_eq!(limited.truncated_lines, 1);
    assert_eq!(limited.truncated_bytes, 1);

    let bytes = limit_lines(vec!["éééé".into()], None, Some(4));
    assert_eq!(bytes.lines, vec!["éé"]);
    assert!(bytes.truncated);
    assert_eq!(bytes.truncated_bytes, 4);
    assert_eq!(tail_truncate_text("héllo", 2), "lo");
}

#[test]
fn spawn_environment_and_start_directory_rules() {
    assert_eq!(prepare_spawn_environment(None, false).unwrap(), None);
    let suppress = prepare_spawn_environment(None, true).unwrap().unwrap();
    assert_eq!(suppress.get("HISTFILE").map(String::as_str), Some(""));
    assert_eq!(suppress.get("fish_history").map(String::as_str), Some(""));
    assert_eq!(
        suppress.get("fish_private_mode").map(String::as_str),
        Some("1")
    );
    assert!(suppress
        .get("HISTCONTROL")
        .unwrap()
        .split(':')
        .any(|t| t == "ignorespace"));

    let existing = BTreeMap::from([
        ("HISTCONTROL".to_string(), "ignoreboth:other".to_string()),
        ("HISTFILE".to_string(), "".to_string()),
    ]);
    let merged = prepare_spawn_environment(Some(existing), true)
        .unwrap()
        .unwrap();
    assert_eq!(
        merged.get("HISTCONTROL").map(String::as_str),
        Some("ignoreboth:other")
    );

    let conflict = BTreeMap::from([("HISTFILE".to_string(), "/tmp/x".to_string())]);
    let err = prepare_spawn_environment(Some(conflict), true).unwrap_err();
    assert!(err.to_string().contains("HISTFILE"));

    assert_eq!(prepare_start_directory(Some("  ")).unwrap(), None);
    let missing = prepare_start_directory(Some("/definitely/not/a/real/dir/xyz"));
    assert!(matches!(missing, Err(TmuxMcpError::InvalidParameter(_))));
}

#[test]
fn capture_cursor_roundtrip_and_validation() {
    let cursor = CaptureCursor {
        version: 2,
        socket_path: "/tmp/tmux-501/test".to_string(),
        server_pid: 4242,
        server_start_time: 1700000000,
        pane_id: "%1".to_string(),
        pane_pid: "123".to_string(),
        history_size: 10,
        pane_height: 24,
        anchor_abs: 12,
        anchor_hash: Some("aa".to_string()),
        below_hashes: vec!["bb".to_string()],
    };
    let encoded = encode_cursor(&cursor);
    assert!(encoded.starts_with("capture-since-v2:"));
    let decoded = decode_cursor(&encoded).unwrap();
    assert_eq!(decoded.pane_id, "%1");
    assert_eq!(decoded.anchor_hash.as_deref(), Some("aa"));
    assert_eq!(decoded.below_hashes, vec!["bb"]);
    let bad = decode_cursor("capture-since-v2:notbase64").unwrap_err();
    let v1 = decode_cursor("capture-since-v1:abc").unwrap_err();
    assert!(v1.to_string().contains("re-capture without cursor"));
    assert!(bad.to_string().contains("invalid capture-since cursor"));
}

#[test]
fn pane_id_sorting_is_numeric() {
    let mut ids = ["%10", "%2", "%0", "weird"];
    ids.sort_by_key(|id| numeric_pane_sort_key(id));
    assert_eq!(ids, ["%0", "%2", "%10", "weird"]);
}

#[test]
fn error_results_and_redaction() {
    let result = CallToolResult::error(&TmuxMcpError::PaneNotFound("%9".into()));
    assert_eq!(result.is_error, Some(true));
    let meta = result.meta.unwrap();
    assert_eq!(meta["tmuxMcp/errorType"], "pane_not_found");
    assert_eq!(meta["expected"], true);
    assert!(meta["suggestion"].as_str().unwrap().contains("list-panes"));

    let unavailable = CallToolResult::error(&TmuxMcpError::TmuxNotAvailable);
    assert_eq!(unavailable.meta.unwrap()["expected"], false);

    let summary = redact_args(&json!({
        "paneId": "%0",
        "command": "super secret command",
        "longKey": "x".repeat(100)
    }));
    let parsed: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(parsed["paneId"], "%0");
    assert!(parsed["command"]["sha256"].is_string());
    assert!(!summary.contains("super secret command"));
    assert!(parsed["longKey"]["len"] == 100);
}
