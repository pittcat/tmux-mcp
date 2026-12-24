//! Synthetic and isolated-socket regressions for discovery, targeting, snapshots, and command receipts.

#[path = "support/isolated_tmux.rs"]
mod isolated;

use isolated::IsolatedTmux;
use serde_json::json;

#[tokio::test]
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

    let mut mcp = env
        .spawn_mcp(&[("LC_ALL", "C"), ("TMUX_MCP_SOCKET", "c_locale_a")])
        .await;
    let listed = mcp.tool_ok("list-sessions", json!({})).await;
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 8);
    let names: Vec<&str> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"中文会话"), "{names:?}");
    assert!(names.contains(&"claude 4ec7b86cbf"));
}

#[tokio::test]
async fn one_bad_line_among_eight_fails_list_and_find_session() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("bad_line_srv");
    env.add_session(&sock, "ok0");
    let state_file = env.temp.path().join("mode");
    std::fs::write(&state_file, "partial_bad").unwrap();
    let fake = env.write_fake_tmux(
        "fake_corrupt_lines.sh",
        &format!(
            r#"#!/bin/sh
mode=$(cat "{state}")
case " $* " in
  *" list-sessions "*)
    if [ "$mode" = "partial_bad" ]; then
      fmt=""
      prev=""
      for a in "$@"; do
        if [ "$prev" = "-F" ]; then fmt="$a"; fi
        prev="$a"
      done
      rest=${{fmt#*'#{{session_id}}'}}
      sep=${{rest%%'#'*}}
      printf '$0%s0%s1%sa\n' "$sep" "$sep" "$sep"
      printf '$3%s0%s1%sd\n' "$sep" "$sep" "$sep"
      printf '$1_corrupted_line_without_separators\n'
      printf '$2%s0%s1%sc\n' "$sep" "$sep"
      exit 0
    fi
    ;;
esac
exec "{tmux}" -S "{sock}" "$@"
"#,
            state = state_file.display(),
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let err = mcp.tool_err("list-sessions", json!({})).await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "tmux_format_error");
    assert_eq!(err["_meta"]["line"], 3);
    assert_eq!(err["_meta"]["expectedFields"], 4);
    assert_eq!(err["_meta"]["actualFields"], 1);
    assert!(err["_meta"]["suggestion"].is_string());
    let find = mcp
        .tool_err("find-session", json!({"name": "missing"}))
        .await;
    assert_eq!(find["_meta"]["tmuxMcp/errorType"], "tmux_format_error");

    std::fs::write(&state_file, "clean").unwrap();
    let listed = mcp.tool_ok("list-sessions", json!({})).await;
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn pane_title_with_legacy_separator_pipe_and_spaces_roundtrips() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("title_srv");
    let title = "  lead ␞ mid | tail  ";
    let fake = env.write_fake_tmux(
        "fake_panes_title.sh",
        &format!(
            r#"#!/bin/sh
case " $* " in
  *" list-panes "*)
    fmt=""
    prev=""
    for a in "$@"; do
      if [ "$prev" = "-F" ]; then fmt="$a"; fi
      prev="$a"
    done
    rest=${{fmt#*'#{{pane_id}}'}}
    sep=${{rest%%'#'*}}
    printf '%%0%s1%s%s%s@0\n' "$sep" "$sep" "{title}" "$sep"
    exit 0
    ;;
esac
exec "{tmux}" -S "{sock}" "$@"
"#,
            title = title,
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let panes = mcp.tool_ok("list-panes", json!({})).await;
    assert_eq!(panes["panes"][0]["title"].as_str().unwrap(), title);
}

#[tokio::test]
async fn snapshot_and_capture_preserve_whitespace_and_match_independent_fields() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("snap_srv");
    let mut mcp = env.spawn_mcp(&[("TMUX_MCP_SOCKET", "snap_srv")]).await;

    mcp.tool_ok(
        "run-command",
        json!({"paneId": "%0", "command": "printf '  indented\\n\\nlast  \\n'" }),
    )
    .await;
    let cap = mcp
        .tool_ok("capture-pane", json!({"paneId": "%0", "lines": 8}))
        .await;
    let content = cap["content"].as_str().unwrap();
    assert!(content.contains("  indented"), "{content:?}");
    assert!(
        content.contains("\n\nlast  "),
        "blank lines/trailing spaces lost: {content:?}"
    );

    let snap = mcp.tool_ok("snapshot-pane", json!({"paneId": "%0"})).await;
    assert_eq!(snap["id"].as_str().unwrap(), "%0");
    assert_eq!(snap["pane_id"].as_str().unwrap(), "%0");
    let width_cli: u64 = env
        .cli_at_ok(
            &sock,
            &["display-message", "-p", "-t", "%0", "#{pane_width}"],
        )
        .parse()
        .unwrap();
    let height_cli: u64 = env
        .cli_at_ok(
            &sock,
            &["display-message", "-p", "-t", "%0", "#{pane_height}"],
        )
        .parse()
        .unwrap();
    let pid_cli = env.cli_at_ok(&sock, &["display-message", "-p", "-t", "%0", "#{pane_pid}"]);
    let active_cli = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", "%0", "#{pane_active}"],
    );
    assert_eq!(snap["width"].as_u64().unwrap(), width_cli);
    assert_eq!(snap["height"].as_u64().unwrap(), height_cli);
    assert_eq!(snap["pane_pid"].as_str().unwrap(), pid_cli);
    assert_eq!(snap["active"].as_bool().unwrap(), active_cli == "1");
    assert!(snap["content"].as_str().unwrap().contains("  indented"));
}

#[tokio::test]
async fn snapshot_unstable_and_short_pane_info_return_structured_errors() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("unstable_srv");
    let counter = env.temp.path().join("cnt");
    std::fs::write(&counter, "0").unwrap();
    let cols: Vec<&str> = vec![
        "%0",
        "\\$0",
        "@0",
        "0",
        "1",
        "title",
        "WIDTH",
        "24",
        "0",
        "0",
        "80",
        "0",
        "0",
        "0",
        "0",
        "",
        "0",
        "0",
        "zsh",
        "/tmp",
        "/dev/ttys001",
        "1234",
        "0",
        "0",
        "1",
        "0",
        "1",
        "1",
    ];
    assert_eq!(cols.len(), 28);
    let row_template = cols.join("${sep}").replace("WIDTH", "${w}");
    let fake = env.write_fake_tmux(
        "fake_unstable_info.sh",
        &format!(
            r#"#!/bin/sh
fmt=""
for a in "$@"; do
  case "$a" in *#{{pane_bottom}}*) fmt="$a" ;; esac
done
if [ -n "$fmt" ]; then
  mode=$(cat "{mode}")
  if [ "$mode" = "short" ]; then
    printf '%%0onlyonefield\n'
    exit 0
  fi
  rest=${{fmt#*'#{{pane_id}}'}}
  sep=${{rest%%'#'*}}
  n=$(cat "{cnt}")
  n=$((n+1))
  echo "$n" > "{cnt}"
  w=$((100 + n))
  printf '%s\n' "{row}"
  exit 0
fi
exec "{tmux}" -S "{sock}" "$@"
"#,
            mode = counter.display(),
            cnt = counter.with_extension("n").display(),
            row = row_template,
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    std::fs::write(counter.with_extension("n"), "0").unwrap();
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let unstable = mcp.tool_err("snapshot-pane", json!({"paneId": "%0"})).await;
    assert_eq!(unstable["_meta"]["tmuxMcp/errorType"], "snapshot_unstable");

    std::fs::write(&counter, "short").unwrap();
    let bad = mcp.tool_err("get-pane-info", json!({"paneId": "%0"})).await;
    assert_eq!(bad["_meta"]["tmuxMcp/errorType"], "tmux_format_error");
}

#[tokio::test]
async fn resources_list_propagates_corrupted_pane_enumeration() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("res_srv");
    let fake = env.write_fake_tmux(
        "fake_res_panes.sh",
        &format!(
            r#"#!/bin/sh
case " $* " in
  *" list-panes "*)
    "{tmux}" -S "{sock}" "$@"
    printf 'garbage_line_without_columns\n'
    exit 0
    ;;
esac
exec "{tmux}" -S "{sock}" "$@"
"#,
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let rpc = mcp.rpc_raw("resources/list", json!({})).await;
    assert!(rpc.get("error").is_some(), "expected RPC error, got {rpc}");
    assert!(rpc["error"]["message"]
        .as_str()
        .unwrap()
        .contains("format error"));
}

#[tokio::test]
async fn socket_path_targets_list_servers_and_zero_session_server() {
    let env = IsolatedTmux::new();
    let sock_a = env.start_server("u2_srv_a");
    let sock_b = env.start_server("u2_srv_b");
    env.add_session(&sock_a, "a-one");
    env.add_session(&sock_b, "b-one");

    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock_a.to_str().unwrap())])
        .await;

    let servers = mcp.tool_ok("list-servers", json!({})).await;
    let arr = servers["servers"].as_array().unwrap();
    let paths: Vec<&str> = arr
        .iter()
        .filter_map(|s| s["socket_path"].as_str())
        .collect();
    assert!(paths.iter().any(|p| p.ends_with("u2_srv_a")), "{servers}");
    assert!(paths.iter().any(|p| p.ends_with("u2_srv_b")), "{servers}");
    for entry in arr {
        assert_eq!(
            entry["socketPath"].as_str().unwrap(),
            entry["target"]["socketPath"].as_str().unwrap()
        );
    }

    // Zero-session server with exit-empty off is still discovered.
    env.cli_at_ok(&sock_b, &["set-option", "-g", "exit-empty", "off"]);
    env.cli_at_ok(&sock_b, &["kill-session", "-t", "seed"]);
    env.cli_at_ok(&sock_b, &["kill-session", "-t", "b-one"]);
    let b_identities = mcp.tool_ok("list-servers", json!({})).await;
    let b_entry = b_identities["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["socket_path"].as_str().unwrap().ends_with("u2_srv_b"))
        .expect("zero-session server listed");
    assert_eq!(b_entry["session_count"], 0);

    // socketPath B direct listing returns empty sessions cleanly.
    let b_sessions = mcp
        .tool_ok(
            "list-sessions",
            json!({"socketPath": b_entry["socketPath"]}),
        )
        .await;
    assert_eq!(b_sessions["sessions"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn socket_and_target_conflicts_stop_writes_on_both_servers() {
    let env = IsolatedTmux::new();
    let sock_a = env.start_server("conf_srv_a");
    let sock_b = env.start_server("conf_srv_b");
    let sid_a = env.add_session(&sock_a, "only-a");
    let sid_b = env.add_session(&sock_b, "only-b");
    let pane_a = env.cli_at_ok(
        &sock_a,
        &["display-message", "-p", "-t", &sid_a, "#{pane_id}"],
    );

    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock_a.to_str().unwrap())])
        .await;

    // Mutually exclusive socket params.
    let err = mcp
        .tool_err(
            "list-sessions",
            json!({"socketName": "x", "socketPath": sock_a}),
        )
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "invalid_parameter");

    // Path passed in socketName is refused with guidance.
    let err = mcp
        .tool_err("list-sessions", json!({"socketName": "/tmp/foo_bar"}))
        .await;
    assert!(err["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("socketPath"));

    // Relative socketPath refused.
    assert_eq!(
        mcp.tool_err("list-sessions", json!({"socketPath": "relative.sock"}))
            .await["_meta"]["tmuxMcp/errorType"],
        "invalid_parameter"
    );

    // sessionId + mismatched sessionName conflict.
    let err = mcp
        .tool_err(
            "rename-session",
            json!({"socketPath": sock_a, "sessionId": sid_a, "sessionName": "wrong-name", "newName": "hacked"}),
        )
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "target_conflict");

    // Cross-server ID + wrong server constraint: A's sessionId on B where name differs.
    let err = mcp
        .tool_err(
            "rename-session",
            json!({"socketPath": sock_b, "sessionId": sid_a, "sessionName": "only-a", "newName": "cross"}),
        )
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "target_conflict");

    // Bad paneId syntax refused before tmux runs.
    let err = mcp
        .tool_err(
            "send-keys",
            json!({"socketPath": sock_a, "paneId": "not-an-id", "keys": "echo bad"}),
        )
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "invalid_parameter");

    // Stale explicit socketPath must fail, never fall back to default A.
    let stale = sock_a.parent().unwrap().join("nonexistent.sock");
    let err = mcp
        .tool_err("list-sessions", json!({"socketPath": stale}))
        .await;
    assert!(err.get("isError").is_some());
    // new-session -S on a new path creates on that exact path (never falls back to A).
    let _ = mcp
        .tool(
            "create-session",
            json!({"socketPath": stale, "name": "only-stale"}),
        )
        .await;
    if is_socket_file(&stale) {
        assert_eq!(
            env.cli_at_ok(&stale, &["list-sessions", "-F", "#{session_name}"]),
            "only-stale"
        );
        let _ = env.cli_at(&stale, &["kill-server"]);
    }

    // Verify A and B untouched.
    assert_eq!(
        env.cli_at_ok(
            &sock_a,
            &["display-message", "-p", "-t", &sid_a, "#{session_name}"]
        ),
        "only-a"
    );
    assert_eq!(
        env.cli_at_ok(
            &sock_b,
            &["display-message", "-p", "-t", &sid_b, "#{session_name}"]
        ),
        "only-b"
    );
    assert!(!env
        .cli_at(&sock_a, &["list-panes", "-t", &pane_a, "-F", "#{pane_id}"])
        .stdout
        .is_empty());
    let a_sessions = env.cli_at_ok(&sock_a, &["list-sessions", "-F", "#{session_name}"]);
    assert!(!a_sessions.contains("should-not-exist"), "{a_sessions}");
}

#[tokio::test]
async fn implicit_target_requires_unique_active_and_list_panes_rejects_session_scope() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("active_srv");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    let err = mcp
        .tool_err("list-panes", json!({"sessionName": "seed"}))
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "invalid_parameter");

    // Linked/grouped session: global list-panes dedups panes; linked window membership works.
    let grouped_sid = env.cli_at_ok(
        &sock,
        &[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_id}",
            "-t",
            "seed",
            "-s",
            "grouped",
        ],
    );
    let all_panes = mcp.tool_ok("list-panes", json!({})).await;
    let ids: Vec<&str> = all_panes["panes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    let mut uniq = ids.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(ids.len(), uniq.len(), "linked panes duplicated: {ids:?}");

    let win_id = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", "seed", "#{window_id}"],
    );
    let win = mcp
        .tool_ok(
            "get-window-info",
            json!({"windowId": win_id, "sessionId": grouped_sid}),
        )
        .await;
    assert_eq!(win["window"]["id"], win_id);

    // Fake tmux with two active windows -> implicit selection refuses without first() fallback.
    let log_path = env.temp.path().join("write_calls.log");
    std::fs::write(&log_path, "").unwrap();
    let fake = env.write_fake_tmux(
        "fake_multi_active.sh",
        &format!(
            r##"#!/bin/sh
case " $* " in
  *" list-windows "*)
    fmt=""
    prev=""
    for a in "$@"; do
      if [ "$prev" = "-F" ]; then fmt="$a"; fi
      prev="$a"
    done
    case "$fmt" in
      *"#{{window_name}}")
        rest=${{fmt#*'#{{window_id}}'}}
        sep=${{rest%%'#'*}}
        printf '@0%s1%sw0\n' "$sep" "$sep"
        printf '@1%s1%sw1\n' "$sep" "$sep"
        exit 0
        ;;
    esac
    ;;
esac
if [ "$1" = "-u" ] && [ "$2" = "send-keys" ] || [ "$1" = "send-keys" ]; then
  echo "send-keys" >> "{log}"
fi
exec "{tmux}" -S "{sock}" "$@"
"##,
            log = log_path.display(),
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    let mut fake_mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let err = fake_mcp
        .tool_err("send-keys", json!({"sessionId": "$0", "keys": "echo x"}))
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "target_conflict");
    assert!(
        std::fs::read_to_string(&log_path).unwrap().is_empty(),
        "write occurred on ambiguous target"
    );
}

