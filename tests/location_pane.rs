//! U02 · 核对 pane 所属 server (R-T02 / S-T02 / AT-T02)
//!
//! Read-only verification that pane identity is compared via structured IDs
//! and server PID evidence, never by pane title. Production code is untouched.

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

#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneLocation {
    socket: Option<String>,
    server_pid: Option<u32>,
    session_id: String,
    window_id: String,
    pane_id: String,
    pane_pid: Option<u32>,
}

#[derive(Debug, Clone)]
struct PaneTruth {
    socket: String,
    server_pid: u32,
    start_time: u64,
    session_id: String,
    window_id: String,
    pane_id: String,
    pane_pid: u32,
    title: String,
}

#[derive(Debug, Clone)]
struct ServerTruth {
    socket: String,
    server_pid: u32,
    start_time: u64,
    panes: Vec<PaneTruth>,
}

#[derive(Debug, Clone, Default)]
struct PaneObservation {
    session_id: Option<String>,
    window_id: Option<String>,
    pane_id: Option<String>,
    title: Option<String>,
    server_pid: Option<u32>,
    pane_pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PaneVerdict {
    VerifiedUnique,
    Ambiguous(usize),
    NoMatch,
    InsufficientEvidence(&'static str),
}

fn valid_id(prefix: char, id: &str) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn evaluate_pane(
    location: &PaneLocation,
    truth: &ServerTruth,
    observations: &[PaneObservation],
) -> PaneVerdict {
    if !valid_id('$', &location.session_id)
        || !valid_id('@', &location.window_id)
        || !valid_id('%', &location.pane_id)
    {
        return PaneVerdict::InsufficientEvidence("malformed structured id prefix");
    }
    let Some(server_pid) = location.server_pid else {
        return PaneVerdict::InsufficientEvidence("missing server_pid in location");
    };
    if server_pid != truth.server_pid {
        return PaneVerdict::NoMatch;
    }
    if let Some(socket) = location.socket.as_deref() {
        if socket != truth.socket {
            return PaneVerdict::NoMatch;
        }
    }
    if observations.is_empty() {
        return PaneVerdict::NoMatch;
    }
    if observations
        .iter()
        .any(|o| o.server_pid.is_none() || o.pane_pid.is_none())
    {
        return PaneVerdict::InsufficientEvidence("missing server_pid or pane_pid in MCP result");
    }
    let candidates: Vec<&PaneObservation> = observations
        .iter()
        .filter(|o| {
            o.session_id
                .as_deref()
                .is_none_or(|s| s == location.session_id)
                && o.window_id.as_deref() == Some(location.window_id.as_str())
                && o.pane_id.as_deref() == Some(location.pane_id.as_str())
        })
        .collect();
    if candidates.is_empty() {
        return PaneVerdict::NoMatch;
    }
    let Some(truth_pane) = truth.panes.iter().find(|p| {
        p.session_id == location.session_id
            && p.window_id == location.window_id
            && p.pane_id == location.pane_id
    }) else {
        return PaneVerdict::NoMatch;
    };
    let Some(pane_pid) = location.pane_pid else {
        return PaneVerdict::InsufficientEvidence("missing pane_pid in location");
    };
    if pane_pid != truth_pane.pane_pid {
        return PaneVerdict::NoMatch;
    }
    if candidates
        .iter()
        .any(|o| o.server_pid != Some(server_pid) || o.pane_pid != Some(pane_pid))
    {
        return PaneVerdict::NoMatch;
    }
    if candidates.len() > 1 {
        return PaneVerdict::Ambiguous(candidates.len());
    }
    PaneVerdict::VerifiedUnique
}

fn parse_truth(output: &str) -> ServerTruth {
    let mut panes = Vec::new();
    for line in output.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 8, "unexpected truth line: {line:?}");
        panes.push(PaneTruth {
            socket: parts[0].to_string(),
            server_pid: parts[1].parse().expect("server pid"),
            start_time: parts[2].parse().expect("start_time"),
            session_id: parts[3].to_string(),
            window_id: parts[4].to_string(),
            pane_id: parts[5].to_string(),
            pane_pid: parts[6].parse().expect("pane pid"),
            title: parts[7].to_string(),
        });
    }
    let first = panes.first().expect("at least one pane");
    ServerTruth {
        socket: first.socket.clone(),
        server_pid: first.server_pid,
        start_time: first.start_time,
        panes,
    }
}

