//! U03 · 识别移动与过期的历史 pane (R-T03 / S-T03 / AT-T03)
//!
//! Read-only verification of historical pane snapshots against the live tmux
//! relation graph. Production code is untouched.

#[path = "support/location.rs"]
pub mod fixture;
use fixture::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Relation {
    session_id: String,
    window_id: String,
    pane_id: String,
}

#[derive(Debug, Clone)]
struct HistorySnapshot {
    socket: String,
    server_pid: u32,
    server_start_time: u64,
    relations: Vec<Relation>,
    pane_pids: BTreeMap<String, u32>,
}

#[derive(Debug, Clone)]
struct CurrentState {
    socket: String,
    server_pid: Option<u32>,
    server_start_time: Option<u64>,
    relations: Vec<Relation>,
    pane_pids: BTreeMap<String, u32>,
    read_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HistoryVerdict {
    Live {
        relations: Vec<Relation>,
        moved: bool,
    },
    StaleIdentity(&'static str),
    Unmatched,
    InsufficientEvidence(&'static str),
    Unavailable(String),
}

fn sorted_relations(mut relations: Vec<Relation>) -> Vec<Relation> {
    relations.sort();
    relations.dedup();
    relations
}

fn evaluate_history(
    old: &HistorySnapshot,
    current: &CurrentState,
    target_pane: &str,
) -> HistoryVerdict {
    if let Some(err) = &current.read_error {
        return HistoryVerdict::Unavailable(err.clone());
    }
    let Some(server_pid) = current.server_pid else {
        return HistoryVerdict::InsufficientEvidence("missing server_pid in MCP result");
    };
    let Some(server_start_time) = current.server_start_time else {
        return HistoryVerdict::InsufficientEvidence("missing server identity evidence");
    };
    if old.socket.is_empty()
        || current.socket.is_empty()
        || old.server_pid == 0
        || old.server_start_time == 0
    {
        return HistoryVerdict::InsufficientEvidence("incomplete server identity");
    }
    if server_pid != old.server_pid
        || server_start_time != old.server_start_time
        || current.socket != old.socket
    {
        return HistoryVerdict::StaleIdentity("server identity changed");
    }
    let live: Vec<Relation> = current
        .relations
        .iter()
        .filter(|r| r.pane_id == target_pane)
        .cloned()
        .collect();
    if live.is_empty() {
        return HistoryVerdict::Unmatched;
    }
    let old_pane_pid = old
        .pane_pids
        .get(target_pane)
        .copied()
        .filter(|pid| *pid > 0);
    let live_pane_pid = current
        .pane_pids
        .get(target_pane)
        .copied()
        .filter(|pid| *pid > 0);
    if live_pane_pid.is_none() {
        return HistoryVerdict::InsufficientEvidence("missing pane_pid in MCP result");
    }
    if old_pane_pid.is_none() || !old.relations.iter().any(|r| r.pane_id == target_pane) {
        return HistoryVerdict::InsufficientEvidence("missing historical pane identity");
    }
    if old_pane_pid != live_pane_pid {
        return HistoryVerdict::StaleIdentity("pane pid conflict");
    }
    let old_relations: Vec<Relation> = sorted_relations(
        old.relations
            .iter()
            .filter(|r| r.pane_id == target_pane)
            .cloned()
            .collect(),
    );
    let live = sorted_relations(live);
    HistoryVerdict::Live {
        moved: old_relations != live,
        relations: live,
    }
}

fn parse_truth(output: &str) -> (String, u32, u64, Vec<Relation>, BTreeMap<String, u32>) {
    let mut relations = Vec::new();
    let mut pane_pids = BTreeMap::new();
    let mut socket = String::new();
    let mut server_pid = 0u32;
    let mut start_time = 0u64;
    for line in output.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 7, "unexpected truth line: {line:?}");
        if socket.is_empty() {
            socket = parts[0].to_string();
            server_pid = parts[1].parse().expect("server pid");
            start_time = parts[2].parse().expect("start_time");
        }
        let pane_pid: u32 = parts[6].parse().expect("pane pid");
        relations.push(Relation {
            session_id: parts[3].to_string(),
            window_id: parts[4].to_string(),
            pane_id: parts[5].to_string(),
        });
        pane_pids.insert(parts[5].to_string(), pane_pid);
    }
    (socket, server_pid, start_time, relations, pane_pids)
}

// ---------------------------------------------------------------------------
// Isolated environment and MCP process helpers.
// ---------------------------------------------------------------------------

impl IsolatedEnv {
    async fn truth(
        &self,
    ) -> Result<(String, u32, u64, Vec<Relation>, BTreeMap<String, u32>), String> {
        let out = self
            .tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{socket_path}\t#{pid}\t#{start_time}\t#{session_id}\t#{window_id}\t#{pane_id}\t#{pane_pid}",
            ])
            .await?;
        Ok(parse_truth(&out))
    }

    async fn snapshot(&self) -> Result<HistorySnapshot, String> {
        let (socket, server_pid, server_start_time, relations, pane_pids) = self.truth().await?;
        Ok(HistorySnapshot {
            socket,
            server_pid,
            server_start_time,
            relations: sorted_relations(relations),
            pane_pids,
        })
    }

    async fn kill_own_server(&self) {
        self.tmux(&["kill-server"])
            .await
            .expect("stop private server");
    }
}

