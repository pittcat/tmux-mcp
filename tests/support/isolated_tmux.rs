#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;

pub struct IsolatedTmux {
    pub temp: TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub tmux_bin: String,
    sockets: std::cell::RefCell<Vec<PathBuf>>,
}

impl IsolatedTmux {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().expect("create isolated tempdir");
        let root = temp.path().join("tmux-tmp");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Self {
            temp,
            root,
            home,
            tmux_bin: real_tmux_bin(),
            sockets: std::cell::RefCell::new(Vec::new()),
        }
    }

    pub fn tmux_version(&self) -> String {
        let out = self.command().arg("-V").output().expect("tmux -V");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.tmux_bin);
        cmd.env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("LC_ALL")
            .env_remove("LC_CTYPE")
            .env("LANG", "C.UTF-8")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.root)
            .stdin(Stdio::null());
        cmd
    }

    pub fn cli_at(&self, socket: &Path, args: &[&str]) -> Output {
        self.command()
            .arg("-S")
            .arg(socket)
            .args(args)
            .output()
            .expect("run isolated tmux")
    }

    pub fn cli_at_locale(
        &self,
        socket: &Path,
        locale: Option<&str>,
        utf8_flag: bool,
        args: &[&str],
    ) -> Output {
        let mut cmd = self.command();
        cmd.env_remove("LC_ALL")
            .env_remove("LC_CTYPE")
            .env_remove("LANG");
        if let Some(value) = locale {
            cmd.env("LC_ALL", value).env("LANG", value);
        }
        cmd.arg("-S").arg(socket);
        if utf8_flag {
            cmd.arg("-u");
        }
        cmd.args(args).output().expect("run locale tmux")
    }

    pub fn cli_at_ok(&self, socket: &Path, args: &[&str]) -> String {
        let out = self.cli_at(socket, args);
        assert!(
            out.status.success(),
            "tmux {:?} failed with {:?}: {}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        strip_one_eol(String::from_utf8(out.stdout).expect("utf8 stdout"))
    }

    pub fn start_server(&self, name: &str) -> PathBuf {
        let out = self
            .command()
            .args(["-f", "/dev/null", "-L", name])
            .args(["new-session", "-d", "-s", "seed", "-x", "120", "-y", "40"])
            .output()
            .expect("start isolated tmux server");
        assert!(
            out.status.success(),
            "failed to start server {name}: status={:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        let socket_text = self.cli_named_ok(name, &["display-message", "-p", "#{socket_path}"]);
        let socket = PathBuf::from(socket_text);
        self.sockets.borrow_mut().push(socket.clone());
        socket
    }

    pub fn cli_named(&self, name: &str, args: &[&str]) -> Output {
        self.command()
            .arg("-L")
            .arg(name)
            .args(args)
            .output()
            .expect("run named isolated tmux")
    }

    pub fn cli_named_ok(&self, name: &str, args: &[&str]) -> String {
        let out = self.cli_named(name, args);
        assert!(
            out.status.success(),
            "tmux -L {name} {:?} failed with {:?}: {}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        strip_one_eol(String::from_utf8(out.stdout).expect("utf8 stdout"))
    }

    pub fn add_session(&self, socket: &Path, name: &str) -> String {
        self.cli_at_ok(
            socket,
            &[
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{session_id}",
                "-s",
                name,
                "-x",
                "120",
                "-y",
                "40",
            ],
        )
    }

    pub fn write_fake_tmux(&self, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = self.temp.path().join(name);
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    pub async fn spawn_mcp(&self, extra_env: &[(&str, &str)]) -> McpHandle {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-mcp-server"));
        cmd.env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("TMUX_MCP_SOCKET")
            .env_remove("TMUX_MCP_SOCKET_PATH")
            .env_remove("TMUX_MCP_TOOLS")
            .env_remove("TMUX_MCP_EXCLUDE_TOOLS")
            .env_remove("TMUX_MCP_TOOLSETS")
            .env_remove("TMUX_MCP_SHELL")
            .env("HOME", &self.home)
            .env("TMUX_TMPDIR", &self.root)
            .env("TMUX_MCP_TMUX_BIN", &self.tmux_bin)
            .env("TMUX_MCP_BIND_ADDR", addr.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        let child = cmd.spawn().expect("spawn tmux-mcp-server");
        let base_url = format!("http://{addr}");
        let client = reqwest::Client::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let ready = client
                .post(format!("{base_url}/mcp"))
                .header("MCP-Protocol-Version", "2025-03-26")
                .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
                .send()
                .await
                .is_ok();
            if ready {
                break;
            }
            if Instant::now() > deadline {
                panic!("MCP server did not become ready");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut handle = McpHandle {
            base_url,
            child,
            client,
            next_id: 10,
        };
        handle
            .rpc(
                "initialize",
                json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"isolated-test","version":"1"}}),
            )
            .await;
        handle.rpc_raw("notifications/initialized", json!({})).await;
        handle
    }
}

fn collect_sockets(dir: &std::path::Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_sockets(&path, depth - 1, out);
            } else if std::fs::symlink_metadata(&path)
                .map(|m| {
                    use std::os::unix::fs::FileTypeExt;
                    m.file_type().is_socket()
                })
                .unwrap_or(false)
            {
                out.push(path);
            }
        }
    }
}