fn location_from_truth(truth: &ServerTruth, pane: &PaneTruth) -> PaneLocation {
    PaneLocation {
        socket: Some(truth.socket.clone()),
        server_pid: Some(truth.server_pid),
        session_id: pane.session_id.clone(),
        window_id: pane.window_id.clone(),
        pane_id: pane.pane_id.clone(),
        pane_pid: Some(pane.pane_pid),
    }
}

fn observations_from_mcp_rows(rows: &[Value], window_id: &str) -> Vec<PaneObservation> {
    rows.iter()
        .map(|v| PaneObservation {
            session_id: None,
            window_id: v
                .get("window_id")
                .and_then(|x| x.as_str())
                .or(Some(window_id))
                .map(str::to_string),
            pane_id: v.get("id").and_then(|x| x.as_str()).map(str::to_string),
            title: v.get("title").and_then(|x| x.as_str()).map(str::to_string),
            server_pid: v
                .get("server_pid")
                .and_then(|x| x.as_u64())
                .map(|x| x as u32),
            pane_pid: v.get("pane_pid").and_then(|x| x.as_u64()).map(|x| x as u32),
        })
        .collect()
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
        "tmux must be installed for location_pane tests"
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

    async fn start_server(&self, session: &str) -> Result<(), String> {
        let out = run_with_deadline(self.tmux_cmd(&[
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
        ]))
        .await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "tmux new-session failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    }

    async fn truth(&self) -> Result<ServerTruth, String> {
        let out = run_with_deadline(self.tmux_cmd(&[
            "list-panes",
            "-a",
            "-F",
            "#{socket_path}\t#{pid}\t#{start_time}\t#{session_id}\t#{window_id}\t#{pane_id}\t#{pane_pid}\t#{pane_title}",
        ]))
        .await?;
        if out.status.success() {
            Ok(parse_truth(&String::from_utf8_lossy(&out.stdout)))
        } else {
            Err(String::from_utf8_lossy(&out.stderr).to_string())
        }
    }

    async fn set_pane_title(&self, pane_id: &str, title: &str) -> Result<(), String> {
        let out =
            run_with_deadline(self.tmux_cmd(&["select-pane", "-t", pane_id, "-T", title])).await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).to_string())
        }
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

struct LayerResult {
    sessions: Vec<Value>,
    windows: Vec<Value>,
    panes: Vec<Value>,
    session_id: String,
    window_id: String,
}

async fn query_layers(mcp: &IsolatedMcp) -> LayerResult {
    let init = rpc(
        &mcp.base_url,
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "location-pane-it", "version": "0.1.0"}
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "tmux-mcp-server");

    let tools = rpc(&mcp.base_url, 2, "tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for required in ["list-sessions", "list-windows", "list-panes"] {
        assert!(names.contains(&required), "tools/list missing {required}");
    }

    let sessions = mcp_call_tool_json(&mcp.base_url, "list-sessions", json!({})).await;
    let session_id = sessions[0]["id"]
        .as_str()
        .expect("session id in list-sessions")
        .to_string();
    let windows = mcp_call_tool_json(
        &mcp.base_url,
        "list-windows",
        json!({"sessionId": session_id}),
    )
    .await;
    let window_id = windows[0]["id"]
        .as_str()
        .expect("window id in list-windows")
        .to_string();
    let panes =
        mcp_call_tool_json(&mcp.base_url, "list-panes", json!({"windowId": window_id})).await;
    LayerResult {
        sessions,
        windows,
        panes,
        session_id,
        window_id,
    }
}

// ---------------------------------------------------------------------------
// UT02 · ID prefix, same number across servers, missing PID.
// ---------------------------------------------------------------------------

