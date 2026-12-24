//! U04 · 验证只读查询不改变客户端 (R-T04 / S-T04 / AT-T04)
//!
//! Read-only verification through both MCP entry points, with two real isolated
//! tmux clients, a malicious pane title, timeout injection and process audit.
//! Production code is untouched.

#[path = "support/location.rs"]
pub mod fixture;
use fixture::*;
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PaneTarget {
    pane_id: String,
    window_id: String,
    title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClientState {
    client_name: String,
    session_id: String,
    window_id: String,
    pane_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum QueryOutcome {
    Ok { targets: Vec<PaneTarget> },
    Timeout(String),
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadOnlyVerdict {
    ReadOnly,
    SideEffectDetected(&'static str),
    MissingAudit,
    NonWhitelistedCall(Vec<String>),
}

fn parse_targets(rows: &[Value]) -> Option<Vec<PaneTarget>> {
    let mut targets = Vec::new();
    for row in rows {
        let pane = row["id"].as_str()?;
        let window = row["window_id"].as_str()?;
        if !valid_id('%', pane) || !valid_id('@', window) {
            return None;
        }
        targets.push(PaneTarget {
            pane_id: pane.into(),
            window_id: window.into(),
            title: row["title"].as_str()?.into(),
        });
    }
    targets.sort();
    Some(targets)
}

fn rpc_body_to_outcome(body: &Value) -> QueryOutcome {
    if body.pointer("/result/isError").and_then(|v| v.as_bool()) == Some(true) {
        let message = body
            .pointer("/result/content/0/text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        if message == "tmux command timed out after 10 seconds" {
            return QueryOutcome::Timeout(message);
        }
        return QueryOutcome::Unavailable(message);
    }
    if let Some(err) = body.get("error").filter(|e| !e.is_null()) {
        let message = err["message"].as_str().unwrap_or("").to_string();
        if message == "tmux command timed out after 10 seconds" {
            return QueryOutcome::Timeout(message);
        }
        return QueryOutcome::Unavailable(message);
    }
    let text = body
        .pointer("/result/content/0/text")
        .and_then(|t| t.as_str())
        .or_else(|| body.pointer("/content/0/text").and_then(|t| t.as_str()));
    let Some(text) = text else {
        return QueryOutcome::Unavailable("missing tool text".to_string());
    };

    match serde_json::from_str::<Vec<Value>>(text)
        .ok()
        .and_then(|rows| parse_targets(&rows))
    {
        Some(targets) => QueryOutcome::Ok { targets },
        None => QueryOutcome::Unavailable("invalid pane rows".into()),
    }
}

fn verify_readonly(
    before: &[ClientState],
    after: &[ClientState],
    audit_lines: &[Vec<String>],
) -> ReadOnlyVerdict {
    if before != after {
        return ReadOnlyVerdict::SideEffectDetected("client focus changed");
    }
    if audit_lines.is_empty() {
        return ReadOnlyVerdict::MissingAudit;
    }
    if let Some(line) = audit_lines.iter().find(|l| !allowed(l)) {
        return ReadOnlyVerdict::NonWhitelistedCall(line.clone());
    }
    ReadOnlyVerdict::ReadOnly
}

// ---------------------------------------------------------------------------
// Isolated environment, clients, shims and MCP process helpers.
// ---------------------------------------------------------------------------

impl IsolatedEnv {
    async fn client_states(&self) -> Result<Vec<ClientState>, String> {
        let out = self
            .tmux(&[
                "list-clients",
                "-F",
                "#{client_name} #{session_id} #{window_id} #{pane_id}",
            ])
            .await?;
        let mut states: Vec<ClientState> = out
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                let parts: Vec<&str> = line.split_whitespace().collect();
                let [client, session, window, pane] = parts.as_slice() else {
                    panic!("incomplete client state")
                };
                assert!(valid_id('$', session) && valid_id('@', window) && valid_id('%', pane));
                ClientState {
                    client_name: client.to_string(),
                    session_id: session.to_string(),
                    window_id: window.to_string(),
                    pane_id: pane.to_string(),
                }
            })
            .collect();
        states.sort_by(|a, b| a.client_name.cmp(&b.client_name));
        Ok(states)
    }
}

/// Two isolated real tmux clients attached via PTY.
struct IsolatedClients {
    child: Child,
}

impl IsolatedClients {
    async fn close(mut self) {
        drop(self.child.stdin.take());
        let status = timeout(DEADLINE, self.child.wait())
            .await
            .expect("PTY cleanup deadline")
            .unwrap();
        assert!(status.success(), "PTY cleanup: {status}");
    }
}

async fn attach_two_clients(env: &IsolatedEnv, session: &str) -> IsolatedClients {
    let script = r#"
import os, pty, sys, signal, select
tm, sess = sys.argv[1:3]
children = []
try:
    for _ in range(2):
        pid, fd = pty.fork()
        if pid == 0:
            os.execv(tm, [tm, "attach-session", "-t", sess])
        children.append((pid, fd))
    while True:
        ready, _, _ = select.select([0] + [fd for _,fd in children], [], [])
        if 0 in ready:
            break
        for fd in ready:
            if not os.read(fd, 4096):
                raise RuntimeError("PTY client exited")
finally:
    for pid, fd in children:
        os.close(fd)
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(pid,0)
"#;
    let mut cmd = Command::new("python3");
    cmd.args(["-c", script, &env.real_tmux, session])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", &env.home)
        .env("TMUX_TMPDIR", &env.tmux_tmpdir)
        .env("SHELL", "/bin/sh")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());

    let mut child = cmd.spawn().expect("spawn PTY holder");
    timeout(DEADLINE, async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "PTY holder exited before attach"
            );
            if env
                .client_states()
                .await
                .is_ok_and(|states| states.len() == 2)
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("two clients did not attach");
    IsolatedClients { child }
}

async fn panes(mcp: &IsolatedMcp, entry: Entry) -> QueryOutcome {
    let body = entry
        .call(mcp, "list-panes", json!({"windowId":"@0"}))
        .await;
    rpc_body_to_outcome(&body)
}
fn clean_call() -> Vec<String> {
    ["list-panes", "-t", "@0", "-F", PANES]
        .map(String::from)
        .to_vec()
}

// ---------------------------------------------------------------------------
// UT04 · timeout classification, tool whitelist, zero side effects.
// ---------------------------------------------------------------------------

#[test]
fn case_04_ut04_timeout_is_classified_and_not_a_match() {
    let timeout_body = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "error": {"code": -32000, "message": "tmux command timed out after 10 seconds"}
    });
    let outcome = rpc_body_to_outcome(&timeout_body);
    assert!(
        matches!(outcome, QueryOutcome::Timeout(_)),
        "timeout error must classify as Timeout, got {outcome:?}"
    );

    for message in [
        "probe deadline exceeded (15s)",
        "connection refused",
        "invalid json",
    ] {
        assert!(matches!(
            rpc_body_to_outcome(&json!({"error":{"message":message}})),
            QueryOutcome::Unavailable(_)
        ));
    }
    assert!(parse_targets(&[json!({"id":"%0"})]).is_none());

    // A successful list establishes visibility only.
    let ok_body = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "result": {"content": [{
            "type": "text",
            "text": serde_json::to_string(&vec![json!({
                "id": "%0", "window_id": "@0", "title": "t", "active": true
            })])
            .unwrap()
        }]}
    });
    let ok = rpc_body_to_outcome(&ok_body);
    assert!(matches!(ok, QueryOutcome::Ok { .. }));
}

