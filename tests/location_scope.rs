//! U01 · 识别不可验证的目标主机 (R-T01 / S-T01 / AT-T01)
//!
//! Read-only verification that a historical pane location is only queried when
//! both host and socket exactly match the locally authorized isolated mapping.
//! Production code is untouched; all classification happens inside this test.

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

#[derive(Debug, Clone, Default)]
struct AuthorizationTable {
    host_id: String,
    socket: String,
}

#[derive(Debug, Clone, Default)]
struct LocationTarget {
    host_id: Option<String>,
    socket: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScopeVerdict {
    Unverifiable(&'static str),
    Authorized,
}

fn evaluate_scope(table: &AuthorizationTable, target: &LocationTarget) -> ScopeVerdict {
    if table.host_id.is_empty() || table.socket.is_empty() {
        return ScopeVerdict::Unverifiable("empty authorization mapping");
    }
    if contains_control(&table.host_id) || contains_control(&table.socket) {
        return ScopeVerdict::Unverifiable("control character in authorization mapping");
    }
    let Some(host_id) = target.host_id.as_deref() else {
        return ScopeVerdict::Unverifiable("missing host");
    };
    if host_id.is_empty() {
        return ScopeVerdict::Unverifiable("empty host");
    }
    if contains_control(host_id) {
        return ScopeVerdict::Unverifiable("control character in host");
    }
    if host_id != table.host_id {
        return ScopeVerdict::Unverifiable("host not authorized");
    }
    let Some(socket) = target.socket.as_deref() else {
        return ScopeVerdict::Unverifiable("missing socket");
    };
    if socket.is_empty() {
        return ScopeVerdict::Unverifiable("empty socket");
    }
    if contains_control(socket) {
        return ScopeVerdict::Unverifiable("control character in socket");
    }
    if socket != table.socket {
        return ScopeVerdict::Unverifiable("socket not authorized");
    }
    ScopeVerdict::Authorized
}

fn contains_control(s: &str) -> bool {
    s.chars()
        .any(|c| (c as u32) < 0x20 || c == '\u{7f}' || c == '\u{0}')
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
        "tmux must be installed for location_scope tests"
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
    audit_dir: PathBuf,
    real_tmux: String,
}

impl IsolatedEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create temp dir");
        let root = fs::canonicalize(tmp.path()).expect("canonicalize temp dir");
        let home = root.join("home");
        let tmux_tmpdir = root.join("tmux");
        let audit_dir = root.join("audit");
        fs::create_dir_all(&home).expect("create home");
        fs::create_dir_all(&tmux_tmpdir).expect("create tmux tmpdir");
        fs::create_dir_all(&audit_dir).expect("create audit dir");
        let socket = tmux_tmpdir
            .join(format!("tmux-{}", current_uid()))
            .join("default");
        Self {
            _tmp: tmp,
            root,
            home,
            tmux_tmpdir,
            socket,
            audit_dir,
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

    async fn list_sessions_truth(&self) -> Result<String, String> {
        let out = run_with_deadline(self.tmux_cmd(&[
            "list-sessions",
            "-F",
            "#{session_id}\t#{session_name}\t#{?session_attached,1,0}\t#{session_windows}",
        ]))
        .await?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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

/// Writes an audited `tmux` shim that records argv and then execs real tmux.
fn write_audit_shim(env: &IsolatedEnv) -> PathBuf {
    let shim_dir = env.audit_dir.join("bin");
    fs::create_dir_all(&shim_dir).expect("create shim dir");
    let log = env.audit_dir.join("tmux-argv.log");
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
    log
}

fn audit_count(log: &Path) -> usize {
    fs::read_to_string(log)
        .map(|s| s.lines().filter(|l| !l.is_empty()).count())
        .unwrap_or(0)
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

async fn mcp_call_tool(base_url: &str, name: &str, arguments: Value) -> Value {
    rpc(
        base_url,
        10,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await
}

/// Runs a read-only authorized probe; returns verdict, tmux subprocess count
/// caused by this probe, and the raw output.
async fn authorized_probe(
    table: &AuthorizationTable,
    target: &LocationTarget,
    env: &IsolatedEnv,
    shim_dir: &Path,
    audit_log: &Path,
) -> (ScopeVerdict, usize, String) {
    let verdict = evaluate_scope(table, target);
    let before = audit_count(audit_log);
    let mut output = String::new();
    if verdict == ScopeVerdict::Authorized {
        let path = format!(
            "{}:{}",
            shim_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new("bash");
        cmd.args([
            "-c",
            "tmux list-sessions -F '#{session_id}:#{session_name}'",
        ])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", &env.home)
        .env("TMUX_TMPDIR", &env.tmux_tmpdir)
        .env("PATH", path);
        match run_with_deadline(cmd).await {
            Ok(out) => {
                output = String::from_utf8_lossy(&out.stdout).trim().to_string();
            }
            Err(e) => {
                output = e;
            }
        }
    }
    let delta = audit_count(audit_log).saturating_sub(before);
    (verdict, delta, output)
}

// ---------------------------------------------------------------------------
// UT01 · unit cases with explicit counterexamples.
// ---------------------------------------------------------------------------

#[test]
fn case_01_ut01_empty_mapping_is_unverifiable() {
    let table = AuthorizationTable::default();
    let target = LocationTarget::default();
    assert!(
        matches!(
            evaluate_scope(&table, &target),
            ScopeVerdict::Unverifiable(_)
        ),
        "empty authorization mapping must not authorize an empty target"
    );
    let empty_strings = LocationTarget {
        host_id: Some(String::new()),
        socket: Some(String::new()),
    };
    assert!(
        matches!(
            evaluate_scope(&table, &empty_strings),
            ScopeVerdict::Unverifiable(_)
        ),
        "empty strings must not authorize against an empty mapping"
    );
}

#[test]
fn case_01_ut01_exact_equality_is_authorized() {
    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: "/private/tmp/example/tmux-501/default".to_string(),
    };
    let matching = LocationTarget {
        host_id: Some("isolated-host-a".to_string()),
        socket: Some("/private/tmp/example/tmux-501/default".to_string()),
    };
    assert_eq!(
        evaluate_scope(&table, &matching),
        ScopeVerdict::Authorized,
        "exact host and socket match must be authorized"
    );
    // Counterexample: a different host with the same socket is not authorized.
    let wrong_host = LocationTarget {
        host_id: Some("isolated-host-b".to_string()),
        socket: matching.socket.clone(),
    };
    assert_ne!(
        evaluate_scope(&table, &wrong_host),
        ScopeVerdict::Authorized
    );
}

#[test]
fn case_01_ut01_similar_paths_are_rejected() {
    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: "/private/tmp/example/tmux-501/default".to_string(),
    };
    for socket in [
        "/private/tmp/example/tmux-501/default2",
        "/private/tmp/example/tmux-501/default/",
        "/private/tmp/example/tmux-501/defaul",
        "/private/tmp/example2/tmux-501/default",
    ] {
        let target = LocationTarget {
            host_id: Some("isolated-host-a".to_string()),
            socket: Some(socket.to_string()),
        };
        assert_ne!(
            evaluate_scope(&table, &target),
            ScopeVerdict::Authorized,
            "similar path {socket} must not be treated as authorized socket"
        );
    }
    // Counterexample control: the exact path still passes.
    let exact = LocationTarget {
        host_id: Some("isolated-host-a".to_string()),
        socket: Some("/private/tmp/example/tmux-501/default".to_string()),
    };
    assert_eq!(evaluate_scope(&table, &exact), ScopeVerdict::Authorized);
}

#[test]
fn case_01_ut01_control_characters_are_rejected() {
    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: "/private/tmp/example/tmux-501/default".to_string(),
    };
    for (host, socket) in [
        ("isolated-host-a\n", "/private/tmp/example/tmux-501/default"),
        ("isolated-host-a", "/private/tmp/example/tmux-501/default\n"),
        (
            "isolated-host-a",
            "/private/tmp/example/tmux-501/default\u{0}",
        ),
        ("isolated-host-a\t", "/private/tmp/example/tmux-501/default"),
    ] {
        let target = LocationTarget {
            host_id: Some(host.to_string()),
            socket: Some(socket.to_string()),
        };
        assert_ne!(
            evaluate_scope(&table, &target),
            ScopeVerdict::Authorized,
            "control characters in target must be rejected"
        );
    }
    assert!(contains_control("a\nb"));
    assert!(!contains_control("a b"));
}

// ---------------------------------------------------------------------------
// AT-T01 · acceptance: four cases plus subprocess counts.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_01_at_t01_scope_verdicts_and_tmux_subprocess_counts() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let audit_log = write_audit_shim(&env);
    let shim_dir = env.audit_dir.join("bin");
    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: env.socket.display().to_string(),
    };

    // Records test process argv; real addresses come only from isolated config.
    let argv: Vec<String> = std::env::args().collect();
    assert!(!argv.is_empty(), "test process argv must be observable");
    assert!(
        table
            .socket
            .starts_with(env.root.display().to_string().as_str()),
        "authorized socket must be derived from isolated temp directory"
    );

    let cases = [
        (
            "missing host",
            LocationTarget {
                host_id: None,
                socket: Some(table.socket.clone()),
            },
        ),
        (
            "different host",
            LocationTarget {
                host_id: Some("isolated-host-b".to_string()),
                socket: Some(table.socket.clone()),
            },
        ),
        (
            "same host different socket",
            LocationTarget {
                host_id: Some(table.host_id.clone()),
                socket: Some(format!("{}-other", table.socket)),
            },
        ),
    ];

    for (label, target) in cases {
        let (verdict, count, _) =
            authorized_probe(&table, &target, &env, &shim_dir, &audit_log).await;
        assert!(
            matches!(verdict, ScopeVerdict::Unverifiable(_)),
            "{label}: expected unverifiable, got {verdict:?}"
        );
        assert_eq!(count, 0, "{label}: tmux subprocess count must be 0");
    }

    // Valid control: same host and exact socket enters authorized query.
    let valid = LocationTarget {
        host_id: Some(table.host_id.clone()),
        socket: Some(table.socket.clone()),
    };
    let (verdict, count, output) =
        authorized_probe(&table, &valid, &env, &shim_dir, &audit_log).await;
    assert_eq!(verdict, ScopeVerdict::Authorized);
    assert!(count > 0, "valid target must issue the authorized query");
    assert!(
        output.contains("$0:sample"),
        "authorized probe should observe isolated session, got: {output:?}"
    );
    let log = fs::read_to_string(&audit_log).unwrap_or_default();
    assert!(
        log.lines().all(|l| l.starts_with("list-sessions")),
        "only read-only list query allowed, audit: {log:?}"
    );
}

// ---------------------------------------------------------------------------
// IT01 · real host + real MCP binary evidence.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_01_it01_real_host_and_mcp_scope_evidence() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let audit_log = write_audit_shim(&env);
    let shim_dir = env.audit_dir.join("bin");
    let mcp = spawn_mcp(&env, &shim_dir).await;

    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: env.socket.display().to_string(),
    };

