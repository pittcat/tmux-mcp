//! U02 · 核对 pane 所属 server (R-T02 / S-T02 / AT-T02)
//!
//! Read-only verification that pane identity is compared via structured IDs
//! and server PID evidence, never by pane title. Production code is untouched.

#[path = "support/location.rs"]
pub mod fixture;
use fixture::*;
use serde_json::{json, Value};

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
    let Some(socket) = location.socket.as_deref().filter(|s| !s.is_empty()) else {
        return PaneVerdict::InsufficientEvidence("missing socket");
    };
    if socket != truth.socket {
        return PaneVerdict::NoMatch;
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
                .is_some_and(|s| s == location.session_id)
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

fn observations_from_mcp_rows(rows: &[Value], session_id: &str) -> Vec<PaneObservation> {
    rows.iter()
        .map(|v| PaneObservation {
            session_id: Some(session_id.to_owned()),
            window_id: v
                .get("window_id")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            pane_id: v.get("id").and_then(|x| x.as_str()).map(str::to_string),
            title: v.get("title").and_then(|x| x.as_str()).map(str::to_string),
            server_pid: v
                .get("server_pid")
                .and_then(|x| x.as_u64())
                .and_then(|x| u32::try_from(x).ok())
                .filter(|n| *n > 0),
            pane_pid: v
                .get("pane_pid")
                .and_then(|x| x.as_u64())
                .and_then(|x| u32::try_from(x).ok())
                .filter(|n| *n > 0),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Isolated environment and MCP process helpers.
// ---------------------------------------------------------------------------

impl IsolatedEnv {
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

struct LayerResult {
    sessions: Vec<Value>,
    windows: Vec<Value>,
    panes: Vec<Value>,
    observations: Vec<PaneObservation>,
}

async fn query_layers(mcp: &IsolatedMcp) -> LayerResult {
    tokio::time::timeout(DEADLINE, read_layers(mcp))
        .await
        .expect("layer probe deadline")
}

async fn read_layers(mcp: &IsolatedMcp) -> LayerResult {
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

    let sessions = Entry::Rpc.rows(mcp, "list-sessions", json!({})).await;

    let mut observations = Vec::new();
    let mut windows = Vec::new();
    let mut panes = Vec::new();
    for session in &sessions {
        let sid = session["id"].as_str().expect("session id");
        assert!(valid_id('$', sid));
        let children = Entry::Rpc
            .rows(mcp, "list-windows", json!({"sessionId":sid}))
            .await;
        for window in &children {
            let wid = window["id"].as_str().expect("window id");
            assert!(valid_id('@', wid));
            assert_eq!(window["session_id"], sid);
            let rows = Entry::Rpc
                .rows(mcp, "list-panes", json!({"windowId":wid}))
                .await;
            assert!(rows.iter().all(|row| row["window_id"] == wid));
            observations.extend(observations_from_mcp_rows(&rows, sid));
            panes.extend(rows);
        }
        windows.extend(children);
    }
    assert!(!observations.is_empty(), "empty MCP graph");
    LayerResult {
        sessions,
        windows,
        panes,
        observations,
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

    assert_eq!(
        evaluate_pane(&valid, &truth, &[obs[0].clone(), obs[0].clone()]),
        PaneVerdict::Ambiguous(2)
    );
    let rows = [json!({"server_pid":4294967697u64,"pane_pid":402,"id":"%12"})];
    let parsed = observations_from_mcp_rows(&rows, "$0");
    assert!(parsed[0].server_pid.is_none() && parsed[0].window_id.is_none());
    for malformed in [
        PaneLocation {
            socket: None,
            ..valid.clone()
        },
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

    let shim_a = env_a.shims("a", false);
    let shim_b = env_b.shims("b", false);
    let mcp_a = spawn_mcp(&env_a, &shim_a).await;
    let mcp_b = spawn_mcp(&env_b, &shim_b).await;

    let layers_a = query_layers(&mcp_a).await;
    let layers_b = query_layers(&mcp_b).await;

    // Each list equals its own server's real pane/session/window ID sets.
    for (truth, layers) in [(&truth_a, &layers_a), (&truth_b, &layers_b)] {
        for (rows, field) in [
            (&layers.sessions, 0),
            (&layers.windows, 1),
            (&layers.panes, 2),
        ] {
            use std::collections::BTreeSet;
            let actual: BTreeSet<_> = rows
                .iter()
                .map(|r| r["id"].as_str().expect("structured id"))
                .collect();
            let expected: BTreeSet<_> = truth
                .panes
                .iter()
                .map(|p| {
                    [
                        p.session_id.as_str(),
                        p.window_id.as_str(),
                        p.pane_id.as_str(),
                    ][field]
                })
                .collect();
            assert_eq!(actual, expected);
        }
        let actual: std::collections::BTreeSet<_> = layers
            .observations
            .iter()
            .map(|o| (&o.session_id, &o.window_id, &o.pane_id))
            .map(|(s, w, p)| {
                (
                    s.as_deref().unwrap(),
                    w.as_deref().unwrap(),
                    p.as_deref().unwrap(),
                )
            })
            .collect();
        let expected: std::collections::BTreeSet<_> = truth
            .panes
            .iter()
            .map(|p| {
                (
                    p.session_id.as_str(),
                    p.window_id.as_str(),
                    p.pane_id.as_str(),
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }

    let obs_a = layers_a.observations;
    let obs_b = layers_b.observations;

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
    let obs_a2 = layers_a2.observations;
    let obs_b2 = layers_b2.observations;
    assert_eq!(obs_a2[0].title.as_deref(), Some("same:title;id"));
    assert_eq!(obs_b2[0].title.as_deref(), Some("same:title;id"));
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
    let shim_dir = env.shims("pane", false);
    let mcp = spawn_mcp(&env, &shim_dir).await;
    let layers = query_layers(&mcp).await;

    // Per-field comparison against independent truth; missing fields listed.
    let truth_pane = truth.panes.first().expect("truth pane").clone();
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
    let obs = layers.observations;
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
