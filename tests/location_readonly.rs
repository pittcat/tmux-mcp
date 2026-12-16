//! U04 · 验证只读查询不改变客户端 (R-T04 / S-T04 / AT-T04)
//!
//! Read-only verification through both MCP entry points, with two real isolated
//! tmux clients, a malicious pane title, timeout injection and process audit.
//! Production code is untouched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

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
    NonWhitelistedCall(String),
}

const ALLOWED_TMUX_SUBCOMMANDS: [&str; 3] = ["list-sessions", "list-windows", "list-panes"];
const ALLOWED_TOOLS: [&str; 4] = [
    "list-sessions",
    "list-windows",
    "list-panes",
    "find-session",
];

fn tool_is_allowed(name: &str) -> bool {
    ALLOWED_TOOLS.contains(&name)
}

fn parse_targets(rows: &[Value]) -> Vec<PaneTarget> {
    let mut targets: Vec<PaneTarget> = rows
        .iter()
        .map(|r| PaneTarget {
            pane_id: r["id"].as_str().unwrap_or("").to_string(),
            window_id: r["window_id"].as_str().unwrap_or("").to_string(),
            title: r["title"].as_str().unwrap_or("").to_string(),
        })
        .collect();
    targets.sort();
    targets
}

fn rpc_body_to_outcome(body: &Value) -> QueryOutcome {
    if let Some(err) = body.get("error").filter(|e| !e.is_null()) {
        let message = err["message"].as_str().unwrap_or("").to_string();
        let lowered = message.to_lowercase();
        if lowered.contains("timed out")
            || lowered.contains("timeout")
            || lowered.contains("deadline")
        {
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
    match serde_json::from_str::<Vec<Value>>(text) {
        Ok(rows) => QueryOutcome::Ok {
            targets: parse_targets(&rows),
        },
        Err(e) => QueryOutcome::Unavailable(format!("invalid payload: {e}")),
    }
}

fn classify_rpc_response(body: &Value) -> QueryOutcome {
    rpc_body_to_outcome(body)
}

fn reports_match(outcome: &QueryOutcome, expected_pane: &str) -> bool {
    match outcome {
        QueryOutcome::Ok { targets } => targets.iter().any(|t| t.pane_id == expected_pane),
        QueryOutcome::Timeout(_) | QueryOutcome::Unavailable(_) => false,
    }
}

fn audit_line_is_whitelisted(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let subcommand = trimmed.split_whitespace().next().unwrap_or("");
    ALLOWED_TMUX_SUBCOMMANDS.contains(&subcommand)
        && !trimmed.contains("capture-pane")
        && !trimmed.contains("send-keys")
        && !trimmed.contains("execute-command")
        && !trimmed.contains("ssh")
}

fn verify_readonly(
    before: &[ClientState],
    after: &[ClientState],
    audit_lines: &[String],
) -> ReadOnlyVerdict {
    if before != after {
        return ReadOnlyVerdict::SideEffectDetected("client focus changed");
    }
    if let Some(line) = audit_lines.iter().find(|l| !audit_line_is_whitelisted(l)) {
        return ReadOnlyVerdict::NonWhitelistedCall(line.clone());
    }
    ReadOnlyVerdict::ReadOnly
}

// ---------------------------------------------------------------------------
// Isolated environment, clients, shims and MCP process helpers.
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
        "tmux must be installed for location_readonly tests"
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
                ClientState {
                    client_name: parts.first().copied().unwrap_or("").to_string(),
                    session_id: parts.get(1).copied().unwrap_or("").to_string(),
                    window_id: parts.get(2).copied().unwrap_or("").to_string(),
                    pane_id: parts.get(3).copied().unwrap_or("").to_string(),
                }
            })
            .collect();
        states.sort_by(|a, b| a.client_name.cmp(&b.client_name));
        Ok(states)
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

struct AuditShims {
    shim_dir: PathBuf,
    tmux_log: PathBuf,
    ssh_log: PathBuf,
}

fn write_shims(env: &IsolatedEnv) -> AuditShims {
    let shim_dir = env.root.join("shim");
    fs::create_dir_all(&shim_dir).expect("create shim dir");
    let tmux_log = env.root.join("tmux-argv.log");
    let ssh_log = env.root.join("ssh-argv.log");
    let tmux_script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        tmux_log.display(),
        env.real_tmux
    );
    let ssh_script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 127\n",
        ssh_log.display()
    );
    write_executable(&shim_dir.join("tmux"), &tmux_script);
    write_executable(&shim_dir.join("ssh"), &ssh_script);
    AuditShims {
        shim_dir,
        tmux_log,
        ssh_log,
    }
}

fn write_hang_shim(env: &IsolatedEnv, name: &str) -> (PathBuf, PathBuf) {
    let shim_dir = env.root.join(name);
    fs::create_dir_all(&shim_dir).expect("create hang shim dir");
    let tmux_log = env.root.join(format!("{name}.log"));
    let tmux_script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 20\n",
        tmux_log.display()
    );
    write_executable(&shim_dir.join("tmux"), &tmux_script);
    (shim_dir, tmux_log)
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).expect("write shim");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod shim");
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|s| {
            s.lines()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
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

/// Two isolated real tmux clients attached via PTY.
struct IsolatedClients {
    child: Child,
}

impl Drop for IsolatedClients {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.try_wait();
    }
}

