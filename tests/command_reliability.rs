//! U3 command delivery, shell isolation, receipt, and concurrency regressions.

#[path = "support/isolated_tmux.rs"]
mod isolated;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use isolated::{IsolatedTmux, McpHandle};
use serde_json::{json, Value};
use tmux_mcp_server::state::command_registry::CommandRegistry;
use tmux_mcp_server::tmux::client::{TmuxClient, TmuxSocket, TmuxTarget};
use tmux_mcp_server::tmux::command;
use tmux_mcp_server::tmux::models::{CommandStatus, ShellType};

async fn call_via(
    client: &reqwest::Client,
    base_url: &str,
    id: u64,
    tool: &str,
    arguments: Value,
) -> Value {
    let resp = client
        .post(format!("{base_url}/mcp"))
        .header("MCP-Protocol-Version", "2025-03-26")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}
        }))
        .send()
        .await
        .expect("send tool call")
        .json::<Value>()
        .await
        .expect("parse tool response");
    assert!(resp.get("error").is_none(), "RPC error: {resp}");
    resp["result"].clone()
}

async fn tool_ok_via(
    client: &reqwest::Client,
    base_url: &str,
    id: u64,
    tool: &str,
    args: Value,
) -> Value {
    let result = call_via(client, base_url, id, tool, args).await;
    assert!(
        result.get("isError").and_then(Value::as_bool) != Some(true),
        "tool {tool} failed: {result}"
    );
    result["structuredContent"].clone()
}

async fn poll_async_done(mcp: &mut McpHandle, command_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let result = mcp
            .tool_ok("get-command-result", json!({"commandId": command_id}))
            .await;
        if result["status"].as_str().unwrap() != "pending" {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "command did not settle: {result}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn start_shell_session(
    env: &IsolatedTmux,
    sock: &Path,
    name: &str,
    shell_bin: &str,
    extra: &[&str],
) -> String {
    let mut args = vec![
        "new-session",
        "-d",
        "-P",
        "-F",
        "#{session_id}",
        "-s",
        name,
        "-x",
        "140",
        "-y",
        "40",
    ];
    args.extend_from_slice(extra);
    args.push(shell_bin);
    env.cli_at_ok(sock, &args)
}

#[tokio::test]
async fn shell_matrix_isolates_user_syntax_and_preserves_exit_and_cwd_env() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("shell_matrix");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    let shells = [
        ("/bin/bash", "bash"),
        ("/bin/zsh", "zsh"),
        ("/opt/homebrew/bin/fish", "fish"),
    ];

    for (shell_path, label) in shells {
        if !Path::new(shell_path).exists() {
            eprintln!("skipping {label}: {shell_path} not installed");
            continue;
        }
        let workdir = env.temp.path().join(format!("work dir {label}"));
        std::fs::create_dir_all(&workdir).unwrap();
        let dir_str = workdir.to_string_lossy().to_string();
        let sid = start_shell_session(
            &env,
            &sock,
            &format!("sh_{label}"),
            shell_path,
            &["-c", &dir_str, "-e", "MATRIX_ENV=inherited-ok"],
        );
        tokio::time::sleep(Duration::from_millis(350)).await;
        let pane_id = env.cli_at_ok(&sock, &["display-message", "-p", "-t", &sid, "#{pane_id}"]);

        let mut cases: Vec<(&str, i32, &str)> = vec![
            ("printf 'plain-ok\\n'", 0, "plain-ok"),
            ("exit 7", 7, ""),
            ("printf 'after-exit\\n'", 0, "after-exit"),
            ("printf 'semi\\n'; # trailing comment", 0, "semi"),
            (
                "printf '%s\\n' \"double\" 'single'\\''quote' | cat",
                0,
                "single'quote",
            ),
            ("printf 'unterminated", -1, ""),
            (
                "printf 'keep __tmux_mcp_s @tmux_mcp_status_ tmux_mcp_r_ tokens\\n'",
                0,
                "keep __tmux_mcp_s @tmux_mcp_status_",
            ),
        ];
        if label != "fish" {
            cases.push(("(printf 'subshell\\n'); true", 0, "subshell"));
        }
        for (command, expected_exit, needle) in cases {
            let res = mcp
                .tool_ok(
                    "run-command",
                    json!({"paneId": pane_id, "command": command, "timeoutSeconds": 8.0}),
                )
                .await;
            assert_eq!(res["timed_out"], false, "{label} {command:?}: {res}");
            assert_eq!(
                res["receipt_source"], "tmux_option",
                "{label} {command:?}: {res}"
            );
            assert_eq!(res["output_complete"], true, "{label} {command:?}: {res}");
            if expected_exit >= 0 {
                assert_eq!(
                    res["exit_status"], expected_exit,
                    "{label} {command:?}: {res}"
                );
            } else {
                assert!(
                    res["exit_status"].as_i64().unwrap() != 0,
                    "{label} syntax: {res}"
                );
            }
            if !needle.is_empty() {
                assert!(
                    res["output"].as_str().unwrap().contains(needle),
                    "{label} {command:?} missing {needle}: {res}"
                );
            }
        }

        let env_res = mcp
            .tool_ok(
                "run-command",
                json!({"paneId": pane_id, "command": "printf '%s|%s\\n' \"$PWD\" \"$MATRIX_ENV\""}),
            )
            .await;
        assert!(
            env_res["output"]
                .as_str()
                .unwrap()
                .contains(&format!("{dir_str}|inherited-ok")),
            "{label} cwd/env mismatch: {env_res}"
        );

        mcp.tool_ok("run-command", json!({"paneId": pane_id, "command": "cd /"}))
            .await;
        let pwd_after = mcp
            .tool_ok("run-command", json!({"paneId": pane_id, "command": "pwd"}))
            .await;
        assert!(
            pwd_after["output"].as_str().unwrap().contains(&dir_str),
            "{label} outer cwd changed unexpectedly: {pwd_after}"
        );
        assert!(pwd_after["compatibility"]
            .as_str()
            .unwrap()
            .contains("child shell"));
    }
}