#[test]
fn case_02_ut02_id_prefixes_are_validated() {
    let truth = ServerTruth {
        socket: "/tmp/example/s".to_string(),
        server_pid: 401,
        start_time: 100,
        panes: vec![PaneTruth {
            socket: "/tmp/example/s".to_string(),
            server_pid: 401,
            start_time: 100,
            session_id: "$0".to_string(),
            window_id: "@2".to_string(),
            pane_id: "%12".to_string(),
            pane_pid: 402,
            title: "title".to_string(),
        }],
    };
    let obs = vec![PaneObservation {
        session_id: Some("$0".to_string()),
        window_id: Some("@2".to_string()),
        pane_id: Some("%12".to_string()),
        title: Some("title".to_string()),
        server_pid: Some(401),
        pane_pid: Some(402),
    }];
    let valid = PaneLocation {
        socket: Some("/tmp/example/s".to_string()),
        server_pid: Some(401),
        session_id: "$0".to_string(),
        window_id: "@2".to_string(),
        pane_id: "%12".to_string(),
        pane_pid: Some(402),
    };
    assert_eq!(
        evaluate_pane(&valid, &truth, &obs),
        PaneVerdict::VerifiedUnique,
        "counterexample: fully valid structured IDs with complete evidence"
    );

    for malformed in [
        PaneLocation {
            session_id: "0".to_string(),
            ..valid.clone()
        },
        PaneLocation {
            window_id: "@".to_string(),
            ..valid.clone()
        },
        PaneLocation {
            pane_id: "%x".to_string(),
            ..valid.clone()
        },
        PaneLocation {
            pane_id: "%".to_string(),
            ..valid.clone()
        },
    ] {
        let verdict = evaluate_pane(&malformed, &truth, &obs);
        assert!(
            matches!(verdict, PaneVerdict::InsufficientEvidence(_)),
            "malformed structured ID must not verify: {malformed:?} -> {verdict:?}"
        );
    }
}

#[test]
fn case_02_ut02_same_pane_number_across_servers_is_not_a_match() {
    let truth_a = ServerTruth {
        socket: "/tmp/a/s".to_string(),
        server_pid: 401,
        start_time: 100,
        panes: vec![PaneTruth {
            socket: "/tmp/a/s".to_string(),
            server_pid: 401,
            start_time: 100,
            session_id: "$0".to_string(),
            window_id: "@0".to_string(),
            pane_id: "%0".to_string(),
            pane_pid: 402,
            title: "same".to_string(),
        }],
    };
    let obs_a = vec![PaneObservation {
        session_id: Some("$0".to_string()),
        window_id: Some("@0".to_string()),
        pane_id: Some("%0".to_string()),
        title: Some("same".to_string()),
        server_pid: Some(401),
        pane_pid: Some(402),
    }];
    let from_server_b = PaneLocation {
        socket: Some("/tmp/b/s".to_string()),
        server_pid: Some(501),
        session_id: "$0".to_string(),
        window_id: "@0".to_string(),
        pane_id: "%0".to_string(),
        pane_pid: Some(502),
    };
    assert_eq!(
        evaluate_pane(&from_server_b, &truth_a, &obs_a),
        PaneVerdict::NoMatch,
        "same pane number from another server must not match"
    );
    let from_server_a = PaneLocation {
        socket: Some("/tmp/a/s".to_string()),
        server_pid: Some(401),
        session_id: "$0".to_string(),
        window_id: "@0".to_string(),
        pane_id: "%0".to_string(),
        pane_pid: Some(402),
    };
    assert_eq!(
        evaluate_pane(&from_server_a, &truth_a, &obs_a),
        PaneVerdict::VerifiedUnique,
        "counterexample: same server target with complete evidence matches uniquely"
    );
}