struct McpLayers {
    sessions: Vec<Value>,
    windows_by_session: BTreeMap<String, Vec<Value>>,
    panes_by_window: BTreeMap<String, Vec<Value>>,
    relations: Vec<Relation>,
}

async fn query_mcp_layers(mcp: &IsolatedMcp, entry: Entry) -> McpLayers {
    tokio::time::timeout(DEADLINE, read_layers(mcp, entry))
        .await
        .expect("layer probe deadline")
}
async fn read_layers(mcp: &IsolatedMcp, entry: Entry) -> McpLayers {
    let init = rpc(
        &mcp.base_url,
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "location-history-it", "version": "0.1.0"}
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "tmux-mcp-server");
    let tools = rpc(&mcp.base_url, 2, "tools/list", json!({})).await;
    for name in ["list-sessions", "list-windows", "list-panes"] {
        assert!(tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name));
    }
    let sessions = entry.rows(mcp, "list-sessions", json!({})).await;
    let mut windows_by_session = BTreeMap::new();
    let mut panes_by_window = BTreeMap::new();
    let mut relations = Vec::new();
    for session in &sessions {
        let session_id = session["id"].as_str().expect("session id").to_string();
        assert!(valid_id('$', &session_id));
        let windows = entry
            .rows(mcp, "list-windows", json!({"sessionId": session_id}))
            .await;
        for window in &windows {
            let window_id = window["id"].as_str().expect("window id").to_string();
            assert!(valid_id('@', &window_id));
            assert_eq!(window["session_id"], session_id);
            let panes = entry
                .rows(mcp, "list-panes", json!({"windowId": window_id}))
                .await;
            for pane in &panes {
                assert_eq!(pane["window_id"], window_id);
                relations.push(Relation {
                    session_id: session_id.clone(),
                    window_id: window_id.clone(),
                    pane_id: pane["id"].as_str().expect("pane id").to_string(),
                });
            }
            panes_by_window.insert(window_id, panes);
        }
        windows_by_session.insert(session_id, windows);
    }
    McpLayers {
        sessions,
        windows_by_session,
        panes_by_window,
        relations: sorted_relations(relations),
    }
}

fn current_from_mcp(relations: Vec<Relation>) -> CurrentState {
    CurrentState {
        socket: String::new(),
        server_pid: None,
        server_start_time: None,
        relations,
        pane_pids: BTreeMap::new(),
        read_error: None,
    }
}

// ---------------------------------------------------------------------------
// UT03 · window change, candidate ordering, PID conflict.
// ---------------------------------------------------------------------------

fn sample_snapshot() -> HistorySnapshot {
    HistorySnapshot {
        socket: "/tmp/example/s".to_string(),
        server_pid: 401,
        server_start_time: 1000,
        relations: vec![Relation {
            session_id: "$0".to_string(),
            window_id: "@0".to_string(),
            pane_id: "%0".to_string(),
        }],
        pane_pids: BTreeMap::from([("%0".to_string(), 402)]),
    }
}