#[tokio::test]
async fn zsh_with_user_rc_and_syntax_cases_works() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("zsh_rc_srv");
    let zsh_home = env.temp.path().join("zsh_home");
    std::fs::create_dir_all(&zsh_home).unwrap();
    std::fs::write(
        zsh_home.join(".zshrc"),
        "export ZSH_RC_MARK=rc-loaded\nalias myalias='echo alias-ran'\nPROMPT='rc-prompt> '\n",
    )
    .unwrap();
    let home_str = zsh_home.to_string_lossy().to_string();
    let sid = start_shell_session(
        &env,
        &sock,
        "zrc",
        "/bin/zsh",
        &[
            "-e",
            &format!("HOME={home_str}"),
            "-e",
            &format!("ZDOTDIR={home_str}"),
        ],
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    let pane_id = env.cli_at_ok(&sock, &["display-message", "-p", "-t", &sid, "#{pane_id}"]);
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    for (cmd, code, needle) in [
        ("printf '%s\\n' \"$ZSH_RC_MARK\"", 0, "rc-loaded"),
        ("echo $(printf 'nested')", 0, "nested"),
        (
            "printf 'a\\nb\\n' | while read l; do print -r -- \"$l:$l\"; done",
            0,
            "a:a",
        ),
        ("false | true", 0, ""),
        ("true | false", 1, ""),
    ] {
        let res = mcp
            .tool_ok("run-command", json!({"paneId": pane_id, "command": cmd}))
            .await;
        assert_eq!(res["exit_status"], code, "{cmd}: {res}");
        if !needle.is_empty() {
            assert!(
                res["output"].as_str().unwrap().contains(needle),
                "{cmd}: {res}"
            );
        }
    }
}