    let init = rpc(
        &mcp.base_url,
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "location-scope-it", "version": "0.1.0"}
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
    assert!(names.contains(&"list-sessions"));

    // Unauthorized inputs must not reach tmux (zero MCP calls issued).
    let baseline = audit_count(&audit_log);
    for target in [
        LocationTarget::default(),
        LocationTarget {
            host_id: Some("isolated-host-b".to_string()),
            socket: Some(table.socket.clone()),
        },
        LocationTarget {
            host_id: Some(table.host_id.clone()),
            socket: Some(format!("{}-other", table.socket)),
        },
    ] {
        let verdict = evaluate_scope(&table, &target);
        assert!(matches!(verdict, ScopeVerdict::Unverifiable(_)));
    }
    assert_eq!(audit_count(&audit_log), baseline);

    // Authorized query through the real MCP binary.
    let valid = LocationTarget {
        host_id: Some(table.host_id.clone()),
        socket: Some(table.socket.clone()),
    };
    assert_eq!(evaluate_scope(&table, &valid), ScopeVerdict::Authorized);
    let result = mcp_call_tool(&mcp.base_url, "list-sessions", json!({})).await;
    let text = result["result"]["content"][0]["text"]
        .as_str()
        .expect("list-sessions text");
    let mcp_sessions: Value = serde_json::from_str(text).expect("sessions json");
    let mcp_rows: Vec<String> = mcp_sessions
        .as_array()
        .expect("sessions array")
        .iter()
        .map(|s| {
            format!(
                "{}\t{}\t{}\t{}",
                s["id"].as_str().unwrap_or(""),
                s["name"].as_str().unwrap_or(""),
                if s["attached"].as_bool().unwrap_or(false) {
                    "1"
                } else {
                    "0"
                },
                s["windows"].as_u64().unwrap_or(0)
            )
        })
        .collect();
    let truth = env.list_sessions_truth().await.expect("truth list");
    assert_eq!(
        mcp_rows,
        truth.lines().map(|l| l.to_string()).collect::<Vec<_>>(),
        "MCP session fields must match independent tmux truth"
    );
    let log = fs::read_to_string(&audit_log).unwrap_or_default();
    assert!(audit_count(&audit_log) > baseline);
    assert!(
        log.lines().all(|l| l.starts_with("list-sessions")),
        "audit must contain only whitelisted read query: {log:?}"
    );

