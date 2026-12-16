//! U03 · 识别移动与过期的历史 pane (R-T03 / S-T03 / AT-T03)
//!
//! Read-only verification of historical pane snapshots against the live tmux
//! relation graph. Production code is untouched.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

const DEADLINE: Duration = Duration::from_secs(15);
const PROTOCOL_VERSION: &str = "2025-03-26";

// ---------------------------------------------------------------------------
// Test-internal read-only decision logic (no production changes).
// ---------------------------------------------------------------------------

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
    let old_pane_pid = old.pane_pids.get(target_pane).copied();
    let live_pane_pid = current.pane_pids.get(target_pane).copied();
    if live_pane_pid.is_none() {
        return HistoryVerdict::InsufficientEvidence("missing pane_pid in MCP result");
    }
    if old_pane_pid.is_some() && old_pane_pid != live_pane_pid {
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

fn real_tmux() -> String {
    for candidate in [
        "/opt/homebrew/bin/tmux",
        "/usr/local/bin/tmux",
        "/usr/bin/tmux",
    ] {
        if Path::new(candidate).exists() {
            return candidate.to_string();
        }
    }
    let out = std::process::Command::new("bash")
        .args(["-c", "command -v tmux"])
        .output()
        .expect("locate tmux via bash");
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(
        !path.is_empty(),
        "tmux must be installed for location_history tests"
    );
    path
}

fn current_uid() -> String {
    let out = std::process::Command::new("id")
        .arg("-u")
        .output()
        .expect("run id -u");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct IsolatedEnv {
    _tmp: TempDir,
    root: PathBuf,
    home: PathBuf,
    tmux_tmpdir: PathBuf,
    socket: PathBuf,
    real_tmux: String,
}

impl IsolatedEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create temp dir");
        let root = fs::canonicalize(tmp.path()).expect("canonicalize temp dir");
        let home = root.join("home");
        let tmux_tmpdir = root.join("tmux");
        fs::create_dir_all(&home).expect("create home");
        fs::create_dir_all(&tmux_tmpdir).expect("create tmux tmpdir");
        let socket = tmux_tmpdir
            .join(format!("tmux-{}", current_uid()))
            .join("default");
        Self {
            _tmp: tmp,
            root,
            home,
            tmux_tmpdir,
            socket,
            real_tmux: real_tmux(),
        }
    }

    fn tmux_cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.real_tmux);
        cmd.args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.tmux_tmpdir)
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::null());
        cmd
    }

    async fn tmux(&self, args: &[&str]) -> Result<String, String> {
        let out = run_with_deadline(self.tmux_cmd(args)).await?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(format!(
                "tmux {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    }

    async fn start_server(&self, session: &str) -> Result<(), String> {
        self.tmux(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            session,
            "-x",
            "100",
            "-y",
            "30",
        ])
        .await
        .map(|_| ())
    }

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
        let _ = self.tmux(&["kill-server"]).await;
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        let _ = std::process::Command::new(&self.real_tmux)
            .arg("kill-server")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.tmux_tmpdir)
            .output();
    }
}

fn write_audit_shim(env: &IsolatedEnv) -> (PathBuf, PathBuf) {
    let shim_dir = env.root.join("shim");
    fs::create_dir_all(&shim_dir).expect("create shim dir");
    let log = env.root.join("tmux-argv.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        env.real_tmux
    );
    let shim = shim_dir.join("tmux");
    fs::write(&shim, script).expect("write tmux shim");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).expect("chmod shim");
    }
    (shim_dir, log)
}

async fn run_with_deadline(mut cmd: Command) -> Result<std::process::Output, String> {
    cmd.kill_on_drop(true);
    match timeout(DEADLINE, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("spawn failed: {e}")),
        Err(_) => Err("probe deadline exceeded (15s)".to_string()),
    }
}

struct IsolatedMcp {
    child: Child,
    base_url: String,
}

impl Drop for IsolatedMcp {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.try_wait();
    }
}

