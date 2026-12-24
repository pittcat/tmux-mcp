use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::time::sleep;

struct AgentEnv {
    tmp: TempDir,
    tmux_tmpdir: PathBuf,
    home: PathBuf,
}

impl AgentEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let tmux_tmpdir = root.join("tmux");
        let home = root.join("home");
        std::fs::create_dir_all(&tmux_tmpdir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Self {
            tmp,
            tmux_tmpdir,
            home,
        }
    }

    fn real_tmux() -> String {
        for candidate in [
            "/opt/homebrew/bin/tmux",
            "/usr/local/bin/tmux",
            "/usr/bin/tmux",
        ] {
            if std::path::Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }
        let out = Command::new("bash")
            .args(["-c", "command -v tmux"])
            .output()
            .expect("locate tmux");
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(!path.is_empty(), "tmux must be installed");
        path
    }

    fn default_socket(&self) -> PathBuf {
        self.tmux_tmpdir.join("isolated-default.sock")
    }

    fn tmux_cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(Self::real_tmux());
        let has_socket_arg = args.iter().any(|a| *a == "-L" || *a == "-S");
        if !has_socket_arg {
            cmd.arg("-S").arg(self.default_socket());
        }
        cmd.args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.tmux_tmpdir)
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::null());
        cmd
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = self.tmux_cmd(args).output().expect("run tmux");
        assert!(
            out.status.success(),
            "tmux {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn start_session(&self, name: &str) {
        self.tmux(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            name,
            "-x",
            "100",
            "-y",
            "30",
        ]);
    }

    fn socket_path(&self) -> String {
        self.tmux(&["display-message", "-p", "#{socket_path}"])
    }

    fn spawn_server(&self, extra_env: &[(&str, &str)]) -> McpServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-mcp-server"));
        cmd.env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("TMUX_MCP_SOCKET")
            .env("TMUX_MCP_SOCKET_PATH", self.default_socket())
            .env_remove("TMUX_MCP_TOOLS")
            .env_remove("TMUX_MCP_EXCLUDE_TOOLS")
            .env_remove("TMUX_MCP_TOOLSETS")
            .env_remove("TMUX_MCP_SUPPRESS_HISTORY")
            .env_remove("TMUX_MCP_WAIT_MAX_SECONDS")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.tmux_tmpdir)
            .env("SHELL", "/bin/sh")
            .env("TMUX_MCP_BIND_ADDR", addr.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if extra_env.iter().any(|(key, _)| *key == "TMUX_MCP_SOCKET") {
            cmd.env_remove("TMUX_MCP_SOCKET_PATH");
        }
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        let child = cmd.spawn().expect("spawn tmux-mcp-server");
        McpServer {
            base_url: format!("http://{addr}"),
            child,
        }
    }

    fn start_named_session(&self, socket: &str, session: &str) {
        let out = self
            .tmux_cmd(&[
                "-f",
                "/dev/null",
                "-L",
                socket,
                "new-session",
                "-d",
                "-s",
                session,
                "-x",
                "100",
                "-y",
                "30",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "named tmux failed");
    }
}

impl Drop for AgentEnv {
    fn drop(&mut self) {
        let default_sock = self.default_socket();
        if default_sock.exists() {
            let _ = Command::new(Self::real_tmux())
                .arg("-S")
                .arg(&default_sock)
                .arg("kill-server")
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let socket_dir = self.tmux_tmpdir.join(format!(
            "tmux-{}",
            String::from_utf8_lossy(&Command::new("id").arg("-u").output().unwrap().stdout).trim()
        ));
        if let Ok(entries) = std::fs::read_dir(&socket_dir) {
            for entry in entries.flatten() {
                let socket = entry.path();
                let _ = Command::new(Self::real_tmux())
                    .arg("-S")
                    .arg(&socket)
                    .arg("kill-server")
                    .env_remove("TMUX")
                    .env_remove("TMUX_PANE")
                    .env("HOME", &self.home)
                    .env("TMUX_TMPDIR", &self.tmux_tmpdir)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

struct McpServer {
    base_url: String,
    child: Child,
}

impl Drop for McpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

async fn rpc(server: &McpServer, method: &str, params: Value) -> Value {
    client()
        .post(format!("{}/mcp", server.base_url))
        .header("MCP-Protocol-Version", "2025-03-26")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        }))
        .send()
        .await
        .expect("rpc send")
        .error_for_status()
        .expect("rpc status")
        .json()
        .await
        .expect("rpc json")
}

async fn initialize(server: &McpServer) -> Value {
    rpc(
        server,
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "agent-tools-test", "version": "0.1.0"}
        }),
    )
    .await
}