#[test]
fn case_04_ut04_tool_and_subcommand_whitelist() {
    assert!(allowed(&clean_call()));
    for cmd in [
        "capture-pane",
        "send-keys",
        "execute-command",
        "ssh",
        "list-panes-extra",
    ] {
        let mut bad = clean_call();
        bad[0] = cmd.into();
        assert!(!allowed(&bad));
    }
    let mut chained = clean_call();
    chained.extend([";".into(), "select-window".into()]);
    assert!(!allowed(&chained));
    let mut bad = clean_call();
    bad[2] = "@0; select-window".into();
    assert!(!allowed(&bad));
}

#[test]
fn case_04_ut04_zero_side_effect_check_detects_focus_change() {
    let before = vec![ClientState {
        client_name: "/dev/ttys1".to_string(),
        session_id: "$0".to_string(),
        window_id: "@0".to_string(),
        pane_id: "%0".to_string(),
    }];
    let same = before.clone();
    let clean = vec![clean_call()];
    assert_eq!(
        verify_readonly(&before, &same, &[]),
        ReadOnlyVerdict::MissingAudit
    );
    assert_eq!(
        verify_readonly(&before, &same, &clean),
        ReadOnlyVerdict::ReadOnly
    );

    // Counterexample: focus changed once -> must NOT report read-only.
    let mut changed = before.clone();
    changed[0].window_id = "@1".to_string();
    changed[0].pane_id = "%1".to_string();
    assert_eq!(
        verify_readonly(&before, &changed, &clean),
        ReadOnlyVerdict::SideEffectDetected("client focus changed"),
        "one focus change must be detected"
    );
    // Counterexample: non-whitelisted tmux call detected.
    let dirty = vec![vec!["send-keys".to_string()]];
    assert!(matches!(
        verify_readonly(&before, &same, &dirty),
        ReadOnlyVerdict::NonWhitelistedCall(_)
    ));
}

