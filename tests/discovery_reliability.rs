//! Synthetic and isolated-socket regressions for discovery, targeting, snapshots, and command receipts.

#[path = "support/isolated_tmux.rs"]
mod isolated;

use isolated::IsolatedTmux;
use serde_json::json;

#[tokio::test]
#[ignore = "U1 strict parsing fix"]
async fn mcp_under_c_locale_returns_all_8_sessions_without_replacing_delimiters() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("c_locale_a");
    for name in [
        "agent",
        "agent-2",
        "agent2",
        "claude 4ec7b86cbf",
        "中文会话",
        "under_score",
        "session 07",
        "近似agent",
    ] {
        env.add_session(&sock, name);
    }
    env.cli_at_ok(&sock, &["kill-session", "-t", "seed"]);

    let mut mcp = env.spawn_mcp(&[("LC_ALL", "C"), ("TMUX_MCP_SOCKET", "c_locale_a")]).await;
    let listed = mcp.tool_ok("list-sessions", json!({})).await;
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 8);
    let names: Vec<&str> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"中文会话"), "{names:?}");
}

#[tokio::test]
#[ignore = "U1 strict parsing fix"]
async fn one_bad_line_among_eight_fails_list_and_find_session() {
    let env = IsolatedTmux::new();
    let good = "$0␞0␞1␞ok\n";
    let bad = "$1_corrupted\n";
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '{good}{good}{good}{bad}{good}{good}{good}{good}' ;;\n  *) exec /opt/homebrew/bin/tmux \"$@\" ;;\nesac\n"
    );
    let fake = env.write_fake_tmux("fake_partial_bad.sh", &script);
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap())])
        .await;
    let err = mcp.tool_err("list-sessions", json!({})).await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "tmux_format_error");
    let find = mcp.tool_err("find-session", json!({"name": "missing"})).await;
    assert_eq!(find["_meta"]["tmuxMcp/errorType"], "tmux_format_error");
}
