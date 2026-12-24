//! Real tmux integration tests using only isolated sockets owned by each test.

#[path = "support/isolated_tmux.rs"]
mod isolated;

use isolated::IsolatedTmux;
use serde_json::json;
use std::collections::BTreeSet;

const EIGHT_NAMES: [&str; 8] = [
    "agent",
    "agent-2",
    "agent2",
    "claude 4ec7b86cbf",
    "中文会话",
    "under_score",
    "session 07",
    "近似agent",
];

fn cli_lines(env: &IsolatedTmux, socket: &std::path::Path, args: &[&str]) -> Vec<String> {
    let raw = env.cli_at_ok(socket, args);
    if raw.is_empty() {
        Vec::new()
    } else {
        raw.lines().map(str::to_string).collect()
    }
}

#[test]
fn isolated_create_and_kill_session_uses_explicit_socket() {
    let env = IsolatedTmux::new();
    let socket = env.start_server("iso_basic");
    let sid = env.add_session(&socket, "only-session");
    assert!(env
        .cli_at_ok(&socket, &["has-session", "-t", &sid])
        .is_empty());
    assert!(env
        .cli_at(&socket, &["kill-session", "-t", &sid])
        .status
        .success());
    assert!(!env
        .cli_at(&socket, &["has-session", "-t", &sid])
        .status
        .success());
}

#[tokio::test]
async fn ab_servers_match_single_field_cli_and_never_cross_write() {
    let env = IsolatedTmux::new();
    let sock_a = env.start_server("ab_alpha");
    let sock_b = env.start_server("ab_beta");

    let mut a_ids = Vec::new();
    for name in EIGHT_NAMES {
        a_ids.push(env.add_session(&sock_a, name));
    }
    env.cli_at_ok(
        &sock_a,
        &[
            "kill-session",
            "-t",
            &env.cli_at_ok(
                &sock_a,
                &["display-message", "-p", "-t", "seed", "#{session_id}"],
            ),
        ],
    );

    for name in ["agent", "中文会话", "claude 4ec7b86cbf"] {
        env.add_session(&sock_b, name);
    }
    env.cli_at_ok(
        &sock_b,
        &[
            "kill-session",
            "-t",
            &env.cli_at_ok(
                &sock_b,
                &["display-message", "-p", "-t", "seed", "#{session_id}"],
            ),
        ],
    );

    let mut mcp = env.spawn_mcp(&[]).await;

    for (label, socket) in [("A", &sock_a), ("B", &sock_b)] {
        let target = json!({"socketName": if label == "A" { "ab_alpha" } else { "ab_beta" }});
        let listed = mcp.tool_ok("list-sessions", target.clone()).await;
        let sessions = listed["sessions"].as_array().unwrap();
        let mcp_ids: BTreeSet<String> = sessions
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect();
        let expected_set: BTreeSet<String> =
            cli_lines(&env, socket, &["list-sessions", "-F", "#{session_id}"])
                .into_iter()
                .collect();
        assert_eq!(mcp_ids, expected_set, "server {label} session IDs differ");
        assert_eq!(mcp_ids.len(), if label == "A" { 8 } else { 3 });

        for sid in &expected_set {
            let name_from_cli = env.cli_at_ok(
                socket,
                &["display-message", "-p", "-t", sid, "#{session_name}"],
            );
            let info = mcp
                .tool_ok("get-session-info", json!({"socketName": if label == "A" { "ab_alpha" } else { "ab_beta" }, "sessionId": sid}))
                .await;
            assert_eq!(info["session"]["name"].as_str().unwrap(), name_from_cli);

            let win_ids_cli: BTreeSet<_> = cli_lines(
                &env,
                socket,
                &["list-windows", "-t", sid, "-F", "#{window_id}"],
            )
            .into_iter()
            .collect();
            let wins = mcp
                .tool_ok("list-windows", json!({"socketName": if label == "A" { "ab_alpha" } else { "ab_beta" }, "sessionId": sid}))
                .await;
            let mcp_win_ids: BTreeSet<String> = wins["windows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| {
                    assert_eq!(w["session_id"].as_str().unwrap(), sid.as_str());
                    w["id"].as_str().unwrap().to_string()
                })
                .collect();
            assert_eq!(mcp_win_ids, win_ids_cli);

            let panes = mcp
                .tool_ok(
                    "list-panes",
                    json!({"socketName": if label == "A" { "ab_alpha" } else { "ab_beta" }}),
                )
                .await;
            for pane in panes["panes"].as_array().unwrap() {
                let pid = pane["id"].as_str().unwrap();
                let cli_win = env.cli_at_ok(
                    socket,
                    &["display-message", "-p", "-t", pid, "#{window_id}"],
                );
                assert_eq!(pane["window_id"].as_str().unwrap(), cli_win);
            }
        }
    }

    let find_exact = mcp
        .tool_ok(
            "find-session",
            json!({"socketName": "ab_alpha", "name": "claude 4ec7b86cbf"}),
        )
        .await;
    assert_eq!(find_exact["found"], true);
    assert_eq!(find_exact["session"]["name"], "claude 4ec7b86cbf");
    assert_eq!(find_exact["session"]["id"], a_ids[3]);

    let find_missing = mcp
        .tool_ok(
            "find-session",
            json!({"socketName": "ab_alpha", "name": "claude"}),
        )
        .await;
    assert_eq!(find_missing["found"], false);

    // Baseline A has 8 sessions; writing to A must leave B's count unchanged.
    mcp.tool_ok(
        "create-session",
        json!({"socketName": "ab_alpha", "name": "only-A"}),
    )
    .await;
    let b_sessions = mcp
        .tool_ok("list-sessions", json!({"socketName": "ab_beta"}))
        .await;
    assert_eq!(b_sessions["sessions"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn locale_and_utf8_flag_matrix_keeps_raw_delimiters_and_ids() {
    let env = IsolatedTmux::new();
    let sock_a = env.start_server("locale_a");
    for name in &EIGHT_NAMES[..3] {
        env.add_session(&sock_a, name);
    }

    for locale in [None, Some("C"), Some("C.UTF-8"), Some("en_US.UTF-8")] {
        for utf8_flag in [false, true] {
            let out = env.cli_at_locale(
                &sock_a,
                locale,
                utf8_flag,
                &["list-sessions", "-F", "#{session_id}␞#{session_name}"],
            );
            assert!(
                out.status.success(),
                "locale={locale:?} -u={utf8_flag}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let text = String::from_utf8(out.stdout).unwrap();
            let rows: Vec<&str> = text.lines().collect();
            assert_eq!(rows.len(), 4, "locale={locale:?} rows={rows:?}");
            for row in rows {
                let replaces_non_ascii = !utf8_flag && matches!(locale, None | Some("C"));
                if replaces_non_ascii {
                    assert!(!row.contains('␞'), "expected C-locale replacement: {row:?}");
                    assert!(row.split('_').count() >= 2, "row={row:?}");
                } else {
                    assert_eq!(row.split('␞').count(), 2, "row={row:?}");
                }
            }
        }
    }
}