// ---------------------------------------------------------------------------
// AT-T04 · two clients, malicious title, both entries, timeout injection.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_04_at_t04_readonly_two_clients_and_timeout_injection() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let socket_truth = env
        .tmux(&["display-message", "-p", "#{socket_path}"])
        .await
        .expect("socket truth");
    assert_eq!(socket_truth, env.socket.display().to_string());
    let marker = env.root.join("pwned-marker");
    let malicious_title = format!(
        "evil; touch '{}' $(touch '{}')",
        marker.display(),
        marker.display()
    );
    env.tmux(&["select-pane", "-t", "%0", "-T", &malicious_title])
        .await
        .expect("set malicious title");
    let shims = env.shims("normal", false);
    let clients = attach_two_clients(&env, "sample").await;
    let before_clients = env.client_states().await.expect("client states before");
    assert_eq!(before_clients.len(), 2, "two isolated clients attached");
    let mcp = spawn_mcp(&env, &shims).await;

    // Both entries perform the same read-only query on @0.
    let http_outcome = panes(&mcp, Entry::Rpc).await;
    assert_eq!(env.client_states().await.unwrap(), before_clients);
    let legacy_outcome = panes(&mcp, Entry::Legacy).await;
    let http_targets = match &http_outcome {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("HTTP entry failed: {other:?}"),
    };
    let legacy_targets = match &legacy_outcome {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("legacy tools handler failed: {other:?}"),
    };
    assert_eq!(
        http_targets, legacy_targets,
        "both entries return same target set"
    );
    assert!(http_targets.iter().any(|t| t.pane_id == "%0"));
    assert!(http_targets.iter().any(|t| t.title.contains("evil; touch")));
    assert!(!marker.exists(), "malicious title must never execute");

    let after_clients = env.client_states().await.expect("client states after");
    assert_eq!(
        before_clients, after_clients,
        "focus unchanged after queries"
    );
    let audit_lines = audit(&shims);
    assert!(!audit_lines.is_empty(), "process audit captured tmux calls");
    assert_eq!(
        verify_readonly(&before_clients, &after_clients, &audit_lines),
        ReadOnlyVerdict::ReadOnly,
        "queries must be read-only with whitelisted tmux subcommands: {audit_lines:?}"
    );

    assert_eq!(audit_lines.len(), 2);
    assert!(audit_lines
        .iter()
        .all(|call| { call.len() == 5 && call[..4] == clean_call()[..4] && allowed(call) }));
    let hang_dir = env.shims("hang", true);
    let hang_mcp = spawn_mcp(&env, &hang_dir).await;
    let probe = |entry: Entry| {
        let server = &hang_mcp;
        async move {
            let start = Instant::now();
            let body = entry
                .call(server, "list-panes", json!({"windowId":"@0"}))
                .await;
            let elapsed = start.elapsed();
            assert!(
                (Duration::from_secs(10)..DEADLINE).contains(&elapsed),
                "{entry:?}: {elapsed:?}"
            );
            match entry {
                Entry::Rpc => assert_eq!(body["result"]["isError"], true, "{body}"),
                Entry::Legacy => assert_eq!(body["error"]["code"], 400, "{body}"),
            }
            assert!(
                matches!(rpc_body_to_outcome(&body), QueryOutcome::Timeout(_)),
                "{body}"
            );
        }
    };
    tokio::join!(probe(Entry::Rpc), probe(Entry::Legacy));
    drop(hang_mcp);
    let hang_lines = audit(&hang_dir);
    assert_eq!(hang_lines.len(), 2);
    assert!(hang_lines
        .iter()
        .all(|call| { call.len() == 5 && call[..4] == clean_call()[..4] && allowed(call) }));
    let after = env.client_states().await.unwrap();
    assert_eq!(
        verify_readonly(&before_clients, &after, &hang_lines),
        ReadOnlyVerdict::ReadOnly
    );
    assert!(!marker.exists());
    clients.close().await;
}

