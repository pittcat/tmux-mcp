use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::error::{Result, TmuxMcpError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TmuxSocket {
    Name(String),
    Path(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmuxTarget {
    pub socket: Option<TmuxSocket>,
}

#[derive(Clone, Debug)]
pub struct TmuxClient {
    pub bin: String,
}

#[derive(Debug)]
pub enum TmuxRunError {
    Timeout,
    Tmux(TmuxMcpError),
}

impl From<TmuxMcpError> for TmuxRunError {
    fn from(value: TmuxMcpError) -> Self {
        TmuxRunError::Tmux(value)
    }
}

pub fn build_argv(target: &TmuxTarget, args: &[&str]) -> Vec<String> {
    let mut argv = Vec::with_capacity(args.len() + 2);
    match &target.socket {
        Some(TmuxSocket::Name(name)) => {
            argv.push("-L".to_string());
            argv.push(name.clone());
        }
        Some(TmuxSocket::Path(path)) => {
            argv.push("-S".to_string());
            argv.push(path.clone());
        }
        None => {}
    }
    argv.push("-u".to_string());
    argv.extend(args.iter().map(|arg| (*arg).to_string()));
    argv
}

pub fn shell_join_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn shell_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

pub fn escape_tmux_format(value: &str) -> String {
    value.replace('#', "##")
}

pub fn strip_one_eol(mut value: String) -> String {
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    value
}

fn decode_stdout(bytes: &[u8], operation: &str) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| TmuxMcpError::TmuxFormatError {
        operation: operation.to_string(),
        line: None,
        expected_fields: 0,
        actual_fields: 0,
        reason: "stdout is not valid UTF-8".to_string(),
        suggestion: "Ensure tmux runs with -u and the client locale supports UTF-8.".to_string(),
    })
}

fn map_failure(stdout: &str, stderr: &str) -> TmuxMcpError {
    let stdout = stdout.trim_end_matches(['\r', '\n']);
    let stderr = stderr.trim_end_matches(['\r', '\n']);
    let err_msg = if stderr.is_empty() {
        stdout.to_string()
    } else {
        stderr.to_string()
    };

    if err_msg.contains("no server running") || err_msg.contains("no such server") {
        TmuxMcpError::TmuxNotAvailable
    } else if err_msg.contains("can't find session") || err_msg.contains("no such session") {
        TmuxMcpError::SessionNotFound(err_msg)
    } else if err_msg.contains("can't find window") || err_msg.contains("no such window") {
        TmuxMcpError::WindowNotFound(err_msg)
    } else if err_msg.contains("can't find pane") || err_msg.contains("no such pane") {
        TmuxMcpError::PaneNotFound(err_msg)
    } else {
        TmuxMcpError::TmuxError(err_msg)
    }
}

impl TmuxClient {
    pub fn new(bin: impl Into<String>) -> Self {
        Self { bin: bin.into() }
    }

    pub fn command(&self, target: &TmuxTarget, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.args(build_argv(target, args));
        if target.socket.is_some() {
            cmd.env_remove("TMUX").env_remove("TMUX_PANE");
        }
        cmd.kill_on_drop(true);
        cmd
    }

    pub async fn run_bounded(
        &self,
        target: &TmuxTarget,
        args: &[&str],
        budget: Duration,
    ) -> std::result::Result<String, TmuxRunError> {
        let mut cmd = self.command(target, args);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let output = match timeout(budget, cmd.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => {
                if err.kind() == std::io::ErrorKind::NotFound {
                    return Err(TmuxRunError::Tmux(TmuxMcpError::TmuxNotAvailable));
                }
                return Err(TmuxRunError::Tmux(TmuxMcpError::InternalError(
                    err.to_string(),
                )));
            }
            Err(_) => return Err(TmuxRunError::Timeout),
        };

        let stdout = decode_stdout(&output.stdout, args.first().copied().unwrap_or("tmux"))
            .map_err(TmuxRunError::Tmux)?;
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        if !output.status.success() {
            return Err(TmuxRunError::Tmux(map_failure(&stdout, &stderr)));
        }

        Ok(stdout)
    }

    pub async fn run(&self, target: &TmuxTarget, args: &[&str]) -> Result<String> {
        self.run_bounded(target, args, Duration::from_secs(10))
            .await
            .map_err(|err| match err {
                TmuxRunError::Timeout => TmuxMcpError::TmuxTimeout(10),
                TmuxRunError::Tmux(err) => err,
            })
    }

    #[allow(dead_code)]
    pub async fn run_with_timeout(
        &self,
        target: &TmuxTarget,
        args: &[&str],
        timeout_secs: u64,
    ) -> Result<String> {
        self.run_bounded(target, args, Duration::from_secs(timeout_secs))
            .await
            .map_err(|err| match err {
                TmuxRunError::Timeout => TmuxMcpError::TmuxTimeout(timeout_secs),
                TmuxRunError::Tmux(err) => err,
            })
    }

    pub async fn run_with_stdin(
        &self,
        target: &TmuxTarget,
        args: &[&str],
        stdin: &[u8],
    ) -> Result<String> {
        let mut cmd = self.command(target, args);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                TmuxMcpError::TmuxNotAvailable
            } else {
                TmuxMcpError::InternalError(err.to_string())
            }
        })?;

        if let Some(mut child_stdin) = child.stdin.take() {
            child_stdin
                .write_all(stdin)
                .await
                .map_err(|err| TmuxMcpError::InternalError(err.to_string()))?;
            drop(child_stdin);
        }

        let output = match timeout(Duration::from_secs(10), child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => {
                return Err(TmuxMcpError::InternalError(err.to_string()));
            }
            Err(_) => return Err(TmuxMcpError::TmuxTimeout(10)),
        };

        let stdout = decode_stdout(&output.stdout, args.first().copied().unwrap_or("tmux"))?;
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        if !output.status.success() {
            return Err(map_failure(&stdout, &stderr));
        }

        Ok(stdout)
    }
}