#[test]
fn case_02_ut02_missing_pid_is_insufficient_evidence() {
    let truth = ServerTruth {
        socket: "/tmp/a/s".to_string(),
        server_pid: 401,
        start_time: 100,
        panes: vec![PaneTruth {
            socket: "/tmp/a/s".to_string(),
            server_pid: 401,
            start_time: 100,
            session_id: "$0".to_string(),
            window_id: "@0".to_string(),
            pane_id: "%0".to_string(),
            pane_pid: 402,
            title: "same".to_string(),
        }],
    };
    let location = PaneLocation {
        socket: Some("/tmp/a/s".to_string()),
        server_pid: Some(401),
        session_id: "$0".to_string(),
        window_id: "@0".to_string(),
        pane_id: "%0".to_string(),
        pane_pid: Some(402),
    };
    for obs in [
        vec![PaneObservation {
            session_id: Some("$0".to_string()),
            window_id: Some("@0".to_string()),
            pane_id: Some("%0".to_string()),
            title: Some("same".to_string()),
            server_pid: None,
            pane_pid: Some(402),
        }],
        vec![PaneObservation {
            session_id: Some("$0".to_string()),
            window_id: Some("@0".to_string()),
            pane_id: Some("%0".to_string()),
            title: Some("same".to_string()),
            server_pid: Some(401),
            pane_pid: None,
        }],
    ] {
        assert_eq!(
            evaluate_pane(&location, &truth, &obs),
            PaneVerdict::InsufficientEvidence("missing server_pid or pane_pid in MCP result")
        );
    }
    let complete = vec![PaneObservation {
        session_id: Some("$0".to_string()),
        window_id: Some("@0".to_string()),
        pane_id: Some("%0".to_string()),
        title: Some("same".to_string()),
        server_pid: Some(401),
        pane_pid: Some(402),
    }];
    assert_eq!(
        evaluate_pane(&location, &truth, &complete),
        PaneVerdict::VerifiedUnique
    );
}

