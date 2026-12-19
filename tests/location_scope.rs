//! U01 · 识别不可验证的目标主机 (R-T01 / S-T01 / AT-T01)
//!
//! Read-only verification that a historical pane location is only queried when
//! both host and socket exactly match the locally authorized isolated mapping.
//! Production code is untouched; all classification happens inside this test.

#[path = "support/location.rs"]
pub mod fixture;
use fixture::*;
use serde_json::{json, Value};
use std::path::Path;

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

impl IsolatedEnv {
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

async fn authorized_sessions(
    table: &AuthorizationTable,
    target: &LocationTarget,
    mcp: &IsolatedMcp,
) -> Result<Vec<Value>, ScopeVerdict> {
    let verdict = evaluate_scope(table, target);
    if verdict != ScopeVerdict::Authorized {
        return Err(verdict);
    }
    Ok(Entry::Rpc.rows(mcp, "list-sessions", json!({})).await)
}

/// Runs a read-only authorized probe; returns verdict, tmux subprocess count
/// caused by this probe, and the raw output.
async fn authorized_probe(
    table: &AuthorizationTable,
    target: &LocationTarget,
    env: &IsolatedEnv,
    shim_dir: &Path,
) -> (ScopeVerdict, usize, String) {
    let verdict = evaluate_scope(table, target);
    let before = audit(shim_dir).len();
    let mut output = String::new();
    if verdict == ScopeVerdict::Authorized {
        assert_eq!(table.socket, env.socket.to_str().unwrap());

        // Always use the local shim and socket, never a command from the event.
        let mut cmd = tokio::process::Command::new(shim_dir.join("tmux"));
        cmd.args(["list-sessions", "-F", SESSIONS])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", &env.home)
            .env("TMUX_TMPDIR", &env.tmux_tmpdir)
            .env("LOCATION_TMUX", &env.real_tmux)
            .env_remove("LOCATION_HANG");
        let out = run_with_deadline(cmd).await.expect("authorized probe");
        assert!(out.status.success());
        output = String::from_utf8(out.stdout).unwrap();
    }
    let calls = audit(shim_dir);
    assert!(calls.iter().all(|a| allowed(a)));
    (verdict, calls.len() - before, output)
}

async fn event_probe(
    table: &AuthorizationTable,
    event: &Value,
    env: &IsolatedEnv,
    dir: &Path,
) -> ScopeVerdict {
    if event["schema_version"].as_u64() != Some(1) {
        return ScopeVerdict::Unverifiable("unsupported schema");
    }
    let tmux = &event["location"]["tmux"];
    for field in ["server_pid", "pane_pid"] {
        if !tmux[field]
            .as_u64()
            .is_some_and(|n| n > 0 && u32::try_from(n).is_ok())
        {
            return ScopeVerdict::Unverifiable("missing or invalid PID");
        }
    }
    for (field, prefix) in [("session_id", '$'), ("window_id", '@'), ("pane_id", '%')] {
        if !tmux[field].as_str().is_some_and(|id| valid_id(prefix, id)) {
            return ScopeVerdict::Unverifiable("missing or invalid ID");
        }
    }
    let target = LocationTarget {
        host_id: event["host_id"].as_str().map(str::to_owned),
        socket: tmux["socket"].as_str().map(str::to_owned),
    };
    authorized_probe(table, &target, env, dir).await.0
}

#[tokio::test]
async fn case_01_event_schema_and_identity_gate_queries() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.unwrap();
    let dir = env.shims("event", false);
    let table = AuthorizationTable {
        host_id: "isolated-host-a".into(),
        socket: env.socket.display().to_string(),
    };
    let ids = env
        .tmux(&[
            "list-panes",
            "-a",
            "-F",
            "#{pid} #{pane_pid} #{session_id} #{window_id} #{pane_id}",
        ])
        .await
        .unwrap();
    let ids: Vec<_> = ids.split_whitespace().collect();
    assert_eq!(ids.len(), 5);
    let event = json!({"schema_version":1,"host_id":table.host_id,"location":{"tmux":{
        "socket":table.socket,"server_pid":ids[0].parse::<u32>().unwrap(),"pane_pid":ids[1].parse::<u32>().unwrap(),
        "session_id":ids[2],"window_id":ids[3],"pane_id":ids[4]}}});
    let mut invalid = Vec::new();
    for key in ["schema_version", "host_id", "location"] {
        let mut bad = event.clone();
        bad.as_object_mut().unwrap().remove(key);
        invalid.push(bad);
    }
    for field in [
        "socket",
        "server_pid",
        "pane_pid",
        "pane_id",
        "window_id",
        "session_id",
    ] {
        let mut bad = event.clone();
        bad["location"]["tmux"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        invalid.push(bad);
    }
    for (path, value) in [
        ("/schema_version", json!(2)),
        ("/location/tmux", Value::Null),
        ("/location/tmux/socket", Value::Null),
        ("/location/tmux/pane_pid", json!(4294967297_u64)),
        ("/location/tmux/server_pid", json!("1")),
        ("/location/tmux/pane_id", json!("bad")),
    ] {
        let mut bad = event.clone();
        *bad.pointer_mut(path).unwrap() = value;
        invalid.push(bad);
    }
    for bad in invalid {
        assert!(matches!(
            event_probe(&table, &bad, &env, &dir).await,
            ScopeVerdict::Unverifiable(_)
        ));
        assert!(audit(&dir).is_empty());
    }
    assert_eq!(
        event_probe(&table, &event, &env, &dir).await,
        ScopeVerdict::Authorized
    );
    assert_eq!(audit(&dir).len(), 1);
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
    let shim_dir = env.shims("scope", false);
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
        let (verdict, count, _) = authorized_probe(&table, &target, &env, &shim_dir).await;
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
    let (verdict, count, output) = authorized_probe(&table, &valid, &env, &shim_dir).await;
    assert_eq!(verdict, ScopeVerdict::Authorized);
    assert!(count > 0, "valid target must issue the authorized query");
    assert!(
        output.contains("$0␞0␞1␞sample"),
        "authorized probe should observe isolated session, got: {output:?}"
    );
    assert_eq!(count, 1);
}

// ---------------------------------------------------------------------------
// IT01 · real host + real MCP binary evidence.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_01_it01_real_host_and_mcp_scope_evidence() {
    let env = IsolatedEnv::new();
    env.start_server("sample").await.expect("start tmux server");
    let shim_dir = env.shims("scope", false);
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
    let baseline = audit(&shim_dir).len();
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
        let verdict = authorized_sessions(&table, &target, &mcp).await;
        assert!(matches!(verdict, Err(ScopeVerdict::Unverifiable(_))));
    }
    assert_eq!(audit(&shim_dir).len(), baseline);

    // Authorized query through the real MCP binary.
    let valid = LocationTarget {
        host_id: Some(table.host_id.clone()),
        socket: Some(table.socket.clone()),
    };
    let mcp_sessions = authorized_sessions(&table, &valid, &mcp)
        .await
        .expect("authorized sessions");
    assert_eq!(mcp_sessions.len(), 1);
    let mcp_rows: Vec<String> = mcp_sessions
        .iter()
        .map(|s| {
            format!(
                "{}\t{}\t{}\t{}",
                s["id"].as_str().expect("session id"),
                s["name"].as_str().expect("session name"),
                if s["attached"].as_bool().expect("attached") {
                    "1"
                } else {
                    "0"
                },
                s["windows"].as_u64().expect("window count")
            )
        })
        .collect();
    let truth = env.list_sessions_truth().await.expect("truth list");
    assert_eq!(
        mcp_rows,
        truth.lines().map(|l| l.to_string()).collect::<Vec<_>>(),
        "MCP session fields must match independent tmux truth"
    );
    assert_eq!(audit(&shim_dir).len(), baseline + 1);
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
    let shim_dir = env.shims("scope", false);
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
        let (verdict, count, _) = authorized_probe(&table, &target, &env, &shim_dir).await;
        assert!(
            matches!(verdict, ScopeVerdict::Unverifiable(_)),
            "command-injection payload must be unverifiable"
        );
        assert_eq!(count, 0, "no tmux subprocess may be spawned for payload");
        assert!(!marker.exists(), "payload must never be executed");
    }
}