#[test]
fn case_03_ut03_incomplete_history_cannot_match() {
    let old = sample_snapshot();
    let current = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(old.server_pid),
        server_start_time: Some(old.server_start_time),
        relations: old.relations.clone(),
        pane_pids: old.pane_pids.clone(),
        read_error: None,
    };
    for partial in [
        HistorySnapshot {
            pane_pids: BTreeMap::new(),
            ..old.clone()
        },
        HistorySnapshot {
            relations: vec![],
            ..old.clone()
        },
        HistorySnapshot {
            socket: String::new(),
            ..old.clone()
        },
    ] {
        assert!(matches!(
            evaluate_history(&partial, &current, "%0"),
            HistoryVerdict::InsufficientEvidence(_)
        ));
    }
}

#[test]
fn case_03_ut03_window_change_shows_only_live_relation() {
    let old = sample_snapshot();
    let current = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(old.server_pid),
        server_start_time: Some(old.server_start_time),
        relations: vec![Relation {
            session_id: "$0".to_string(),
            window_id: "@1".to_string(),
            pane_id: "%0".to_string(),
        }],
        pane_pids: BTreeMap::from([("%0".to_string(), 402)]),
        read_error: None,
    };
    assert_eq!(
        evaluate_history(&old, &current, "%0"),
        HistoryVerdict::Live {
            relations: vec![Relation {
                session_id: "$0".to_string(),
                window_id: "@1".to_string(),
                pane_id: "%0".to_string(),
            }],
            moved: true,
        },
        "moved pane must show only the live @1 relation"
    );
    // Counterexample shape: unchanged relation is not flagged moved.
    let unchanged = CurrentState {
        relations: old.relations.clone(),
        ..current
    };
    assert!(matches!(
        evaluate_history(&old, &unchanged, "%0"),
        HistoryVerdict::Live { moved: false, .. }
    ));
}

#[test]
fn case_03_ut03_candidate_relation_ordering_is_deterministic() {
    let old = sample_snapshot();
    let rel = |session: &str, window: &str| Relation {
        session_id: session.to_string(),
        window_id: window.to_string(),
        pane_id: "%0".to_string(),
    };
    let forward = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(old.server_pid),
        server_start_time: Some(old.server_start_time),
        relations: vec![rel("$0", "@1"), rel("$1", "@1"), rel("$0", "@0")],
        pane_pids: BTreeMap::from([("%0".to_string(), 402)]),
        read_error: None,
    };
    let reversed = CurrentState {
        relations: forward.relations.iter().rev().cloned().collect(),
        ..forward.clone()
    };
    let expected = vec![rel("$0", "@0"), rel("$0", "@1"), rel("$1", "@1")];
    match evaluate_history(&old, &forward, "%0") {
        HistoryVerdict::Live { relations, .. } => assert_eq!(relations, expected),
        other => panic!("expected Live, got {other:?}"),
    }
    match evaluate_history(&old, &reversed, "%0") {
        HistoryVerdict::Live { relations, .. } => assert_eq!(relations, expected),
        other => panic!("expected Live, got {other:?}"),
    }
    // Counterexample: a single relation list omits linked relations; multiple links all listed.
    assert_eq!(expected.len(), 3);
}

#[test]
fn case_03_ut03_pid_conflict_is_rejected() {
    let old = sample_snapshot();
    let current = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(old.server_pid),
        server_start_time: Some(old.server_start_time),
        relations: old.relations.clone(),
        pane_pids: BTreeMap::from([("%0".to_string(), 9999)]),
        read_error: None,
    };
    assert_eq!(
        evaluate_history(&old, &current, "%0"),
        HistoryVerdict::StaleIdentity("pane pid conflict")
    );
    // Counterexample: matching pane PID is live.
    let matching = CurrentState {
        pane_pids: BTreeMap::from([("%0".to_string(), 402)]),
        ..current
    };
    assert!(matches!(
        evaluate_history(&old, &matching, "%0"),
        HistoryVerdict::Live { .. }
    ));
}