async fn wait_ready(server: &McpServer) -> bool {
    let started = Instant::now();
    loop {
        if client()
            .get(format!("{}/mcp/tools", server.base_url))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            return true;
        }
        if started.elapsed() >= Duration::from_secs(5) {
            return false;
        }
        sleep(Duration::from_millis(50)).await;
    }
}

async fn call_tool(server: &McpServer, name: &str, arguments: Value) -> Value {
    let body = rpc(
        server,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await;
    assert!(body.get("error").is_none(), "protocol error: {body}");
    body["result"].clone()
}

async fn call_ok(server: &McpServer, name: &str, arguments: Value) -> Value {
    let result = call_tool(server, name, arguments).await;
    assert_ne!(result["isError"], json!(true), "tool error: {result}");
    result
}

fn structured(result: &Value) -> Value {
    result["structuredContent"].clone()
}

fn text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn call_tool_error(server: &McpServer, name: &str, arguments: Value) -> Value {
    let result = call_tool(server, name, arguments).await;
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    result
}

fn spawn(env: &AgentEnv, extra_env: &[(&str, &str)]) -> McpServer {
    let server = env.spawn_server(extra_env);
    // wait_ready is async; callers use spawn_and_ready instead.
    server
}

async fn spawn_ready(env: &AgentEnv, extra_env: &[(&str, &str)]) -> McpServer {
    for _ in 0..5 {
        let server = spawn(env, extra_env);
        if wait_ready(&server).await {
            return server;
        }
    }
    panic!("server not ready after retries");
}

#[tokio::test]
async fn p0_protocol_run_command_and_errors() {
    let env = AgentEnv::new();
    env.start_session("base");
    let server = spawn_ready(&env, &[]).await;

    let init = initialize(&server).await;
    let instructions = init["result"]["instructions"].as_str().unwrap_or("");
    assert!(instructions.contains("run-command"));
    assert!(init["result"]["capabilities"]["prompts"].is_object());
    assert!(init["result"]["capabilities"]["tools"].is_object());

    let tools = rpc(&server, "tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"run-command"));
    assert!(!names.contains(&"kill-pane"));
    assert!(!names.contains(&"kill-server"));
    for tool in tools {
        let annotations = tool["annotations"].as_object().unwrap();
        for key in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(annotations[key].is_boolean(), "missing {key}: {tool}");
        }
        assert_eq!(tool["outputSchema"]["type"], "object");
    }
    let capture = tools.iter().find(|t| t["name"] == "capture-pane").unwrap();
    assert_eq!(
        capture["inputSchema"]["properties"]["lines"]["type"],
        "number"
    );

    let missing = call_tool_error(&server, "capture-pane", json!({})).await;
    assert!(text(&missing).contains("paneId"));
    assert_eq!(missing["_meta"]["expected"], true);

    let disabled = rpc(
        &server,
        "tools/call",
        json!({"name": "kill-pane", "arguments": {"paneId": "%0"}}),
    )
    .await;
    assert_eq!(disabled["error"]["code"], -32601);
    assert!(disabled["error"]["message"]
        .as_str()
        .unwrap()
        .contains("not enabled"));

    let started = Instant::now();
    let result = call_ok(
        &server,
        "run-command",
        json!({
            "paneId": "%0",
            "command": "printf 'alpha\\nbeta\\n'; exit 7"
        }),
    )
    .await;
    let data = structured(&result);
    assert_eq!(data["exit_status"], 7);
    assert_eq!(data["timed_out"], false);
    assert_eq!(data["effective_timeout"], 30.0);
    let output = data["output"].as_str().unwrap();
    assert!(
        output.contains("alpha") && output.contains("beta"),
        "{output}"
    );
    assert!(!output.contains("__tmux_mcp_s"));
    assert!(!output.contains("@tmux_mcp_status_"));
    assert!(!output.contains("tmux_mcp_r_"));
    assert!(started.elapsed() < Duration::from_secs(5));

    let multiline = call_tool_error(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "echo a\necho b"}),
    )
    .await;
    assert!(text(&multiline).contains("single line"));

    let started = Instant::now();
    let timed = call_ok(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "sleep 5", "timeoutSeconds": 0.3}),
    )
    .await;
    assert_eq!(structured(&timed)["timed_out"], true);
    assert!(structured(&timed)["exit_status"].is_null());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn p0_self_kill_protection() {
    let env = AgentEnv::new();
    env.start_session("base");
    let socket = env.socket_path();
    let tmux_env = format!("{socket},12345,$0");
    let server = spawn_ready(
        &env,
        &[
            ("TMUX", tmux_env.as_str()),
            ("TMUX_PANE", "%0"),
            ("TMUX_MCP_TOOLSETS", "inspect,manage,execute,teardown"),
        ],
    )
    .await;
    initialize(&server).await;
    let refused = call_tool_error(&server, "kill-session", json!({"sessionId": "$0"})).await;
    assert!(
        text(&refused).contains("refusing to kill"),
        "{}",
        text(&refused)
    );
    let sessions = call_ok(&server, "list-sessions", json!({})).await;
    assert!(text(&sessions).contains("\"name\": \"base\""));
}