#[tokio::test]
async fn sync_large_output_markers_and_timeout_never_replay_or_leak() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("sync_big_srv");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;
    let pane_id = "%0";

    let res = mcp
        .tool_ok(
            "run-command",
            json!({
                "paneId": pane_id,
                "command": "awk 'BEGIN{for(i=1;i<=1200;i++)print \"ROW\" i}'",
                "maxLines": 1500,
            }),
        )
        .await;
    let out = res["output"].as_str().unwrap();
    assert!(
        out.contains("ROW1\n") && out.contains("ROW1200"),
        "missing full scrollback output: len={}",
        out.len()
    );
    assert_eq!(res["output_complete"], true);
    assert_eq!(res["exit_status"], 0);

    let tail = mcp
        .tool_ok(
            "run-command",
            json!({
                "paneId": pane_id,
                "command": "awk 'BEGIN{for(i=1;i<=1200;i++)print \"ROW\" i}'",
                "maxLines": 5,
            }),
        )
        .await;
    assert_eq!(
        tail["output"].as_str().unwrap().trim(),
        "ROW1196\nROW1197\nROW1198\nROW1199\nROW1200"
    );
    assert_eq!(tail["output_truncated"], true);

    let counter = env.temp.path().join("once_counter");
    let path_str = counter.to_string_lossy().to_string().replace('\'', "'\\''");
    let slow_cmd = format!("sleep 0.4; echo hit >> '{path_str}'");
    let timed = mcp
        .tool_ok(
            "run-command",
            json!({"paneId": pane_id, "command": slow_cmd, "timeoutSeconds": 0.12}),
        )
        .await;
    assert_eq!(timed["timed_out"], true);
    assert_eq!(timed["exit_status"], Value::Null);
    assert_eq!(timed["receipt_source"], "timeout_unconfirmed");

    tokio::time::sleep(Duration::from_millis(900)).await;
    let content = std::fs::read_to_string(&counter).unwrap();
    assert_eq!(
        content.lines().count(),
        1,
        "command replayed or failed: {content:?}"
    );

    let after = mcp
        .tool_ok(
            "run-command",
            json!({"paneId": pane_id, "command": "printf 'after-timeout-clean\\n'"}),
        )
        .await;
    assert_eq!(after["exit_status"], 0);
    assert!(after["output"]
        .as_str()
        .unwrap()
        .contains("after-timeout-clean"));
}

#[tokio::test]
async fn sync_receipt_unavailable_executes_once_and_reports_unknown() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("no_receipt_srv");
    let counter = env.temp.path().join("no_receipt_count");
    let fake = env.write_fake_tmux(
        "fake_no_receipt.py",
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
rest = args[i:] if sub is not None else []
is_status_opt = any("@tmux_mcp_status_" in x for x in rest)
if sub == "set-option" and is_status_opt:
    sys.exit(0)
if sub in ("show-options", "show-option") and is_status_opt:
    sys.exit(0)
p = subprocess.run(["{tmux}"] + args)
sys.exit(p.returncode)
"#,
            tmux = env.tmux_bin
        ),
    );
    let mut mcp = env
        .spawn_mcp(&[
            ("TMUX_MCP_TMUX_BIN", fake.to_str().unwrap()),
            ("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap()),
        ])
        .await;
    let path_str = counter.to_string_lossy().to_string().replace('\'', "'\\''");
    let cmd = format!("echo ran >> '{path_str}'");
    let res = mcp
        .tool_ok(
            "run-command",
            json!({"paneId": "%0", "command": cmd, "timeoutSeconds": 0.4}),
        )
        .await;
    assert_eq!(res["timed_out"], true);
    assert_eq!(res["exit_status"], Value::Null);
    assert_eq!(res["receipt_source"], "timeout_unconfirmed");
    assert_eq!(res["output_complete"], false);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );
}