impl Drop for IsolatedTmux {
    fn drop(&mut self) {
        let mut extra = Vec::new();
        collect_sockets(&self.root, 4, &mut extra);
        for socket in extra {
            if !self.sockets.borrow().contains(&socket) {
                let _ = self
                    .command()
                    .arg("-S")
                    .arg(&socket)
                    .arg("kill-server")
                    .output();
            }
        }
        for socket in self.sockets.borrow().iter().rev() {
            let out = self
                .command()
                .arg("-S")
                .arg(socket)
                .arg("kill-server")
                .output();
            if let Ok(out) = out {
                if !out.status.success() {
                    eprintln!(
                        "isolated cleanup kill-server {} status={:?} stderr={}",
                        socket.display(),
                        out.status.code(),
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
            }
        }
    }
}

pub struct McpHandle {
    pub base_url: String,
    pub child: Child,
    pub client: reqwest::Client,
    next_id: u64,
}

impl McpHandle {
    pub async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let body = self.rpc_raw(method, params).await;
        assert!(body.get("error").is_none(), "RPC {method} error: {body}");
        body["result"].clone()
    }

    pub async fn rpc_raw(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let resp = self
            .client
            .post(format!("{}/mcp", self.base_url))
            .header("MCP-Protocol-Version", "2025-03-26")
            .json(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .send()
            .await
            .expect("send MCP rpc");
        assert_eq!(resp.status().as_u16(), 200);
        resp.json::<Value>().await.expect("json rpc body")
    }

    pub async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.rpc("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }

    pub async fn tool_ok(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.tool(name, arguments).await;
        assert!(
            result.get("isError").and_then(Value::as_bool) != Some(true),
            "tool {name} failed: {result}"
        );
        result["structuredContent"].clone()
    }

    pub async fn tool_err(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.tool(name, arguments).await;
        assert_eq!(
            result.get("isError").and_then(Value::as_bool),
            Some(true),
            "expected tool {name} error, got {result}"
        );
        result
    }
}

impl Drop for McpHandle {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn real_tmux_bin() -> String {
    for candidate in [
        "/opt/homebrew/bin/tmux",
        "/usr/local/bin/tmux",
        "/usr/bin/tmux",
    ] {
        if Path::new(candidate).exists() {
            return candidate.to_string();
        }
    }
    let out = Command::new("sh")
        .args(["-c", "command -v tmux"])
        .output()
        .expect("locate tmux");
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(!path.is_empty(), "tmux must be installed");
    path
}

pub fn strip_one_eol(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}