// ---------------------------------------------------------------------------
// IT04 · real host + MCP both entries, process audit and client state.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_04_it04_real_host_and_mcp_entry_parity() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    env.tmux(&["new-window", "-t", "$0", "-n", "second"])
        .await
        .expect("create second window");
    let marker = env.root.join("pwned-it");
    let malicious_title = format!("x; touch '{}'", marker.display());
    env.tmux(&["select-pane", "-t", "%0", "-T", &malicious_title])
        .await
        .expect("set malicious title");
    let shims = env.shims("normal", false);
    let clients = attach_two_clients(&env, "sample").await;
    let before_clients = env.client_states().await.expect("client states before");
    let mcp = spawn_mcp(&env, &shims).await;

    // initialize + tools/list via actual HTTP entry.
    let init = rpc(
        &mcp.base_url,
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "location-readonly-it", "version": "0.1.0"}
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "tmux-mcp-server");
    let tools = rpc(&mcp.base_url, 2, "tools/list", json!({})).await;
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"list-panes"));

    // Read-only layers via both entries, compared to independent truth.
    let truth = env
        .tmux(&[
            "list-panes",
            "-a",
            "-F",
            "#{session_id}\t#{window_id}\t#{pane_id}\t#{pane_pid}",
        ])
        .await
        .expect("truth");
    let http_panes = panes(&mcp, Entry::Rpc).await;
    let legacy_panes = panes(&mcp, Entry::Legacy).await;
    let http_targets = match &http_panes {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("HTTP list-panes failed: {other:?}"),
    };
    let legacy_targets = match &legacy_panes {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("legacy list-panes failed: {other:?}"),
    };
    assert_eq!(http_targets, legacy_targets);
    let mut truth_panes_at_0: Vec<String> = truth
        .lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            (parts.get(1) == Some(&"@0")).then(|| parts[2].to_string())
        })
        .collect();
    truth_panes_at_0.sort();
    let entry_ids: Vec<String> = http_targets.iter().map(|t| t.pane_id.clone()).collect();
    assert_eq!(
        entry_ids, truth_panes_at_0,
        "entry target set equals double-checked truth"
    );

    for entry in [Entry::Rpc, Entry::Legacy] {
        let sessions = entry.rows(&mcp, "list-sessions", json!({})).await;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], "$0");
        let windows = entry
            .rows(&mcp, "list-windows", json!({"sessionId":sessions[0]["id"]}))
            .await;
        let mut ids: Vec<_> = windows.iter().map(|w| w["id"].as_str().unwrap()).collect();
        ids.sort();
        assert_eq!(ids, ["@0", "@1"]);
    }

    let after_clients = env.client_states().await.expect("client states after");
    let audit_lines = audit(&shims);
    assert_eq!(
        verify_readonly(&before_clients, &after_clients, &audit_lines),
        ReadOnlyVerdict::ReadOnly,
        "process audit and client state must stay read-only: {audit_lines:?}"
    );
    assert_eq!(audit_lines.len(), 6);
    assert!(!marker.exists());
    clients.close().await;
}
