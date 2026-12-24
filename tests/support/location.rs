//! Process, audit and transport fixtures shared by the location suites.
use serde_json::{json, Value};
use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tempfile::TempDir;
use tokio::process::Command;
use tokio::time::{sleep, timeout};
pub const DEADLINE: Duration = Duration::from_secs(15);
pub const PROTOCOL_VERSION: &str = "2025-03-26";
pub fn valid_id(prefix: char, id: &str) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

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
        "tmux must be installed for location tests"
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

pub struct IsolatedEnv {
    _tmp: TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub tmux_tmpdir: PathBuf,
    pub socket: PathBuf,
    pub real_tmux: String,
}

impl IsolatedEnv {
    pub fn new() -> Self {
        Self::default()
    }
}
impl Default for IsolatedEnv {
    fn default() -> Self {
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
}
impl IsolatedEnv {
    pub fn tmux_cmd(&self, args: &[&str]) -> Command {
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

    pub async fn tmux(&self, args: &[&str]) -> Result<String, String> {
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

    pub async fn start_server(&self, session: &str) -> Result<(), String> {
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

    pub fn shims(&self, name: &str, hang: bool) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        for tool in ["tmux", "ssh"] {
            fs::write(dir.join(format!("{tool}.log")), "").unwrap();
            let path = dir.join(tool);
            fs::write(
                &path,
                r#"#!/usr/bin/env python3
import json, os, sys, time
with open(__file__ + ".log", "a") as log:
    log.write(json.dumps(sys.argv[1:]) + "\n")
if os.path.basename(__file__) == "ssh":
    sys.exit(127)
if os.environ.get("LOCATION_HANG") == "1":
    time.sleep(20)
    sys.exit(1)
os.execv(os.environ["LOCATION_TMUX"], sys.argv)
"#,
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        if hang {
            fs::write(dir.join("hang"), "").unwrap();
        }
        dir
    }
}
impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        if !self.socket.exists() {
            return;
        }
        // Explicit socket even on unwind. Never rely on a default socket for cleanup.
        let mut child = std::process::Command::new(&self.real_tmux)
            .arg("-S")
            .arg(&self.socket)
            .arg("kill-server")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .spawn()
            .expect("cleanup tmux");
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                if !std::thread::panicking() {
                    assert!(status.success(), "kill-server: {status}");
                }
                break;
            }
            if start.elapsed() >= DEADLINE {
                let _ = child.kill();
                let _ = child.wait();
                if !std::thread::panicking() {
                    panic!("cleanup timeout");
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
pub fn audit(dir: &Path) -> Vec<Vec<String>> {
    assert!(
        fs::read(dir.join("ssh.log")).expect("SSH audit").is_empty(),
        "unexpected SSH call"
    );
    fs::read_to_string(dir.join("tmux.log"))
        .expect("tmux audit")
        .lines()
        .map(|line| {
            let mut record: Vec<String> = serde_json::from_str(line).expect("argv record");
            if record.first().map(String::as_str) == Some("-u") {
                record.remove(0);
            }
            record
        })
        .collect()
}
pub const SESSIONS: &str =
    "#{session_id}␞#{?session_attached,1,0}␞#{session_windows}␞#{session_name}";
pub const WINDOWS: &str = "#{window_id}␞#{?window_active,1,0}␞#{window_name}";
pub const PANES: &str = "#{pane_id}␞#{?pane_active,1,0}␞#{pane_title}";
fn format_matches(fmt: &str, vars: &[&str]) -> bool {
    let mut rest = fmt;
    let mut expected_sep: Option<&str> = None;
    for (idx, var) in vars.iter().enumerate() {
        let Some(after) = rest.strip_prefix(var) else {
            return false;
        };
        if idx + 1 == vars.len() {
            return after.is_empty();
        }
        let Some(next_pos) = after.find('#') else {
            return false;
        };
        let sep = &after[..next_pos];
        if sep.is_empty() || sep.contains('\n') || sep.contains('\r') {
            return false;
        }
        if let Some(prev) = expected_sep {
            if prev != sep {
                return false;
            }
        } else {
            expected_sep = Some(sep);
        }
        rest = &after[next_pos..];
    }
    false
}

pub fn allowed(argv: &[String]) -> bool {
    let argv = if argv.first().map(String::as_str) == Some("-u") {
        &argv[1..]
    } else {
        argv
    };
    match argv {
        [cmd, flag, fmt] => {
            cmd == "list-sessions"
                && flag == "-F"
                && format_matches(
                    fmt,
                    &[
                        "#{session_id}",
                        "#{?session_attached,1,0}",
                        "#{session_windows}",
                        "#{session_name}",
                    ],
                )
        }
        [cmd, target, id, flag, fmt] if target == "-t" && flag == "-F" => match cmd.as_str() {
            "list-windows" => {
                valid_id('$', id)
                    && format_matches(
                        fmt,
                        &["#{window_id}", "#{?window_active,1,0}", "#{window_name}"],
                    )
            }
            "list-panes" => {
                valid_id('@', id)
                    && format_matches(fmt, &["#{pane_id}", "#{?pane_active,1,0}", "#{pane_title}"])
            }
            _ => false,
        },
        _ => false,
    }
}
pub fn shim_path(dir: &Path) -> std::ffi::OsString {
    std::env::join_paths(
        std::iter::once(dir.to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap()
}
pub async fn run_with_deadline(mut cmd: Command) -> Result<std::process::Output, String> {
    cmd.kill_on_drop(true);
    match timeout(DEADLINE, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("spawn failed: {e}")),
        Err(_) => Err("probe deadline exceeded (15s)".to_string()),
    }
}

pub struct IsolatedMcp {
    child: std::process::Child,
    pub base_url: String,
    pub dir: PathBuf,
}
impl Drop for IsolatedMcp {
    fn drop(&mut self) {
        // Each daemon owns a new process group, including its hanging shim.
        let killed = std::process::Command::new("python3")
            .args([
                "-c",
                "import os,sys,signal; os.killpg(int(sys.argv[1]),signal.SIGKILL)",
            ])
            .arg(self.child.id().to_string())
            .status()
            .is_ok_and(|s| s.success());
        if !killed {
            let _ = self.child.kill();
        }
        let status = self.child.wait();
        if !std::thread::panicking() {
            assert!(
                killed && status.unwrap().signal() == Some(9),
                "failed to reap MCP group"
            );
            let calls = audit(&self.dir);
            assert!(
                !calls.is_empty() && calls.iter().all(|a| allowed(a)),
                "invalid audit: {calls:?}"
            );
        }
    }
}
pub async fn spawn_mcp(env: &IsolatedEnv, dir: &Path) -> IsolatedMcp {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_tmux-mcp-server"))
        .process_group(0)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("BASH_ENV")
        .env("HOME", &env.home)
        .env("TMUX_TMPDIR", &env.tmux_tmpdir)
        .env("SHELL", "/bin/sh")
        .env("LOCATION_TMUX", &env.real_tmux)
        .env(
            "LOCATION_HANG",
            if dir.join("hang").exists() { "1" } else { "0" },
        )
        .env("PATH", shim_path(dir))
        .env("TMUX_MCP_BIND_ADDR", addr.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("MCP daemon");
    let mut mcp = IsolatedMcp {
        child,
        base_url: format!("http://{addr}"),
        dir: dir.to_owned(),
    };
    timeout(DEADLINE, async {
        let client = client();
        loop {
            assert!(
                mcp.child.try_wait().unwrap().is_none(),
                "MCP exited during startup"
            );
            if client
                .get(format!("{}/mcp/tools", mcp.base_url))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("MCP readiness deadline");
    mcp
}
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(DEADLINE)
        .build()
        .unwrap()
}
pub async fn rpc(base_url: &str, id: u64, method: &str, params: Value) -> Value {
    client()
        .post(format!("{base_url}/mcp"))
        .header("MCP-Protocol-Version", PROTOCOL_VERSION)
        .json(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
        .send()
        .await
        .expect("rpc request")
        .error_for_status()
        .expect("HTTP status")
        .json()
        .await
        .expect("rpc body within deadline")
}
#[derive(Debug, Clone, Copy)]
pub enum Entry {
    Rpc,
    Legacy,
}
impl Entry {
    pub async fn call(self, mcp: &IsolatedMcp, name: &str, args: Value) -> Value {
        assert!(matches!(
            name,
            "list-sessions" | "list-windows" | "list-panes"
        ));
        match self {
            Self::Rpc => {
                rpc(
                    &mcp.base_url,
                    10,
                    "tools/call",
                    json!({"name":name,"arguments":args}),
                )
                .await
            }
            Self::Legacy => {
                let response = client()
                    .post(format!("{}/mcp/tools/{name}", mcp.base_url))
                    .json(&args)
                    .send()
                    .await
                    .expect("legacy request");
                let status = response.status();
                let body: Value = response.json().await.expect("legacy body within deadline");
                if status.is_success() {
                    json!({"result":body})
                } else {
                    assert_eq!(body["code"], status.as_u16());
                    json!({"error":{"code":status.as_u16(),"message":body["error"]}})
                }
            }
        }
    }
    pub async fn rows(self, mcp: &IsolatedMcp, name: &str, args: Value) -> Vec<Value> {
        let body = self.call(mcp, name, args).await;
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} failed: {body}"));
        serde_json::from_str(text).expect("tool rows")
    }
}
