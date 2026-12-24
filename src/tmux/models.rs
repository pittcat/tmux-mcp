use serde::{Deserialize, Serialize};

use crate::tmux::client::TmuxTarget;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxSession {
    pub id: String,
    pub name: String,
    pub attached: bool,
    pub windows: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxWindow {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxPane {
    pub id: String,
    pub window_id: String,
    pub active: bool,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandExecution {
    pub id: String,
    pub pane_id: String,
    pub command: String,
    pub status: CommandStatus,
    pub start_time: chrono::DateTime<chrono::Utc>,
    pub result: Option<String>,
    pub exit_code: Option<i32>,
    pub raw_mode: bool,
    #[serde(default)]
    pub target: TmuxTarget,
    #[serde(default)]
    pub server_pid: Option<u32>,
    #[serde(default)]
    pub server_start_time: Option<u64>,
    #[serde(default)]
    pub server_socket: Option<String>,
    #[serde(default)]
    pub output_complete: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CommandStatus {
    Pending,
    Completed,
    Error,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShellType {
    #[default]
    Bash,
    Zsh,
    Fish,
}

impl ShellType {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "zsh" => Some(ShellType::Zsh),
            "fish" => Some(ShellType::Fish),
            "bash" | "sh" => Some(ShellType::Bash),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaneInfo {
    pub id: String,
    pub session_id: String,
    pub window_id: String,
    pub index: String,
    pub title: String,
    pub active: bool,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub in_mode: bool,
    pub mode: String,
    pub scroll_position: u32,
    pub history_size: u64,
    pub current_command: String,
    pub current_path: String,
    pub tty: String,
    pub pane_pid: String,
    pub pane_dead: bool,
    pub alternate_on: bool,
    pub at_left: bool,
    pub at_right: bool,
    pub at_top: bool,
    pub at_bottom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaneSnapshot {
    #[serde(flatten)]
    pub info: PaneInfo,
    pub pane_id: String,
    pub content: String,
    pub content_truncated: bool,
    pub content_truncated_lines: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunCommandResult {
    pub pane_id: String,
    pub exit_status: Option<i32>,
    pub timed_out: bool,
    pub elapsed_seconds: f64,
    pub output: String,
    pub output_truncated: bool,
    pub output_truncated_lines: usize,
    pub effective_timeout: f64,
    pub output_complete: bool,
    pub receipt_source: String,
    pub compatibility: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CaptureSinceResult {
    pub pane_id: String,
    pub cursor: String,
    pub lines: Vec<String>,
    pub elapsed_seconds: f64,
    pub lines_missed: bool,
    pub truncated: bool,
    pub truncated_lines: usize,
    pub truncated_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WaitForTextResult {
    pub pane_id: String,
    pub found: bool,
    pub outcome: String,
    pub matched_index: Option<usize>,
    pub matched_lines: Vec<String>,
    pub saw_new_output: bool,
    pub matched_at_entry: bool,
    pub alternate_screen: bool,
    pub tail: Vec<String>,
    pub elapsed_seconds: f64,
    pub effective_timeout: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WaitForChannelResult {
    pub channel: String,
    pub signalled: bool,
    pub timed_out: bool,
    pub effective_timeout: f64,
    pub elapsed_seconds: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ServerInfo {
    pub socket_path: String,
    pub server_pid: u32,
    pub start_time: u64,
    pub version: String,
    pub session_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaneContentMatch {
    pub pane_id: String,
    pub matched_lines: Vec<String>,
    pub matched_lines_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SearchPanesResult {
    pub matches: Vec<PaneContentMatch>,
    pub total_panes_matched: usize,
    pub truncated: bool,
    pub truncated_panes: usize,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCallOperationResult {
    pub index: usize,
    pub tool: String,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub content: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCallBatchResult {
    pub results: Vec<ToolCallOperationResult>,
    pub succeeded: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<usize>,
    pub response_truncated: bool,
    pub response_truncated_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PaneState {
    pub history_size: i64,
    pub cursor_y: i64,
    pub pane_height: i64,
    pub pane_pid: String,
    pub pane_dead: bool,
    pub alternate_on: bool,
}