#[tokio::test]
async fn duplicate_window_names_return_new_id_and_write_unknown_not_retried() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("dup_srv");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;
    let w1 = mcp
        .tool_ok(
            "create-window",
            json!({"name": "same-name", "sessionName": "seed"}),
        )
        .await;
    let w2 = mcp
        .tool_ok(
            "create-window",
            json!({"name": "same-name", "sessionName": "seed"}),
        )
        .await;
    let id1 = w1["window"]["id"].as_str().unwrap();
    let id2 = w2["window"]["id"].as_str().unwrap();
    assert_ne!(
        id1, id2,
        "create-window returned stale ID for duplicate name"
    );

    // Fake new-session that really creates a session but corrupts -P stdout.
    let fake = env.write_fake_tmux(
        "fake_bad_create_out.sh",
        &format!(
            r#"#!/bin/sh
case " $* " in
  *" new-session "*)
    "{tmux}" -S "{sock}" "$@" >/dev/null
    printf 'corrupted-confirmation-output\n'
    exit 0
    ;;
esac
exec "{tmux}" -S "{sock}" "$@"
"#,
            tmux = env.tmux_bin,
            sock = sock.display()
        ),
    );
    let mut fake_mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let err = fake_mcp
        .tool_err(
            "create-session",
            json!({"name": "committed-but-unconfirmed"}),
        )
        .await;
    assert_eq!(err["_meta"]["tmuxMcp/errorType"], "write_outcome_unknown");
    assert_eq!(err["_meta"]["writeOutcome"], "unknown");
    assert_eq!(err["_meta"]["retrySafe"], false);
    let count = env
        .cli_at_ok(&sock, &["list-sessions", "-F", "#{session_name}"])
        .lines()
        .filter(|n| *n == "committed-but-unconfirmed")
        .count();
    assert_eq!(count, 1, "command was replayed or failed to commit");
}

#[tokio::test]
async fn capture_cursor_rejected_after_server_restart_on_same_socket_and_pane_id() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("restart_srv");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;
    let first = mcp.tool_ok("capture-since", json!({"paneId": "%0"})).await;
    let cursor = first["cursor"].as_str().unwrap().to_string();
    assert!(cursor.starts_with("capture-since-v2:"), "{cursor}");
    let old_pid = env.cli_at_ok(&sock, &["display-message", "-p", "#{pid}"]);

    assert!(env.cli_at(&sock, &["kill-server"]).status.success());
    let out = env
        .command()
        .arg("-S")
        .arg(&sock)
        .args([
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "seed",
            "-x",
            "120",
            "-y",
            "40",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "restart failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let new_pid = env.cli_at_ok(&sock, &["display-message", "-p", "#{pid}"]);
    assert_ne!(old_pid, new_pid);

    let panes = mcp.tool_ok("list-panes", json!({})).await;
    assert_eq!(panes["panes"][0]["id"], "%0");
    let err = mcp
        .tool_err("capture-since", json!({"cursor": cursor}))
        .await;
    assert!(err["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("re-capture without cursor"));
}

fn is_socket_file(p: &std::path::Path) -> bool {
    std::fs::metadata(p).is_ok()
}