// ---------------------------------------------------------------------------
// AT-T02 · two isolated servers both owning %0; swap must not match.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_02_at_t02_two_servers_swap_and_missing_pid_evidence() {
    let env_a = IsolatedEnv::new();
    let env_b = IsolatedEnv::new();
    env_a.start_server("sample").await.expect("start server A");
    env_b.start_server("sample").await.expect("start server B");
    let truth_a = env_a.truth().await.expect("truth A");
    let truth_b = env_b.truth().await.expect("truth B");

    // Precondition: both isolated servers own pane %0 but are different hosts.
    assert_eq!(truth_a.panes[0].pane_id, "%0");
    assert_eq!(truth_b.panes[0].pane_id, "%0");
    assert_ne!(truth_a.server_pid, truth_b.server_pid);
    assert_ne!(truth_a.socket, truth_b.socket);
    assert!(truth_a.socket.starts_with(env_a.root.to_str().unwrap()));
    assert!(truth_b.socket.starts_with(env_b.root.to_str().unwrap()));
    assert_eq!(truth_a.socket, env_a.socket.display().to_string());
    assert_eq!(truth_b.socket, env_b.socket.display().to_string());
    assert!(truth_a.start_time > 0 && truth_b.start_time > 0);

    let (shim_a, _) = write_audit_shim(&env_a);
    let (shim_b, _) = write_audit_shim(&env_b);
    let mcp_a = spawn_mcp(&env_a, &shim_a).await;
    let mcp_b = spawn_mcp(&env_b, &shim_b).await;

    let layers_a = query_layers(&mcp_a).await;
    let layers_b = query_layers(&mcp_b).await;

    // Each list equals its own server's real pane/session/window ID sets.
    for (truth, layers) in [(&truth_a, &layers_a), (&truth_b, &layers_b)] {
        let truth_sessions: Vec<String> =
            truth.panes.iter().map(|p| p.session_id.clone()).collect();
        let mcp_sessions: Vec<String> = layers
            .sessions
            .iter()
            .filter_map(|s| s["id"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            mcp_sessions,
            vec![truth_sessions[0].clone()],
            "list-sessions IDs must equal truth"
        );
        let truth_windows: Vec<String> = truth.panes.iter().map(|p| p.window_id.clone()).collect();
        let mcp_windows: Vec<String> = layers
            .windows
            .iter()
            .filter_map(|w| w["id"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            mcp_windows, truth_windows,
            "list-windows IDs must equal truth"
        );
        let truth_panes: Vec<String> = truth.panes.iter().map(|p| p.pane_id.clone()).collect();
        let mcp_panes: Vec<String> = layers
            .panes
            .iter()
            .filter_map(|p| p["id"].as_str().map(str::to_string))
            .collect();
        assert_eq!(mcp_panes, truth_panes, "list-panes IDs must equal truth");
        assert_eq!(layers.session_id, truth.panes[0].session_id);
        assert_eq!(layers.window_id, truth.panes[0].window_id);
    }

    let obs_a = observations_from_mcp_rows(&layers_a.panes, &layers_a.window_id);
    let obs_b = observations_from_mcp_rows(&layers_b.panes, &layers_b.window_id);

    // Real MCP results omit server_pid and pane_pid -> explicit gap.
    for obs in obs_a.iter().chain(obs_b.iter()) {
        assert!(obs.server_pid.is_none(), "MCP list-panes has no server_pid");
        assert!(obs.pane_pid.is_none(), "MCP list-panes has no pane_pid");
    }

    let location_a = location_from_truth(&truth_a, &truth_a.panes[0]);
    let location_b = location_from_truth(&truth_b, &truth_b.panes[0]);

    let verdict_a = evaluate_pane(&location_a, &truth_a, &obs_a);
    let verdict_b = evaluate_pane(&location_b, &truth_b, &obs_b);
    assert_eq!(
        verdict_a,
        PaneVerdict::InsufficientEvidence("missing server_pid or pane_pid in MCP result")
    );
    assert_eq!(verdict_b, verdict_a);

    // Swapped inputs must not be judged unique, even though both are %0 / $0 / @0.
    assert_eq!(
        evaluate_pane(&location_b, &truth_a, &obs_a),
        PaneVerdict::NoMatch,
        "swapping server B input into server A env must not match"
    );
    assert_eq!(
        evaluate_pane(&location_a, &truth_b, &obs_b),
        PaneVerdict::NoMatch,
        "swapping server A input into server B env must not match"
    );

    // Confirm same-title and colon-title do not alter structured identity.
    env_a
        .set_pane_title("%0", "same:title;id")
        .await
        .expect("set title A");
    env_b
        .set_pane_title("%0", "same:title;id")
        .await
        .expect("set title B");
    let layers_a2 = query_layers(&mcp_a).await;
    let layers_b2 = query_layers(&mcp_b).await;
    let obs_a2 = observations_from_mcp_rows(&layers_a2.panes, &layers_a2.window_id);
    let obs_b2 = observations_from_mcp_rows(&layers_b2.panes, &layers_b2.window_id);
    assert_eq!(obs_a2[0].title.as_deref(), Some("same"));
    assert_eq!(obs_b2[0].title.as_deref(), Some("same"));
    assert_eq!(
        evaluate_pane(&location_a, &truth_a, &obs_a2),
        PaneVerdict::InsufficientEvidence("missing server_pid or pane_pid in MCP result")
    );
    assert_eq!(
        evaluate_pane(&location_b, &truth_a, &obs_a2),
        PaneVerdict::NoMatch
    );
    assert_eq!(
        evaluate_pane(&location_a, &truth_b, &obs_b2),
        PaneVerdict::NoMatch
    );
    assert_eq!(
        layers_a2.panes[0]["id"].as_str(),
        Some("%0"),
        "structured pane id unaffected by colon title"
    );
}

// ---------------------------------------------------------------------------
// IT02 · real host + MCP per-field comparison.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_02_it02_real_host_and_mcp_field_comparison() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let truth = env.truth().await.expect("truth");
    let (shim_dir, _) = write_audit_shim(&env);
    let mcp = spawn_mcp(&env, &shim_dir).await;
    let layers = query_layers(&mcp).await;

    // Per-field comparison against independent truth; missing fields listed.
    let truth_pane = truth.panes[0].clone();
    let mcp_session = &layers.sessions[0];
    assert_eq!(
        mcp_session["id"].as_str(),
        Some(truth_pane.session_id.as_str())
    );
    assert_eq!(mcp_session["name"].as_str(), Some("sample"));
    let mcp_window = &layers.windows[0];
    assert_eq!(
        mcp_window["id"].as_str(),
        Some(truth_pane.window_id.as_str())
    );
    assert_eq!(
        mcp_window["session_id"].as_str(),
        Some(truth_pane.session_id.as_str())
    );
    let mcp_pane = &layers.panes[0];
    assert_eq!(mcp_pane["id"].as_str(), Some(truth_pane.pane_id.as_str()));
    assert_eq!(
        mcp_pane["window_id"].as_str(),
        Some(truth_pane.window_id.as_str())
    );
    assert_eq!(
        mcp_pane["title"].as_str(),
        Some(truth_pane.title.as_str()),
        "pane title reported by MCP matches truth"
    );

    // Explicit field gaps in current production MCP output.
    let missing_fields = [
        ("list-sessions", mcp_session, "server_pid"),
        ("list-windows", mcp_window, "server_pid"),
        ("list-panes", mcp_pane, "server_pid"),
        ("list-panes", mcp_pane, "pane_pid"),
    ];
    for (layer, row, field) in missing_fields {
        assert!(
            row.get(field).is_none(),
            "{layer} unexpectedly provided {field}; update evidence gap list"
        );
    }

    let location = location_from_truth(&truth, &truth_pane);
    let obs = observations_from_mcp_rows(&layers.panes, &layers.window_id);
    assert_eq!(
        evaluate_pane(&location, &truth, &obs),
        PaneVerdict::InsufficientEvidence("missing server_pid or pane_pid in MCP result")
    );
}