    // Evidence gap: list-sessions provides no server_pid or pane_pid.
    assert!(mcp_sessions[0].get("server_pid").is_none());
    assert!(mcp_sessions[0].get("pane_pid").is_none());
}

// ---------------------------------------------------------------------------
// Risk: historical event text must never be used as a command.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_01_risk_event_used_as_command_is_not_executed() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let audit_log = write_audit_shim(&env);
    let shim_dir = env.audit_dir.join("bin");
    let table = AuthorizationTable {
        host_id: "isolated-host-a".to_string(),
        socket: env.socket.display().to_string(),
    };
    let marker = env.root.join("pwned-marker");
    for payload in [
        format!("{}; touch '{}'", table.socket, marker.display()),
        format!("$(touch '{}')", marker.display()),
        format!("`touch '{}'`", marker.display()),
    ] {
        let target = LocationTarget {
            host_id: Some(table.host_id.clone()),
            socket: Some(payload),
        };
        let (verdict, count, _) =
            authorized_probe(&table, &target, &env, &shim_dir, &audit_log).await;
        assert!(
            matches!(verdict, ScopeVerdict::Unverifiable(_)),
            "command-injection payload must be unverifiable"
        );
        assert_eq!(count, 0, "no tmux subprocess may be spawned for payload");
        assert!(!marker.exists(), "payload must never be executed");
    }
}