// ---------------------------------------------------------------------------
// AT-T03 · move, linked window, restart with reused socket path.
// ---------------------------------------------------------------------------

// Exercise both U04 transports against the same U03 snapshot. Keep the two
// verdicts separate: the server identity is only observable via direct tmux.
async fn compare_entries(mcp: &IsolatedMcp, old: &HistorySnapshot, truth: &CurrentState) {
    for entry in [Entry::Rpc, Entry::Legacy] {
        let before = audit(&mcp.dir).len();
        let layers = query_mcp_layers(mcp, entry).await;
        let count = 1
            + layers.sessions.len()
            + layers
                .windows_by_session
                .values()
                .map(Vec::len)
                .sum::<usize>();
        assert_eq!(audit(&mcp.dir).len(), before + count);
        assert_eq!(layers.relations, truth.relations);
        assert!(layers
            .sessions
            .iter()
            .all(|r| r.get("server_pid").is_none() && r.get("start_time").is_none()));
        assert!(layers
            .windows_by_session
            .values()
            .flatten()
            .all(|r| r.get("server_pid").is_none()));
        assert!(layers
            .panes_by_window
            .values()
            .flatten()
            .all(|r| r.get("server_pid").is_none() && r.get("pane_pid").is_none()));
        let observed = current_from_mcp(layers.relations);
        assert!(matches!(
            evaluate_history(old, &observed, "%0"),
            HistoryVerdict::InsufficientEvidence(_)
        ));
        // A negative identity check is conclusive even when the entry reuses %0.
        // A live tmux relation alone cannot establish an MCP identity.
        let verdict = match evaluate_history(old, truth, "%0") {
            HistoryVerdict::Live { .. } => evaluate_history(old, &observed, "%0"),
            other => other,
        };
        if truth.server_pid != Some(old.server_pid) {
            assert_eq!(
                verdict,
                HistoryVerdict::StaleIdentity("server identity changed")
            );
        } else {
            assert!(matches!(verdict, HistoryVerdict::InsufficientEvidence(_)));
        }
    }
}