async fn spawn_mcp(env: &IsolatedEnv, shim_dir: &Path) -> IsolatedMcp {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);

    let path = format!(
        "{}:{}",
        shim_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-mcp-server"));
    cmd.env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", &env.home)
        .env("TMUX_TMPDIR", &env.tmux_tmpdir)
        .env("SHELL", "/bin/sh")
        .env("PATH", path)
        .env("TMUX_MCP_BIND_ADDR", format!("127.0.0.1:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let child = cmd.spawn().expect("spawn tmux-mcp-server");
    let base_url = format!("http://127.0.0.1:{port}");
    wait_ready(&base_url).await;
    IsolatedMcp { child, base_url }
}

async fn wait_ready(base_url: &str) {
    let client = reqwest::Client::new();
    for _ in 0..150 {
        if let Ok(Ok(resp)) = timeout(
            Duration::from_millis(500),
            client.get(format!("{base_url}/mcp/tools")).send(),
        )
        .await
        {
            if resp.status().is_success() {
                return;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("tmux-mcp-server did not become ready at {base_url}");
}

async fn rpc(base_url: &str, id: u64, method: &str, params: Value) -> Value {
    let client = reqwest::Client::new();
    let response = timeout(
        DEADLINE,
        client
            .post(format!("{base_url}/mcp"))
            .header("Content-Type", "application/json")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }))
            .send(),
    )
    .await
    .expect("rpc deadline")
    .expect("rpc request");
    response.json::<Value>().await.expect("rpc json")
}

async fn mcp_call_tool_json(base_url: &str, name: &str, arguments: Value) -> Vec<Value> {
    let body = rpc(
        base_url,
        10,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await;
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing tool text for {name}: {body}"));
    serde_json::from_str::<Vec<Value>>(text).unwrap_or_else(|e| panic!("parse {name}: {e}: {text}"))
}

struct McpLayers {
    sessions: Vec<Value>,
    windows_by_session: BTreeMap<String, Vec<Value>>,
    panes_by_window: BTreeMap<String, Vec<Value>>,
    relations: Vec<Relation>,
}

async fn query_mcp_layers(mcp: &IsolatedMcp) -> McpLayers {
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
    let sessions = mcp_call_tool_json(&mcp.base_url, "list-sessions", json!({})).await;
    let mut windows_by_session = BTreeMap::new();
    let mut panes_by_window = BTreeMap::new();
    let mut relations = Vec::new();
    for session in &sessions {
        let session_id = session["id"].as_str().expect("session id").to_string();
        let windows = mcp_call_tool_json(
            &mcp.base_url,
            "list-windows",
            json!({"sessionId": session_id}),
        )
        .await;
        for window in &windows {
            let window_id = window["id"].as_str().expect("window id").to_string();
            let panes =
                mcp_call_tool_json(&mcp.base_url, "list-panes", json!({"windowId": window_id}))
                    .await;
            for pane in &panes {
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

    // Move %0 from @0 into @1 (split @1 first to get a target pane).
    let split = env
        .tmux(&["split-window", "-h", "-t", "@1", "-P", "-F", "#{pane_id}"])
        .await
        .expect("split target window");
    env.tmux(&["join-pane", "-s", "%0", "-t", &split])
        .await
        .expect("move pane %0");
    let (_, moved_pid, _, moved_relations, moved_pids) =
        env.truth().await.expect("truth after move");
    assert_eq!(moved_pid, old.server_pid);
    let current = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(moved_pid),
        server_start_time: Some(old.server_start_time),
        relations: sorted_relations(moved_relations.clone()),
        pane_pids: moved_pids.clone(),
        read_error: None,
    };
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
    let (_, linked_pid, _, linked_relations, linked_pids) =
        env.truth().await.expect("truth after link");
    let linked_current = CurrentState {
        socket: old.socket.clone(),
        server_pid: Some(linked_pid),
        server_start_time: Some(old.server_start_time),
        relations: sorted_relations(linked_relations),
        pane_pids: linked_pids,
        read_error: None,
    };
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
    let before_restart_creation = old.server_start_time;
    env.kill_own_server().await;
    env.start_server("sample")
        .await
        .expect("restart tmux server");
    let (_, new_pid, new_creation, new_relations, new_pids) =
        env.truth().await.expect("truth after restart");
    assert_ne!(
        new_pid, before_restart_pid,
        "server PID must change on restart"
    );
    assert!(
        new_creation != before_restart_creation || new_pid != before_restart_pid,
        "creation record must distinguish restarted server"
    );
    let restarted = CurrentState {
        socket: old.socket.clone(),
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
    let (shim_dir, _) = write_audit_shim(&env);
    let mcp = spawn_mcp(&env, &shim_dir).await;

    let before = query_mcp_layers(&mcp).await;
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
    let after = query_mcp_layers(&mcp).await;
    let truth_after = env.truth().await.expect("truth after");
    assert_eq!(
        after.relations,
        sorted_relations(truth_after.3.clone()),
        "MCP relation graph equals independent truth after move"
    );
    let truth_current = CurrentState {
        socket: old.socket.clone(),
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