// ---------------------------------------------------------------------------
// Risk: identical or colon-containing titles must never be identity.
// ---------------------------------------------------------------------------

#[test]
fn case_02_risk_title_is_not_identity() {
    let truth = ServerTruth {
        socket: "/tmp/a/s".to_string(),
        server_pid: 401,
        start_time: 100,
        panes: vec![
            PaneTruth {
                socket: "/tmp/a/s".to_string(),
                server_pid: 401,
                start_time: 100,
                session_id: "$0".to_string(),
                window_id: "@0".to_string(),
                pane_id: "%0".to_string(),
                pane_pid: 402,
                title: "duplicate:title".to_string(),
            },
            PaneTruth {
                socket: "/tmp/a/s".to_string(),
                server_pid: 401,
                start_time: 100,
                session_id: "$0".to_string(),
                window_id: "@0".to_string(),
                pane_id: "%1".to_string(),
                pane_pid: 403,
                title: "duplicate:title".to_string(),
            },
        ],
    };
    let observations = vec![
        PaneObservation {
            session_id: Some("$0".to_string()),
            window_id: Some("@0".to_string()),
            pane_id: Some("%0".to_string()),
            title: Some("duplicate".to_string()),
            server_pid: Some(401),
            pane_pid: Some(402),
        },
        PaneObservation {
            session_id: Some("$0".to_string()),
            window_id: Some("@0".to_string()),
            pane_id: Some("%1".to_string()),
            title: Some("duplicate".to_string()),
            server_pid: Some(401),
            pane_pid: Some(403),
        },
    ];
    let target_0 = PaneLocation {
        socket: Some("/tmp/a/s".to_string()),
        server_pid: Some(401),
        session_id: "$0".to_string(),
        window_id: "@0".to_string(),
        pane_id: "%0".to_string(),
        pane_pid: Some(402),
    };
    let target_1 = PaneLocation {
        pane_id: "%1".to_string(),
        pane_pid: Some(403),
        ..target_0.clone()
    };
    assert_eq!(
        evaluate_pane(&target_0, &truth, &observations),
        PaneVerdict::VerifiedUnique
    );
    assert_eq!(
        evaluate_pane(&target_1, &truth, &observations),
        PaneVerdict::VerifiedUnique
    );
    // Same title but wrong structured ID must not match.
    let wrong = PaneLocation {
        pane_id: "%9".to_string(),
        ..target_0.clone()
    };
    assert_eq!(
        evaluate_pane(&wrong, &truth, &observations),
        PaneVerdict::NoMatch
    );
}
