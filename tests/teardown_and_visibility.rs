//! U4 tool visibility consistency and kill self-protection regressions.

#[path = "support/isolated_tmux.rs"]
mod isolated;

use isolated::IsolatedTmux;
use serde_json::{json, Value};
use std::collections::BTreeSet;

async fn legacy_tool_names(base_url: &str) -> BTreeSet<String> {
    let body: Value = reqwest::get(format!("{base_url}/mcp/tools"))
        .await
        .expect("GET legacy tools")
        .json()
        .await
        .expect("legacy tools json");
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

async fn mcp_tool_names(mcp: &mut isolated::McpHandle) -> BTreeSet<String> {
    let listed = mcp.rpc("tools/list", json!({})).await;
    listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

fn has(tools: &BTreeSet<String>, name: &str) -> bool {
    tools.contains(name)
}

#[tokio::test]
async fn single_kill_session_tool_can_be_enabled_safely_on_one_socket_only() {
    let env = IsolatedTmux::new();
    let sock_b = env.start_server("u4_b");
    let sock_a = env.start_server("u4_a");

    for i in 0..8 {
        env.add_session(&sock_a, &format!("sess-{i}"));
        env.add_session(&sock_b, &format!("sess-{i}"));
    }
    for sock in [&sock_a, &sock_b] {
        let seed_sid = env.cli_at_ok(
            sock,
            &["display-message", "-p", "-t", "seed", "#{session_id}"],
        );
        env.cli_at_ok(sock, &["kill-session", "-t", &seed_sid]);
    }

    let target_sid = env.cli_at_ok(
        &sock_a,
        &["display-message", "-p", "-t", "sess-3", "#{session_id}"],
    );
    let b_same_sid_name = env.cli_at_ok(
        &sock_b,
        &[
            "display-message",
            "-p",
            "-t",
            &target_sid,
            "#{session_name}",
        ],
    );
    assert_eq!(b_same_sid_name, "sess-3");

    let mut mcp = env.spawn_mcp(&[("TMUX_MCP_TOOLS", "kill-session")]).await;

    let names = mcp_tool_names(&mut mcp).await;
    assert!(has(&names, "kill-session"));
    for off in ["kill-window", "kill-pane", "kill-server"] {
        assert!(!has(&names, off), "{off} should stay disabled");
    }
    let legacy = legacy_tool_names(&mcp.base_url).await;
    assert_eq!(legacy, names, "legacy REST and MCP tools/list must match");
    let init = mcp.rpc("initialize", json!({})).await;
    assert_eq!(
        init["enabledToolCount"].as_u64().unwrap() as usize,
        names.len()
    );

    let disabled_batch = mcp
        .tool_ok(
            "call-read-tools-batch",
            json!({"operations": [{"tool": "kill-session", "arguments": {"sessionId": target_sid}}]}),
        )
        .await;
    assert_eq!(disabled_batch["results"][0]["success"], false);

    let killed = mcp
        .tool_ok(
            "kill-session",
            json!({"socketPath": sock_a, "sessionId": target_sid}),
        )
        .await;
    assert_eq!(killed["session_id"].as_str().unwrap(), target_sid);

    let a_names: Vec<String> = env
        .cli_at_ok(&sock_a, &["list-sessions", "-F", "#{session_name}"])
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        a_names.len(),
        7,
        "A must retain the other 7 sessions: {a_names:?}"
    );
    assert!(!a_names.contains(&"sess-3".to_string()));
    let b_count = env
        .cli_at_ok(&sock_b, &["list-sessions", "-F", "#{session_id}"])
        .lines()
        .count();
    assert_eq!(b_count, 8, "B must keep all 8 sessions");
    assert_eq!(
        env.cli_at_ok(
            &sock_b,
            &[
                "display-message",
                "-p",
                "-t",
                &target_sid,
                "#{session_name}"
            ]
        ),
        "sess-3"
    );

    let second_sid = env.cli_at_ok(
        &sock_a,
        &["display-message", "-p", "-t", "sess-1", "#{session_id}"],
    );
    let resp = reqwest::Client::new()
        .post(format!("{}/mcp/tools/kill-session", mcp.base_url))
        .json(&json!({"socketPath": sock_a, "sessionId": second_sid}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(!env
        .cli_at(&sock_a, &["has-session", "-t", &second_sid])
        .status
        .success());

    let disabled_rest = reqwest::Client::new()
        .post(format!("{}/mcp/tools/kill-pane", mcp.base_url))
        .json(&json!({"paneId": "%0"}))
        .send()
        .await
        .unwrap();
    assert!(disabled_rest.status().is_client_error());

    let b_after = env
        .cli_at_ok(&sock_b, &["list-sessions", "-F", "#{session_id}"])
        .lines()
        .count();
    assert_eq!(b_after, 8);
}

#[tokio::test]
async fn exclusion_priority_and_all_tool_entrypoints_agree() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("u4_vis");
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
            ("TMUX_MCP_TOOLSETS", "inspect"),
            ("TMUX_MCP_TOOLS", "list-sessions,kill-session"),
            (
                "TMUX_MCP_EXCLUDE_TOOLS",
                "list-sessions,list-windows,kill-session",
            ),
        ])
        .await;

    let names = mcp_tool_names(&mut mcp).await;
    for hidden in [
        "list-sessions",
        "list-windows",
        "kill-session",
        "run-command",
    ] {
        assert!(!has(&names, hidden), "{hidden} should be disabled/excluded");
    }
    assert!(
        has(&names, "list-panes"),
        "inspect default should stay enabled"
    );
    assert_eq!(legacy_tool_names(&mcp.base_url).await, names);
    let init = mcp.rpc("initialize", json!({})).await;
    assert_eq!(
        init["enabledToolCount"].as_u64().unwrap() as usize,
        names.len()
    );

    let rpc_err = mcp
        .rpc_raw(
            "tools/call",
            json!({"name": "list-sessions", "arguments": {}}),
        )
        .await;
    assert_eq!(rpc_err["error"]["code"], -32601);

    let rest_err = reqwest::Client::new()
        .post(format!("{}/mcp/tools/list-sessions", mcp.base_url))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(rest_err.status().as_u16(), 400);

    let batch = mcp
        .tool_ok(
            "call-read-tools-batch",
            json!({
                "onError": "continue",
                "operations": [
                    {"tool": "list-sessions", "arguments": {}},
                    {"tool": "list-panes", "arguments": {}}
                ]
            }),
        )
        .await;
    assert_eq!(batch["results"][0]["success"], false);
    assert!(batch["results"][0]["error"]
        .as_str()
        .unwrap()
        .contains("not enabled"));
    assert_eq!(batch["results"][1]["success"], true);

    // Simulated config change + service reload + client tools/list refresh.
    let mut mcp2 = env
        .spawn_mcp(&[("TMUX_MCP_TOOLS", "kill-session,kill-window")])
        .await;
    let names2 = mcp_tool_names(&mut mcp2).await;
    assert!(has(&names2, "kill-session") && has(&names2, "kill-window"));
    assert!(!has(&names2, "kill-pane") && !has(&names2, "kill-server"));
}