#[tokio::test]
async fn case_03_at_t03_move_linked_window_and_restart_invalidation() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    env.tmux(&["new-window", "-t", "$0", "-n", "second"])
        .await
        .expect("create second window");
    let old = env.snapshot().await.expect("old snapshot");
    assert_eq!(old.relations.len(), 2, "two windows before move");
    assert_eq!(old.socket, env.socket.display().to_string());
    assert!(old.server_start_time > 0);

    let mcp = spawn_mcp(&env, &env.shims("dual", false)).await;
    // Move %0 from @0 into @1 (split @1 first to get a target pane).
    let split = env
        .tmux(&["split-window", "-h", "-t", "@1", "-P", "-F", "#{pane_id}"])
        .await
        .expect("split target window");
    env.tmux(&["join-pane", "-s", "%0", "-t", &split])
        .await
        .expect("move pane %0");
    let (moved_socket, moved_pid, moved_start, moved_relations, moved_pids) =
        env.truth().await.expect("truth after move");
    assert_eq!(moved_pid, old.server_pid);
    let current = CurrentState {
        socket: moved_socket,
        server_pid: Some(moved_pid),
        server_start_time: Some(moved_start),
        relations: sorted_relations(moved_relations.clone()),
        pane_pids: moved_pids.clone(),
        read_error: None,
    };
    compare_entries(&mcp, &old, &current).await;
    match evaluate_history(&old, &current, "%0") {
        HistoryVerdict::Live { relations, moved } => {
            assert!(moved, "pane moved from @0 to @1");
            assert_eq!(
                relations,
                vec![Relation {
                    session_id: "$0".to_string(),
                    window_id: "@1".to_string(),
                    pane_id: "%0".to_string(),
                }],
                "only live relation @1 shown, old @0 not included"
            );
        }
        other => panic!("expected Live after move, got {other:?}"),
    }

    // Link window @1 into a second session: all multiple relations listed.
    env.tmux(&[
        "new-session",
        "-d",
        "-s",
        "sample2",
        "-x",
        "100",
        "-y",
        "30",
    ])
    .await
    .expect("create second session");
    env.tmux(&["link-window", "-s", "sample:@1", "-t", "sample2:1"])
        .await
        .expect("link window");
    let (linked_socket, linked_pid, linked_start, linked_relations, linked_pids) =
        env.truth().await.expect("truth after link");
    let linked_current = CurrentState {
        socket: linked_socket,
        server_pid: Some(linked_pid),
        server_start_time: Some(linked_start),
        relations: sorted_relations(linked_relations),
        pane_pids: linked_pids,
        read_error: None,
    };
    compare_entries(&mcp, &old, &linked_current).await;
    match evaluate_history(&old, &linked_current, "%0") {
        HistoryVerdict::Live { relations, moved } => {
            assert!(moved);
            assert_eq!(
                relations,
                vec![
                    Relation {
                        session_id: "$0".to_string(),
                        window_id: "@1".to_string(),
                        pane_id: "%0".to_string(),
                    },
                    Relation {
                        session_id: "$1".to_string(),
                        window_id: "@1".to_string(),
                        pane_id: "%0".to_string(),
                    },
                ],
                "linked window must list all relations"
            );
        }
        other => panic!("expected Live with linked relations, got {other:?}"),
    }

    // Unmatched target: no default fallback to %0.
    let missing = CurrentState {
        relations: linked_current.relations.clone(),
        ..linked_current.clone()
    };
    assert_eq!(
        evaluate_history(&old, &missing, "%99"),
        HistoryVerdict::Unmatched
    );

    // Terminate own server and reuse the same socket path.
    let before_restart_pid = linked_pid;

    env.kill_own_server().await;
    for entry in [Entry::Rpc, Entry::Legacy] {
        let baseline = audit(&mcp.dir).len();
        let body = entry.call(&mcp, "list-sessions", json!({})).await;
        let message = match entry {
            Entry::Rpc => {
                assert_eq!(body["result"]["isError"], true, "{body}");
                body["result"]["content"][0]["text"]
                    .as_str()
                    .expect("tool error text")
                    .to_string()
            }
            Entry::Legacy => {
                assert!(body.get("result").is_none(), "{body}");
                assert!(matches!(body["error"]["code"].as_u64(), Some(500 | 503)));
                body["error"]["message"]
                    .as_str()
                    .expect("socket error")
                    .to_string()
            }
        };
        assert!(
            message.contains("not running")
                || message.contains("No such file")
                || message == "Internal server error",
            "{body}"
        );
        let calls = audit(&mcp.dir);
        assert_eq!(calls.len(), baseline + 1);
        assert_eq!(calls[baseline][0], "list-sessions");
    }
    env.start_server("sample")
        .await
        .expect("restart tmux server");
    let (new_socket, new_pid, new_creation, new_relations, new_pids) =
        env.truth().await.expect("truth after restart");
    assert_ne!(
        new_pid, before_restart_pid,
        "server PID must change on restart"
    );
    assert!(new_creation > 0);
    assert_eq!(new_socket, old.socket);
    let restarted = CurrentState {
        socket: new_socket,
        server_pid: Some(new_pid),
        server_start_time: Some(new_creation),
        relations: sorted_relations(new_relations.clone()),
        pane_pids: new_pids,
        read_error: None,
    };
    assert!(
        new_relations.iter().any(|r| r.pane_id == "%0"),
        "new server reuses pane id %0"
    );
    assert_eq!(
        evaluate_history(&old, &restarted, "%0"),
        HistoryVerdict::StaleIdentity("server identity changed"),
        "old server record must be stale on reused path, never matched by ids/name"
    );
    compare_entries(&mcp, &old, &restarted).await;
    // Unmatched target after restart must never fall back to a live match.
    assert!(
        !matches!(
            evaluate_history(&old, &restarted, "%99"),
            HistoryVerdict::Live { .. }
        ),
        "unknown target after restart must not produce a live association"
    );
}