#[tokio::test]
async fn p1_observation_and_waits() {
    let env = AgentEnv::new();
    env.start_session("base");
    let server = spawn_ready(&env, &[]).await;
    initialize(&server).await;

    call_ok(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "printf 'OLD-UNIQUE\\n'"}),
    )
    .await;

    let snap = call_ok(&server, "snapshot-pane", json!({"paneId": "%0"})).await;
    let snap_data = structured(&snap);
    assert!(snap_data["content"]
        .as_str()
        .unwrap()
        .contains("OLD-UNIQUE"));
    assert!(snap_data["width"].as_u64().unwrap() > 0);
    assert!(!snap_data["pane_pid"].as_str().unwrap().is_empty());
    assert_eq!(snap_data["pane_dead"], false);

    call_ok(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "printf 'l1\\nl2\\nl3\\n'"}),
    )
    .await;
    let snap1 = call_ok(
        &server,
        "snapshot-pane",
        json!({"paneId": "%0", "maxLines": 1}),
    )
    .await;
    let snap1_data = structured(&snap1);
    assert_eq!(snap1_data["content_truncated"], true);
    assert!(snap1_data["content_truncated_lines"].as_u64().unwrap() > 0);
    assert!(!snap1_data["content"].as_str().unwrap().is_empty());

    let first = call_ok(&server, "capture-since", json!({"paneId": "%0"})).await;
    let first_data = structured(&first);
    let cursor = first_data["cursor"].as_str().unwrap().to_string();
    assert!(!cursor.is_empty());
    call_ok(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "printf 'NEW-ONLY-TOKEN\\n'"}),
    )
    .await;
    let second = call_ok(&server, "capture-since", json!({"cursor": cursor})).await;
    let second_data = structured(&second);
    let lines = serde_json::to_string(&second_data["lines"]).unwrap();
    assert!(lines.contains("NEW-ONLY-TOKEN"), "{lines}");
    assert_ne!(second_data["cursor"].as_str().unwrap(), cursor);

    let bad = call_tool_error(&server, "capture-since", json!({"cursor": "nope"})).await;
    assert!(text(&bad).contains("invalid capture-since cursor"));

    // Bounded wait for authored-async output
    call_ok(
        &server,
        "execute-command",
        json!({
            "paneId": "%0",
            "command": "sleep 0.3; printf 'READY-%s\\n' TOKEN",
            "rawMode": true
        }),
    )
    .await;
    let waited = call_ok(
        &server,
        "wait-for-text",
        json!({
            "paneId": "%0",
            "patterns": ["READY-TOKEN"],
            "timeoutSeconds": 5
        }),
    )
    .await;
    let waited_data = structured(&waited);
    assert_eq!(waited_data["outcome"], "matched");
    assert_eq!(waited_data["found"], true);
    assert_eq!(waited_data["matched_index"], 0);
    assert!(waited_data["elapsed_seconds"].as_f64().unwrap() < 5.0);

    call_ok(
        &server,
        "execute-command",
        json!({
            "paneId": "%0",
            "command": "sleep 0.2; printf 'FAIL\\n'",
            "rawMode": true
        }),
    )
    .await;
    let stopped = call_ok(
        &server,
        "wait-for-text",
        json!({
            "paneId": "%0",
            "patterns": ["NEVER"],
            "stop": ["FAIL"],
            "timeoutSeconds": 3
        }),
    )
    .await;
    let stopped_data = structured(&stopped);
    assert_eq!(stopped_data["outcome"], "stopped");
    assert_eq!(stopped_data["found"], false);
    assert_eq!(stopped_data["matched_index"], 0);

    let quiet = call_ok(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": ["NEVER-EVER"], "timeoutSeconds": 0.2}),
    )
    .await;
    let quiet_data = structured(&quiet);
    assert_eq!(quiet_data["outcome"], "timeout");
    assert_eq!(quiet_data["effective_timeout"], 0.2);

    call_ok(
        &server,
        "run-command",
        json!({"paneId": "%0", "command": "printf 'PRE-EXIST\\n'"}),
    )
    .await;
    let preexisting = call_ok(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": ["PRE-EXIST"], "timeoutSeconds": 0.2}),
    )
    .await;
    let pre_data = structured(&preexisting);
    assert_eq!(pre_data["outcome"], "timeout");
    assert_eq!(pre_data["matched_at_entry"], true);

    let invalid_regex = call_tool_error(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": ["("], "regex": true, "timeoutSeconds": 1}),
    )
    .await;
    assert!(text(&invalid_regex).contains("Invalid regex pattern"));
    let empty_patterns = call_tool_error(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": [], "timeoutSeconds": 1}),
    )
    .await;
    assert!(text(&empty_patterns).contains("patterns"));

    call_ok(
        &server,
        "execute-command",
        json!({
            "paneId": "%0",
            "command": "sleep 0.2; tmux wait-for -S agentchan",
            "rawMode": true
        }),
    )
    .await;
    let signalled = call_ok(
        &server,
        "wait-for-channel",
        json!({"channel": "agentchan", "timeoutSeconds": 3}),
    )
    .await;
    assert_eq!(structured(&signalled)["signalled"], true);
    let timed = call_ok(
        &server,
        "wait-for-channel",
        json!({"channel": "never-signalled", "timeoutSeconds": 0.2}),
    )
    .await;
    assert_eq!(structured(&timed)["timed_out"], true);
    assert_eq!(structured(&timed)["effective_timeout"], 0.2);
}