#[tokio::test]
async fn self_protection_covers_all_windows_inactive_panes_and_not_other_servers() {
    let env = IsolatedTmux::new();
    let sock_a = env.start_server("prot_a");
    let sock_b = env.start_server("prot_b");

    let daemon_sid = env.add_session(&sock_a, "daemon_home");
    let w1 = env.cli_at_ok(
        &sock_a,
        &["display-message", "-p", "-t", &daemon_sid, "#{window_id}"],
    );
    let w2 = env.cli_at_ok(
        &sock_a,
        &[
            "new-window",
            "-P",
            "-F",
            "#{window_id}",
            "-t",
            &daemon_sid,
            "-n",
            "second_w",
        ],
    );
    env.cli_at_ok(&sock_a, &["split-window", "-h", "-t", &w2]);
    let panes_w2 = env.cli_at_ok(&sock_a, &["list-panes", "-t", &w2, "-F", "#{pane_id}"]);
    let w2_panes: Vec<&str> = panes_w2.lines().collect();
    let active_w2 = env.cli_at_ok(&sock_a, &["display-message", "-p", "-t", &w2, "#{pane_id}"]);
    let caller_pane = w2_panes
        .iter()
        .find(|p| **p != active_w2)
        .unwrap()
        .to_string();

    env.cli_at_ok(&sock_a, &["select-window", "-t", &w1]);
    let other_sid = env.add_session(&sock_a, "other_keep_or_kill");

    // Ensure server B has a pane with the same numeric %N ID as caller_pane.
    for _ in 0..12 {
        env.cli_at_ok(&sock_b, &["new-window", "-d", "-t", "seed"]);
    }
    let b_panes: Vec<String> = env
        .cli_at_ok(&sock_b, &["list-panes", "-a", "-F", "#{pane_id}"])
        .lines()
        .map(str::to_string)
        .collect();
    let b_same_id_pane = if b_panes.contains(&caller_pane) {
        caller_pane.clone()
    } else {
        b_panes[0].clone()
    };

    let tmux_env = format!("{sock},0,$0", sock = sock_a.display());
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX", tmux_env.as_str()),
            ("TMUX_PANE", caller_pane.as_str()),
            (
                "TMUX_MCP_TOOLS",
                "kill-session,kill-window,kill-pane,kill-server",
            ),
        ])
        .await;

    let listed = mcp_tool_names(&mut mcp).await;
    for name in ["kill-session", "kill-window", "kill-pane", "kill-server"] {
        assert!(has(&listed, name), "{name} explicitly enabled");
    }

    let e1 = mcp
        .tool_err(
            "kill-session",
            json!({"socketPath": sock_a, "sessionId": daemon_sid}),
        )
        .await;
    assert!(
        e1["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refusing"),
        "{e1}"
    );
    let e2 = mcp
        .tool_err("kill-window", json!({"socketPath": sock_a, "windowId": w2}))
        .await;
    assert!(e2["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("refusing"));
    let e3 = mcp
        .tool_err(
            "kill-pane",
            json!({"socketPath": sock_a, "paneId": caller_pane}),
        )
        .await;
    assert!(e3["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("refusing"));
    let e4 = mcp
        .tool_err("kill-server", json!({"socketPath": sock_a}))
        .await;
    assert!(e4["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("refusing"));

    assert!(env
        .cli_at(&sock_a, &["has-session", "-t", &daemon_sid])
        .status
        .success());
    assert!(env
        .cli_at(&sock_a, &["has-session", "-t", &other_sid])
        .status
        .success());

    // Non-daemon session on A can be killed with explicit tool enabled.
    let ok_kill = mcp
        .tool_ok(
            "kill-session",
            json!({"socketPath": sock_a, "sessionId": other_sid}),
        )
        .await;
    assert_eq!(ok_kill["session_id"].as_str().unwrap(), other_sid);

    // Same pane ID on server B is NOT protected (different canonical socket path).
    mcp.tool_ok(
        "kill-pane",
        json!({"socketPath": sock_b, "paneId": b_same_id_pane}),
    )
    .await;
}

#[tokio::test]
async fn protection_check_failures_refuse_instead_of_failing_open() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("prot_fail_srv");
    let daemon_sid = env.add_session(&sock, "guarded");
    let pane_id = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", &daemon_sid, "#{pane_id}"],
    );
    let mode_file = env.temp.path().join("fail_mode");
    std::fs::write(&mode_file, "windows").unwrap();

    let fake = env.write_fake_tmux(
        "fake_guard_fail.py",
        &format!(
            r#"#!/usr/bin/env python3
import subprocess, sys
args = sys.argv[1:]
i = 0
sub = None
while i < len(args):
    a = args[i]
    if a in ("-S", "-L"):
        i += 2
        continue
    if a == "-u":
        i += 1
        continue
    sub = a
    break
mode = open("{mode}").read().strip()
if mode == "windows" and sub == "list-windows":
    sys.exit(1)
if mode == "socket" and sub == "display-message":
    sys.exit(1)
if mode == "badpanes" and sub == "list-panes":
    print("garbage-row")
    sys.exit(0)
p = subprocess.run(["{tmux}"] + args)
sys.exit(p.returncode)
"#,
            mode = mode_file.display(),
            tmux = env.tmux_bin
        ),
    );

    let tmux_env = format!("{},0,{daemon_sid}", sock.display());
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX", tmux_env.as_str()),
            ("TMUX_PANE", pane_id.as_str()),
            ("TMUX_MCP_TOOLS", "kill-session,kill-window,kill-pane"),
        ])
        .await;

    let err = mcp
        .tool_err("kill-session", json!({"sessionId": daemon_sid}))
        .await;
    assert!(
        err["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refusing"),
        "{err}"
    );
    assert!(env
        .cli_at(&sock, &["has-session", "-t", &daemon_sid])
        .status
        .success());

    std::fs::write(&mode_file, "socket").unwrap();
    let err2 = mcp.tool_err("kill-pane", json!({"paneId": pane_id})).await;
    assert!(
        err2["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refusing"),
        "{err2}"
    );
    let err3 = mcp
        .tool_err("kill-session", json!({"sessionId": daemon_sid}))
        .await;
    assert!(err3["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("refusing"));
    assert!(env
        .cli_at(&sock, &["has-session", "-t", &daemon_sid])
        .status
        .success());

    std::fs::write(&mode_file, "badpanes").unwrap();
    let win_id = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", &daemon_sid, "#{window_id}"],
    );
    let err4 = mcp
        .tool_err("kill-window", json!({"windowId": win_id}))
        .await;
    assert!(
        err4["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refusing"),
        "{err4}"
    );

    // inside tmux without TMUX_PANE also refuses self-target checks.
    let mut mcp_no_pane = env
        .spawn_mcp(&[("TMUX", tmux_env.as_str()), ("TMUX_MCP_TOOLS", "kill-pane")])
        .await;
    let err5 = mcp_no_pane
        .tool_err("kill-pane", json!({"socketPath": sock, "paneId": pane_id}))
        .await;
    assert!(
        err5["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("refusing"),
        "{err5}"
    );
}