// ---------------------------------------------------------------------------
// IT03 · real host + MCP evidence comparison.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_03_it03_real_host_and_mcp_evidence() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    env.tmux(&["new-window", "-t", "$0", "-n", "second"])
        .await
        .expect("create second window");
    let old = env.snapshot().await.expect("old snapshot");
    let shim_dir = env.shims("history", false);
    let mcp = spawn_mcp(&env, &shim_dir).await;

    let before = query_mcp_layers(&mcp, Entry::Rpc).await;
    let truth_before = env.truth().await.expect("truth before");
    assert_eq!(before.sessions.len(), 1);
    assert_eq!(
        before.relations,
        sorted_relations(truth_before.3.clone()),
        "MCP relation graph equals independent truth before move"
    );
    // Explicit field gaps on all MCP rows.
    for session in &before.sessions {
        assert!(session.get("server_pid").is_none());
    }
    for window in before.windows_by_session.values().flatten() {
        assert!(window.get("server_pid").is_none());
    }
    for pane in before.panes_by_window.values().flatten() {
        assert!(pane.get("server_pid").is_none());
        assert!(pane.get("pane_pid").is_none());
    }

    // MCP-only evidence cannot establish server identity -> explicit gap.
    let mcp_current = current_from_mcp(before.relations.clone());
    assert_eq!(
        evaluate_history(&old, &mcp_current, "%0"),
        HistoryVerdict::InsufficientEvidence("missing server_pid in MCP result")
    );

    // Move pane %0 into @1 and compare again.
    let split = env
        .tmux(&["split-window", "-h", "-t", "@1", "-P", "-F", "#{pane_id}"])
        .await
        .expect("split target window");
    env.tmux(&["join-pane", "-s", "%0", "-t", &split])
        .await
        .expect("move pane");
    let after = query_mcp_layers(&mcp, Entry::Rpc).await;
    let truth_after = env.truth().await.expect("truth after");
    assert_eq!(
        after.relations,
        sorted_relations(truth_after.3.clone()),
        "MCP relation graph equals independent truth after move"
    );
    let truth_current = CurrentState {
        socket: truth_after.0,
        server_pid: Some(truth_after.1),
        server_start_time: Some(truth_after.2),
        relations: sorted_relations(truth_after.3.clone()),
        pane_pids: truth_after.4.clone(),
        read_error: None,
    };
    match evaluate_history(&old, &truth_current, "%0") {
        HistoryVerdict::Live { relations, moved } => {
            assert!(moved);
            assert_eq!(relations[0].window_id, "@1");
        }
        other => panic!("expected Live, got {other:?}"),
    }
    // Missing pane PID in MCP rows is reported as a gap, not silently filled.
    assert!(after
        .panes_by_window
        .values()
        .flatten()
        .all(|p| p.get("pane_pid").is_none()));
}

// ---------------------------------------------------------------------------
// Risk: reused old identifiers must not become the new target.
// ---------------------------------------------------------------------------

#[test]
fn case_03_risk_reused_identifiers_after_restart_are_stale() {
    let old = sample_snapshot();
    let reused = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(old.server_pid + 1),
        server_start_time: Some(old.server_start_time + 60),
        relations: old.relations.clone(),
        pane_pids: old.pane_pids.clone(),
        read_error: None,
    };
    assert_eq!(
        evaluate_history(&old, &reused, "%0"),
        HistoryVerdict::StaleIdentity("server identity changed")
    );
    // Socket path unchanged, start_time changed -> still stale.
    let same_pid_new_creation = CurrentState {
        server_pid: Some(old.server_pid),
        server_start_time: Some(old.server_start_time + 1),
        ..reused.clone()
    };
    assert_eq!(
        evaluate_history(&old, &same_pid_new_creation, "%0"),
        HistoryVerdict::StaleIdentity("server identity changed")
    );
    // Read timeout must stop and never fall back.
    let timed_out = CurrentState {
        read_error: Some("probe deadline exceeded (15s)".to_string()),
        ..reused
    };
    assert_eq!(
        evaluate_history(&old, &timed_out, "%0"),
        HistoryVerdict::Unavailable("probe deadline exceeded (15s)".to_string())
    );
}