#[tokio::test]
async fn non_shell_foreground_refuses_tracked_delivery() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("non_shell_srv");
    env.cli_at_ok(
        &sock,
        &[
            "new-session",
            "-d",
            "-s",
            "proc",
            "-x",
            "100",
            "-y",
            "30",
            "sleep 30",
        ],
    );
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;
    let panes = mcp.tool_ok("list-panes", json!({})).await;
    let proc_pane = panes["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] != "%0")
        .map(|p| p["id"].as_str().unwrap().to_string())
        .unwrap_or_else(|| "%1".to_string());

    for tool in ["run-command", "execute-command"] {
        let args = if tool == "run-command" {
            json!({"paneId": proc_pane, "command": "echo should-not-run"})
        } else {
            json!({"paneId": proc_pane, "command": "echo should-not-run", "rawMode": false})
        };
        let err = mcp.tool_err(tool, args).await;
        assert_eq!(
            err["_meta"]["tmuxMcp/errorType"], "invalid_parameter",
            "{err}"
        );
    }
}

#[tokio::test]
async fn async_unique_markers_exit_codes_raw_and_send_failure_registry() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("async_srv");
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    let first = mcp
        .tool_ok(
            "execute-command",
            json!({"paneId": "%0", "command": "printf 'async-A\\n'"}),
        )
        .await;
    let id1 = first["command_id"].as_str().unwrap();
    let r1 = poll_async_done(&mut mcp, id1).await;
    assert_eq!(r1["status"], "completed");
    assert_eq!(r1["exit_code"], 0);
    assert!(r1["result"].as_str().unwrap().contains("async-A"), "{r1}");

    let second = mcp
        .tool_ok(
            "execute-command",
            json!({"paneId": "%0", "command": "printf 'async-B %s\\n' \"x y\"; exit 7"}),
        )
        .await;
    let id2 = second["command_id"].as_str().unwrap();
    let r2 = poll_async_done(&mut mcp, id2).await;
    assert_eq!(r2["status"], "error");
    assert_eq!(r2["exit_code"], 7);
    let text2 = r2["result"].as_str().unwrap();
    assert!(text2.contains("async-B x y"), "{text2}");
    assert!(
        !text2.contains("async-A"),
        "old screen leaked into async result: {text2}"
    );

    let raw = mcp
        .tool_ok(
            "execute-command",
            json!({"paneId": "%0", "command": "printf raw-only\\n", "rawMode": true}),
        )
        .await;
    assert_eq!(raw["raw_mode"], true);
    let rid = raw["command_id"].as_str().unwrap();
    let raw_status = mcp
        .tool_ok("get-command-result", json!({"commandId": rid}))
        .await;
    assert!(raw_status["result"]
        .as_str()
        .unwrap()
        .contains("Status tracking unavailable"));

    let failing_send = env.write_fake_tmux(
        "fake_send_fail.sh",
        &r#"#!/bin/sh
for a in "$@"; do
  if [ "$a" = "send-keys" ]; then
    echo "simulated send failure" >&2
    exit 2
  fi
done
exec "__TMUX_BIN__" "$@"
"#
        .replace("__TMUX_BIN__", &env.tmux_bin),
    );
    let client = TmuxClient::new(failing_send.to_str().unwrap());
    let registry = Arc::new(CommandRegistry::new(32, 60));
    let target = TmuxTarget {
        socket: Some(TmuxSocket::Path(sock.to_string_lossy().to_string())),
    };
    let outcome = command::execute_command(
        registry.clone(),
        &client,
        target,
        "%0".to_string(),
        "echo never-delivered".to_string(),
        false,
        false,
        ShellType::Bash,
        false,
    )
    .await;
    assert!(outcome.is_err());
    assert!(
        registry
            .list_active()
            .iter()
            .all(|e| e.status != CommandStatus::Pending),
        "send failure left a Pending registration"
    );
}