#[tokio::test]
async fn p1_spawn_env_targeting_and_multi_socket() {
    let env = AgentEnv::new();
    env.start_session("base");
    let server = spawn_ready(&env, &[]).await;
    initialize(&server).await;

    let dir = env.tmp.path().join("workdir");
    std::fs::create_dir_all(&dir).unwrap();
    let created = call_ok(
        &server,
        "create-session",
        json!({
            "name": "second",
            "startDirectory": dir,
            "environment": {"FOO": "bar"},
            "suppressPersistentHistory": true
        }),
    )
    .await;
    assert_eq!(structured(&created)["session"]["name"], "second");
    let windows = call_ok(&server, "list-windows", json!({})).await;
    let windows_count = structured(&windows)["windows"].as_array().unwrap().len();
    assert!(windows_count >= 2);
    let panes = call_ok(&server, "list-panes", json!({})).await;
    let panes_count = structured(&panes)["panes"].as_array().unwrap().len();
    assert!(panes_count >= 2);

    let snap = call_ok(&server, "snapshot-pane", json!({"sessionName": "second"})).await;
    let pane_id = structured(&snap)["id"].as_str().unwrap().to_string();
    assert!(pane_id.starts_with('%'));

    let env_out = call_ok(
        &server,
        "run-command",
        json!({
            "paneId": pane_id,
            "command": "printf 'VAL:%s:HIST:%s:END\\n' \"$FOO\" \"$HISTFILE\""
        }),
    )
    .await;
    let output = structured(&env_out)["output"].as_str().unwrap().to_string();
    assert!(output.contains("VAL:bar:HIST::END"), "{output}");

    let missing_target = call_tool_error(&server, "snapshot-pane", json!({})).await;
    assert!(text(&missing_target).contains("pane target required"));

    // list-servers discovers the isolated default socket
    let servers = call_ok(&server, "list-servers", json!({})).await;
    let servers_data = structured(&servers);
    let servers_arr = servers_data["servers"].as_array().unwrap();
    assert!(!servers_arr.is_empty());
    assert!(servers_arr[0]["socket_path"].is_string());
}

