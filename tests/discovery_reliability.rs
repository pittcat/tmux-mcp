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