#[tokio::test]
async fn async_pane_gone_and_server_restart_report_unknown_outcome() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("async_gone_srv");
    env.add_session(&sock, "victim");
    let victim_pane = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", "victim", "#{pane_id}"],
    );
    let mut mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    let started = mcp
        .tool_ok(
            "execute-command",
            json!({"paneId": victim_pane, "command": "sleep 30"}),
        )
        .await;
    let cid = started["command_id"].as_str().unwrap().to_string();
    assert!(env
        .cli_at(&sock, &["kill-pane", "-t", &victim_pane])
        .status
        .success());
    let done = poll_async_done(&mut mcp, &cid).await;
    assert_eq!(done["status"], "error");
    assert_eq!(done["exit_code"], Value::Null);
    assert!(
        done["result"].as_str().unwrap().contains("unknown"),
        "{done}"
    );

    let started2 = mcp
        .tool_ok(
            "execute-command",
            json!({"paneId": "%0", "command": "sleep 30"}),
        )
        .await;
    let cid2 = started2["command_id"].as_str().unwrap().to_string();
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
    assert!(out.status.success());

    let restarted_result = mcp
        .tool_ok("get-command-result", json!({"commandId": cid2}))
        .await;
    assert_eq!(restarted_result["status"], "error");
    assert_eq!(restarted_result["exit_code"], Value::Null);
    assert!(restarted_result["result"]
        .as_str()
        .unwrap()
        .contains("unknown"));
}

#[tokio::test]
async fn concurrent_same_pane_serialized_and_different_panes_parallel() {
    let env = IsolatedTmux::new();
    let sock = env.start_server("conc_srv");
    env.add_session(&sock, "second");
    let second_pane = env.cli_at_ok(
        &sock,
        &["display-message", "-p", "-t", "second", "#{pane_id}"],
    );
    let mcp = env
        .spawn_mcp(&[("TMUX_MCP_SOCKET_PATH", sock.to_str().unwrap())])
        .await;

    let t0 = Instant::now();
    let (a, b) = tokio::join!(
        tool_ok_via(
            &mcp.client,
            &mcp.base_url,
            101,
            "run-command",
            json!({"paneId": "%0", "command": "printf 'PANE-A1\\n'; sleep 0.35; printf 'PANE-A2\\n'", "timeoutSeconds": 8.0})
        ),
        tool_ok_via(
            &mcp.client,
            &mcp.base_url,
            102,
            "run-command",
            json!({"paneId": second_pane, "command": "sleep 0.35; printf 'PANE-B1\\n'", "timeoutSeconds": 8.0})
        )
    );
    assert!(
        t0.elapsed() < Duration::from_millis(650),
        "different panes serialized: {:?}",
        t0.elapsed()
    );
    assert!(a["output"].as_str().unwrap().contains("PANE-A1"));
    assert!(a["output"].as_str().unwrap().contains("PANE-A2"));
    assert!(b["output"].as_str().unwrap().contains("PANE-B1"));

    let (c1, c2) = tokio::join!(
        tool_ok_via(
            &mcp.client,
            &mcp.base_url,
            103,
            "run-command",
            json!({"paneId": "%0", "command": "sleep 0.1; printf 'FIRST-ONLY\\n'", "timeoutSeconds": 8.0})
        ),
        tool_ok_via(
            &mcp.client,
            &mcp.base_url,
            104,
            "run-command",
            json!({"paneId": "%0", "command": "printf 'SECOND-ONLY\\n'", "timeoutSeconds": 8.0})
        )
    );
    let o1 = c1["output"].as_str().unwrap();
    let o2 = c2["output"].as_str().unwrap();
    assert!(
        o1.contains("FIRST-ONLY") && !o1.contains("SECOND-ONLY"),
        "cross mix o1: {o1}"
    );
    assert!(
        o2.contains("SECOND-ONLY") && !o2.contains("FIRST-ONLY"),
        "cross mix o2: {o2}"
    );
}