#[tokio::test]
async fn p1_multi_socket_targeting() {
    let env = AgentEnv::new();
    env.start_named_session("alpha", "alpha_sess");
    env.start_named_session("beta", "beta_sess");
    let server = spawn_ready(&env, &[("TMUX_MCP_SOCKET", "alpha")]).await;
    initialize(&server).await;

    let alpha = call_ok(&server, "list-sessions", json!({})).await;
    assert!(text(&alpha).contains("alpha_sess"), "{}", text(&alpha));
    let beta = call_ok(&server, "list-sessions", json!({"socketName": "beta"})).await;
    assert!(text(&beta).contains("beta_sess"), "{}", text(&beta));

    let servers = call_ok(&server, "list-servers", json!({})).await;
    let data = structured(&servers);
    let arr = data["servers"].as_array().unwrap();
    assert!(arr.len() >= 2, "{servers}");
    let paths: Vec<&str> = arr
        .iter()
        .filter_map(|entry| entry["socket_path"].as_str())
        .collect();
    assert!(paths.iter().any(|p| p.ends_with("alpha")), "{paths:?}");
    assert!(paths.iter().any(|p| p.ends_with("beta")), "{paths:?}");
}

#[tokio::test]
async fn p2_tools_prompts_resources_batch() {
    let env = AgentEnv::new();
    env.start_session("base");
    let server = spawn_ready(
        &env,
        &[("TMUX_MCP_TOOLSETS", "inspect,manage,execute,teardown")],
    )
    .await;
    initialize(&server).await;

    // send-keys + wait
    call_ok(
        &server,
        "send-keys",
        json!({
            "paneId": "%0",
            "keys": "sleep 0.2; printf 'SENT-%s\\n' OK",
            "literal": true,
            "enter": true
        }),
    )
    .await;
    let sent_wait = call_ok(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": ["SENT-OK"], "timeoutSeconds": 3}),
    )
    .await;
    assert_eq!(structured(&sent_wait)["outcome"], "matched");

    // display-message validation
    let dm = call_ok(
        &server,
        "display-message",
        json!({"paneId": "%0", "formatString": "#{pane_id}"}),
    )
    .await;
    assert_eq!(structured(&dm)["value"], "%0");
    let marker = env.tmp.path().join("display-pwned");
    let bad_fmt = call_tool_error(
        &server,
        "display-message",
        json!({
            "paneId": "%0",
            "formatString": format!("#(touch {})", marker.display())
        }),
    )
    .await;
    assert!(text(&bad_fmt).contains("formatString"));
    assert!(!marker.exists());

    // search-panes
    call_ok(
        &server,
        "run-command",
        json!({
            "paneId": "%0",
            "command": "printf 'MATCHONE-one\\nMATCHONE-two\\nother\\n'"
        }),
    )
    .await;
    let search = call_ok(&server, "search-panes", json!({"pattern": "matchone"})).await;
    let search_data = structured(&search);
    let matches = search_data["matches"].as_array().unwrap();
    let pane_match = matches
        .iter()
        .find(|item| item["pane_id"] == "%0")
        .expect("pane match");
    let joined = serde_json::to_string(&pane_match["matched_lines"]).unwrap();
    assert!(joined.contains("MATCHONE-one") && joined.contains("MATCHONE-two"));
    let limited = call_ok(
        &server,
        "search-panes",
        json!({"pattern": "matchone", "maxMatchedLinesPerPane": 1}),
    )
    .await;
    let limited_data = structured(&limited);
    let limited_match = limited_data["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["pane_id"] == "%0")
        .unwrap();
    assert_eq!(limited_match["matched_lines_truncated"], true);
    assert_eq!(
        limited_match["matched_lines"][0].as_str().unwrap(),
        "MATCHONE-two"
    );
    let invalid_re = call_tool_error(
        &server,
        "search-panes",
        json!({"pattern": "(", "regex": true}),
    )
    .await;
    assert!(text(&invalid_re).contains("Invalid regex pattern"));

    // info and management
    let session_info = call_ok(&server, "get-session-info", json!({"sessionId": "$0"})).await;
    assert_eq!(structured(&session_info)["session"]["id"], "$0");
    let window_info = call_ok(&server, "get-window-info", json!({"windowId": "@0"})).await;
    assert_eq!(structured(&window_info)["window"]["id"], "@0");
    let pane_info = call_ok(&server, "get-pane-info", json!({"paneId": "%0"})).await;
    let pane_data = structured(&pane_info)["pane"].clone();
    assert!(!pane_data["pane_pid"].as_str().unwrap().is_empty());

    let renamed = call_ok(
        &server,
        "rename-session",
        json!({"sessionId": "$0", "newName": "renamed"}),
    )
    .await;
    assert_eq!(structured(&renamed)["session"]["name"], "renamed");
    let renamed_w = call_ok(
        &server,
        "rename-window",
        json!({"windowId": "@0", "newName": "main"}),
    )
    .await;
    assert_eq!(structured(&renamed_w)["window"]["name"], "main");

    let split = call_ok(
        &server,
        "split-pane",
        json!({"paneId": "%0", "direction": "horizontal"}),
    )
    .await;
    let new_pane = structured(&split)["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_ok(&server, "select-pane", json!({"paneId": new_pane})).await;
    let panes = call_ok(&server, "list-panes", json!({"windowId": "@0"})).await;
    let pane_rows = structured(&panes)["panes"].as_array().unwrap().clone();
    assert!(pane_rows
        .iter()
        .any(|row| row["id"] == new_pane.as_str() && row["active"] == true));

    call_ok(&server, "select-window", json!({"windowId": "@0"})).await;
    call_ok(
        &server,
        "resize-window",
        json!({"windowId": "@0", "width": 120, "height": 40}),
    )
    .await;
    let resized = call_ok(&server, "snapshot-pane", json!({"paneId": "%0"})).await;
    assert_eq!(structured(&resized)["width"], 60);
    call_ok(
        &server,
        "resize-pane",
        json!({"paneId": new_pane, "width": 50}),
    )
    .await;
    call_ok(
        &server,
        "select-layout",
        json!({"windowId": "@0", "layout": "even-vertical"}),
    )
    .await;

    // options
    call_ok(
        &server,
        "set-option",
        json!({"name": "@foo", "value": "bar", "scope": "session", "sessionId": "$0"}),
    )
    .await;
    let opt = call_ok(
        &server,
        "show-option",
        json!({"name": "@foo", "scope": "session", "sessionId": "$0"}),
    )
    .await;
    assert_eq!(structured(&opt)["value"], "bar");
    assert_eq!(structured(&opt)["set"], true);
    let missing_opt = call_ok(
        &server,
        "show-option",
        json!({"name": "@missing-option", "scope": "server"}),
    )
    .await;
    assert_eq!(structured(&missing_opt)["value"], "");
    assert_eq!(structured(&missing_opt)["set"], false);

    // environment
    call_ok(
        &server,
        "set-environment",
        json!({"name": "MY_VAR", "value": "hello", "sessionId": "$0"}),
    )
    .await;
    let show_env = call_ok(&server, "show-environment", json!({"sessionId": "$0"})).await;
    let env_vars = serde_json::to_string(&structured(&show_env)["variables"]).unwrap();
    assert!(env_vars.contains("MY_VAR=hello"), "{env_vars}");
    call_ok(
        &server,
        "set-environment",
        json!({"name": "MY_VAR", "unset": true, "sessionId": "$0"}),
    )
    .await;

    // buffers
    call_ok(
        &server,
        "load-buffer",
        json!({"bufferName": "b1", "data": "bufdata"}),
    )
    .await;
    let show_buf = call_ok(&server, "show-buffer", json!({"bufferName": "b1"})).await;
    assert_eq!(structured(&show_buf)["data"], "bufdata");
    call_ok(
        &server,
        "paste-buffer",
        json!({"bufferName": "b1", "paneId": "%0"}),
    )
    .await;
    let pasted_snap = call_ok(&server, "snapshot-pane", json!({"paneId": "%0"})).await;
    assert!(structured(&pasted_snap)["content"]
        .as_str()
        .unwrap()
        .contains("bufdata"));
    call_ok(&server, "delete-buffer", json!({"bufferName": "b1"})).await;
    let gone = call_tool_error(&server, "show-buffer", json!({"bufferName": "b1"})).await;
    assert!(gone["isError"] == true);

    // hooks
    let hooks = call_ok(&server, "show-hooks", json!({"scope": "global"})).await;
    assert!(structured(&hooks)["hooks"].is_array());
    let hook = call_ok(
        &server,
        "show-hook",
        json!({"name": "client-attached", "scope": "global"}),
    )
    .await;
    assert!(structured(&hook)["value"].is_string());

    // clear + respawn
    call_ok(&server, "clear-pane", json!({"paneId": "%0"})).await;
    let old_pid = call_ok(&server, "get-pane-info", json!({"paneId": "%0"})).await;
    let old_pid = structured(&old_pid)["pane"]["pane_pid"]
        .as_str()
        .unwrap()
        .to_string();
    call_ok(
        &server,
        "respawn-pane",
        json!({"paneId": "%0", "kill": true, "command": "cat"}),
    )
    .await;
    sleep(Duration::from_millis(200)).await;
    let new_pid = call_ok(&server, "get-pane-info", json!({"paneId": "%0"})).await;
    let new_pid = structured(&new_pid)["pane"]["pane_pid"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(old_pid, new_pid);

    // prompts
    let prompts = rpc(&server, "prompts/list", json!({})).await;
    let prompt_names: Vec<&str> = prompts["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(prompt_names.len(), 4);
    assert!(prompt_names.contains(&"run_and_wait"));
    let prompt = rpc(
        &server,
        "prompts/get",
        json!({"name": "run_and_wait", "arguments": {"command": "echo hi", "pane_id": "%0"}}),
    )
    .await;
    let prompt_text = prompt["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(prompt_text.contains("echo hi") && prompt_text.contains("%0"));
    let missing_arg = rpc(
        &server,
        "prompts/get",
        json!({"name": "run_and_wait", "arguments": {"command": "echo hi"}}),
    )
    .await;
    assert_eq!(missing_arg["error"]["code"], -32602);

    // resources
    let templates = rpc(&server, "resources/templates/list", json!({})).await;
    let template_uris: Vec<&str> = templates["result"]["resourceTemplates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["uriTemplate"].as_str())
        .collect();
    assert_eq!(template_uris.len(), 6);
    assert!(template_uris.contains(&"tmux://panes/{paneId}/content"));
    for uri in [
        "tmux://sessions",
        "tmux://sessions/$0",
        "tmux://sessions/$0/windows",
        "tmux://windows/@0",
        "tmux://panes/%0",
        "tmux://panes/%0/content",
        "tmux://pane/%0",
    ] {
        let read = rpc(&server, "resources/read", json!({"uri": uri})).await;
        assert!(
            read["result"]["contents"][0]["text"].is_string(),
            "uri {uri}: {read}"
        );
    }
    let bad_uri = rpc(&server, "resources/read", json!({"uri": "tmux://nope"} )).await;
    assert!(bad_uri["error"].is_object());

    // batch
    let batch = call_ok(
        &server,
        "call-read-tools-batch",
        json!({
            "operations": [
                {"tool": "list-sessions", "arguments": {}},
                {"tool": "list-panes", "arguments": {}}
            ]
        }),
    )
    .await;
    let batch_data = structured(&batch);
    assert_eq!(batch_data["succeeded"], 2);
    assert_eq!(batch_data["failed"], 0);
    assert_eq!(batch_data["results"].as_array().unwrap().len(), 2);

    let rejected = call_ok(
        &server,
        "call-read-tools-batch",
        json!({
            "operations": [
                {"tool": "wait-for-text", "arguments": {"paneId": "%0"}},
                {"tool": "list-sessions", "arguments": {}}
            ],
            "onError": "continue"
        }),
    )
    .await;
    let rejected_data = structured(&rejected);
    assert_eq!(rejected_data["failed"], 1);
    assert_eq!(rejected_data["succeeded"], 1);
    assert!(rejected_data["results"][0]["error"]
        .as_str()
        .unwrap()
        .contains("cannot be batched"));

    let nested = call_ok(
        &server,
        "call-read-tools-batch",
        json!({"operations": [{"tool": "call-read-tools-batch", "arguments": {"operations": []}}]}),
    )
    .await;
    assert_eq!(structured(&nested)["failed"], 1);
    let execute_row = call_ok(
        &server,
        "call-read-tools-batch",
        json!({"operations": [{"tool": "send-keys", "arguments": {"paneId": "%0", "keys": "x"}}]}),
    )
    .await;
    assert_eq!(structured(&execute_row)["failed"], 1);
    let empty = call_tool_error(&server, "call-read-tools-batch", json!({"operations": []})).await;
    assert!(text(&empty).contains("must not be empty"));

    // kill-server (teardown enabled)
    let _ = call_ok(&server, "kill-server", json!({})).await;
    let after = call_tool_error(&server, "list-sessions", json!({})).await;
    assert_eq!(after["isError"], true);
}

#[tokio::test]
async fn p1_wait_ceiling_clamps_requested_timeout() {
    let env = AgentEnv::new();
    env.start_session("base");
    let server = spawn_ready(&env, &[("TMUX_MCP_WAIT_MAX_SECONDS", "1")]).await;
    initialize(&server).await;
    let started = Instant::now();
    let waited = call_ok(
        &server,
        "wait-for-text",
        json!({"paneId": "%0", "patterns": ["NEVER"], "timeoutSeconds": 5}),
    )
    .await;
    let data = structured(&waited);
    assert_eq!(data["effective_timeout"], 1.0);
    assert_eq!(data["outcome"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(3));
}