async fn attach_two_clients(env: &IsolatedEnv, session: &str) -> IsolatedClients {
    let script = r#"
import os, pty, sys, time
tm, sess, count = sys.argv[1], sys.argv[2], int(sys.argv[3])
children = []
for _ in range(count):
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(tm, [tm, "attach-session", "-t", sess])
    children.append((pid, fd))
time.sleep(60)
for pid, fd in children:
    try:
        os.kill(pid, 15)
    except OSError:
        pass
"#;
    let mut cmd = Command::new("python3");
    cmd.args(["-c", script, &env.real_tmux, session, "2"])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", &env.home)
        .env("TMUX_TMPDIR", &env.tmux_tmpdir)
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let child = cmd.spawn().expect("spawn pty client holder");
    for _ in 0..100 {
        if let Ok(states) = env.client_states().await {
            if states.len() == 2 {
                return IsolatedClients { child };
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("two isolated tmux clients did not attach in time");
}

async fn http_rpc_with_deadline(
    base_url: &str,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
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
    .map_err(|_| "probe deadline exceeded (15s)".to_string())?
    .map_err(|e| e.to_string())?;
    response.json::<Value>().await.map_err(|e| e.to_string())
}

async fn http_call_tool_outcome(mcp: &IsolatedMcp, tool: &str, args: Value) -> QueryOutcome {
    if !tool_is_allowed(tool) {
        return QueryOutcome::Unavailable(format!("tool {tool} not whitelisted"));
    }
    match http_rpc_with_deadline(
        &mcp.base_url,
        10,
        "tools/call",
        json!({"name": tool, "arguments": args}),
    )
    .await
    {
        Ok(body) => rpc_body_to_outcome(&body),
        Err(deadline) => QueryOutcome::Timeout(deadline),
    }
}

async fn legacy_call_tool_outcome(mcp: &IsolatedMcp, tool: &str, args: Value) -> QueryOutcome {
    if !tool_is_allowed(tool) {
        return QueryOutcome::Unavailable(format!("tool {tool} not whitelisted"));
    }
    let client = reqwest::Client::new();
    let response = match timeout(
        DEADLINE,
        client
            .post(format!("{}/mcp/tools/{tool}", mcp.base_url))
            .header("Content-Type", "application/json")
            .json(&args)
            .send(),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => return QueryOutcome::Unavailable(e.to_string()),
        Err(_) => return QueryOutcome::Timeout("probe deadline exceeded (15s)".to_string()),
    };
    let status = response.status();
    let body: Value = match response.json().await {
        Ok(body) => body,
        Err(e) => return QueryOutcome::Unavailable(e.to_string()),
    };
    if !status.is_success() {
        return rpc_body_to_outcome(
            &json!({"error": {"message": body["error"].as_str().unwrap_or("")}}),
        );
    }
    rpc_body_to_outcome(&body)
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
    let outcome = classify_rpc_response(&timeout_body);
    assert!(
        matches!(outcome, QueryOutcome::Timeout(_)),
        "timeout error must classify as Timeout, got {outcome:?}"
    );
    assert!(!reports_match(&outcome, "%0"));

    let external = QueryOutcome::Timeout("probe deadline exceeded (15s)".to_string());
    assert!(!reports_match(&external, "%0"));

    // Counterexample: a real successful pane list is a match and not a timeout.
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
    let ok = classify_rpc_response(&ok_body);
    assert!(matches!(ok, QueryOutcome::Ok { .. }));
    assert!(reports_match(&ok, "%0"));
}

#[test]
fn case_04_ut04_tool_and_subcommand_whitelist() {
    for allowed in [
        "list-sessions",
        "list-windows",
        "list-panes",
        "find-session",
    ] {
        assert!(tool_is_allowed(allowed), "{allowed} should be whitelisted");
    }
    for forbidden in [
        "capture-pane",
        "execute-command",
        "split-pane",
        "create-session",
        "send-keys",
        "ssh",
    ] {
        assert!(
            !tool_is_allowed(forbidden),
            "{forbidden} must not be whitelisted"
        );
    }
    assert!(audit_line_is_whitelisted(
        "list-panes -t '@0' -F '#{pane_id}'"
    ));
    assert!(audit_line_is_whitelisted(
        "list-sessions -F '#{session_id}'"
    ));
    for bad in [
        "capture-pane -p -t '%0'",
        "send-keys -t '%0' 'echo hi' Enter",
        "execute-command -t %0",
        "ssh host",
    ] {
        assert!(
            !audit_line_is_whitelisted(bad),
            "line must be rejected: {bad}"
        );
    }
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
    let clean = vec!["list-panes -t '@0' -F '#{pane_id}'".to_string()];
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
    let dirty = vec!["send-keys -t '%0' 'ls' Enter".to_string()];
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
    let shims = write_shims(&env);
    let clients = attach_two_clients(&env, "sample").await;
    let before_clients = env.client_states().await.expect("client states before");
    assert_eq!(before_clients.len(), 2, "two isolated clients attached");
    let mcp = spawn_mcp(&env, &shims.shim_dir).await;

    // Both entries perform the same read-only query on @0.
    let http_outcome = http_call_tool_outcome(&mcp, "list-panes", json!({"windowId": "@0"})).await;
    let legacy_outcome =
        legacy_call_tool_outcome(&mcp, "list-panes", json!({"windowId": "@0"})).await;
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
    let audit_lines = read_lines(&shims.tmux_log);
    assert!(!audit_lines.is_empty(), "process audit captured tmux calls");
    assert_eq!(
        verify_readonly(&before_clients, &after_clients, &audit_lines),
        ReadOnlyVerdict::ReadOnly,
        "queries must be read-only with whitelisted tmux subcommands: {audit_lines:?}"
    );
    assert!(
        read_lines(&shims.ssh_log).is_empty(),
        "no SSH invocation allowed"
    );
    assert!(!audit_lines.iter().any(|l| l.contains("capture-pane")
        || l.contains("send-keys")
        || l.contains("execute-command")));

    // Timeout injection: separate MCP process with hanging tmux shim.
    let (hang_dir, hang_log) = write_hang_shim(&env, "hang-shim");
    let hang_mcp = spawn_mcp(&env, &hang_dir).await;
    let started = Instant::now();
    let timeout_outcome =
        http_call_tool_outcome(&hang_mcp, "list-panes", json!({"windowId": "@0"})).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed <= DEADLINE + Duration::from_secs(1),
        "timeout probe stayed within 15s external deadline, took {elapsed:?}"
    );
    assert!(
        matches!(timeout_outcome, QueryOutcome::Timeout(_)),
        "injected hang must classify as Timeout, got {timeout_outcome:?}"
    );
    assert!(
        !reports_match(&timeout_outcome, "%0"),
        "timeout must never report a match"
    );
    let after_timeout_clients = env
        .client_states()
        .await
        .expect("client states after timeout");
    assert_eq!(
        before_clients, after_timeout_clients,
        "focus unchanged after timeout"
    );
    let hang_lines = read_lines(&hang_log);
    assert_eq!(
        hang_lines.len(),
        1,
        "only the single list-panes call attempted: {hang_lines:?}"
    );
    assert!(hang_lines[0].starts_with("list-panes"));
    assert_eq!(
        verify_readonly(&before_clients, &after_timeout_clients, &hang_lines),
        ReadOnlyVerdict::ReadOnly
    );
    assert!(
        !marker.exists(),
        "timeout path must not execute title contents"
    );
    drop(clients);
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
    let shims = write_shims(&env);
    let clients = attach_two_clients(&env, "sample").await;
    let before_clients = env.client_states().await.expect("client states before");
    let mcp = spawn_mcp(&env, &shims.shim_dir).await;

    // initialize + tools/list via actual HTTP entry.
    let init = http_rpc_with_deadline(
        &mcp.base_url,
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "location-readonly-it", "version": "0.1.0"}
        }),
    )
    .await
    .expect("initialize");
    assert_eq!(init["result"]["serverInfo"]["name"], "tmux-mcp-server");
    let tools = http_rpc_with_deadline(&mcp.base_url, 2, "tools/list", json!({}))
        .await
        .expect("tools/list");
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
    let http_panes = http_call_tool_outcome(&mcp, "list-panes", json!({"windowId": "@0"})).await;
    let legacy_panes =
        legacy_call_tool_outcome(&mcp, "list-panes", json!({"windowId": "@0"})).await;
    let http_targets = match &http_panes {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("HTTP list-panes failed: {other:?}"),
    };
    let legacy_targets = match &legacy_panes {
        QueryOutcome::Ok { targets } => targets.clone(),
        other => panic!("legacy list-panes failed: {other:?}"),
    };
    assert_eq!(http_targets, legacy_targets);
    let truth_panes_at_0: Vec<String> = truth
        .lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            (parts.get(1) == Some(&"@0")).then(|| parts[2].to_string())
        })
        .collect();
    let entry_ids: Vec<String> = http_targets.iter().map(|t| t.pane_id.clone()).collect();
    assert_eq!(
        entry_ids, truth_panes_at_0,
        "entry target set equals double-checked truth"
    );

    let _ = http_call_tool_outcome(&mcp, "list-sessions", json!({})).await;
    let _ = legacy_call_tool_outcome(&mcp, "list-windows", json!({"sessionId": "$0"})).await;

    let after_clients = env.client_states().await.expect("client states after");
    let audit_lines = read_lines(&shims.tmux_log);
    assert_eq!(
        verify_readonly(&before_clients, &after_clients, &audit_lines),
        ReadOnlyVerdict::ReadOnly,
        "process audit and client state must stay read-only: {audit_lines:?}"
    );
    assert!(read_lines(&shims.ssh_log).is_empty(), "no SSH calls");
    assert!(!marker.exists());
    drop(clients);
}
