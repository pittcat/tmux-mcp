use crate::error::{Result, TmuxMcpError};
use crate::tmux::models::{TmuxPane, TmuxSession, TmuxWindow};

pub const FIELD_SEP: char = '\u{241E}';

pub const SESSIONS_FORMAT: &str =
    "#{session_id}␞#{?session_attached,1,0}␞#{session_windows}␞#{session_name}";
pub const WINDOWS_FORMAT: &str = "#{window_id}␞#{?window_active,1,0}␞#{window_name}";
pub const PANES_FORMAT: &str = "#{pane_id}␞#{?pane_active,1,0}␞#{pane_title}";
pub const GLOBAL_WINDOWS_FORMAT: &str =
    "#{window_id}␞#{?window_active,1,0}␞#{window_name}␞#{session_id}";
pub const GLOBAL_PANES_FORMAT: &str = "#{pane_id}␞#{?pane_active,1,0}␞#{pane_title}␞#{window_id}";
pub const SPLIT_PANE_FORMAT: &str = "#{pane_id}␞#{?pane_active,1,0}␞#{pane_title}␞#{window_id}";

pub fn parse_sessions(output: &str) -> Vec<TmuxSession> {
    if output.trim().is_empty() {
        return vec![];
    }

    output
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.splitn(4, FIELD_SEP);
            let id = parts.next()?;
            let attached = parts.next()?;
            let windows = parts.next()?;
            let name = parts.next()?;
            Some(TmuxSession {
                id: id.to_string(),
                name: name.to_string(),
                attached: attached == "1",
                windows: windows.parse().unwrap_or(0),
            })
        })
        .collect()
}

pub fn parse_windows(output: &str, session_id: &str) -> Vec<TmuxWindow> {
    if output.trim().is_empty() {
        return vec![];
    }

    let session_id_owned = session_id.to_string();
    output
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.splitn(3, FIELD_SEP);
            let id = parts.next()?;
            let active = parts.next()?;
            let name = parts.next()?;
            Some(TmuxWindow {
                id: id.to_string(),
                name: name.to_string(),
                active: active == "1",
                session_id: session_id_owned.clone(),
            })
        })
        .collect()
}

pub fn parse_windows_all(output: &str) -> Vec<TmuxWindow> {
    if output.trim().is_empty() {
        return vec![];
    }

    output
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.splitn(4, FIELD_SEP);
            let id = parts.next()?;
            let active = parts.next()?;
            let name = parts.next()?;
            let session_id = parts.next()?;
            Some(TmuxWindow {
                id: id.to_string(),
                name: name.to_string(),
                active: active == "1",
                session_id: session_id.to_string(),
            })
        })
        .collect()
}

pub fn parse_panes(output: &str, window_id: &str) -> Vec<TmuxPane> {
    if output.trim().is_empty() {
        return vec![];
    }

    let window_id_owned = window_id.to_string();
    output
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.splitn(3, FIELD_SEP);
            let id = parts.next()?;
            let active = parts.next()?;
            let title = parts.next()?;
            Some(TmuxPane {
                id: id.to_string(),
                title: title.to_string(),
                active: active == "1",
                window_id: window_id_owned.clone(),
            })
        })
        .collect()
}

pub fn parse_panes_all(output: &str) -> Vec<TmuxPane> {
    if output.trim().is_empty() {
        return vec![];
    }

    output
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.splitn(4, FIELD_SEP);
            let id = parts.next()?;
            let active = parts.next()?;
            let title = parts.next()?;
            let window_id = parts.next()?;
            Some(TmuxPane {
                id: id.to_string(),
                title: title.to_string(),
                active: active == "1",
                window_id: window_id.to_string(),
            })
        })
        .collect()
}

pub fn parse_pane(output: &str) -> Result<TmuxPane> {
    output
        .lines()
        .filter(|line| !line.is_empty())
        .find_map(|line| {
            let mut parts = line.splitn(4, FIELD_SEP);
            let id = parts.next()?;
            let active = parts.next()?;
            let title = parts.next()?;
            let window_id = parts.next()?;
            Some(TmuxPane {
                id: id.to_string(),
                title: title.to_string(),
                active: active == "1",
                window_id: window_id.to_string(),
            })
        })
        .ok_or_else(|| TmuxMcpError::TmuxError("Failed to parse pane output".to_string()))
}

pub fn parse_command_output(
    content: &str,
    start_marker: &str,
    end_marker_prefix: &str,
) -> Result<(String, i32)> {
    let start_index = content
        .rfind(start_marker)
        .ok_or_else(|| TmuxMcpError::CommandExecutionError("Start marker not found".to_string()))?;

    let end_index = content
        .rfind(end_marker_prefix)
        .ok_or_else(|| TmuxMcpError::CommandExecutionError("End marker not found".to_string()))?;

    if end_index <= start_index {
        return Err(TmuxMcpError::CommandExecutionError(
            "Invalid marker order".to_string(),
        ));
    }

    let end_line_start = end_index;
    let end_line_end = content[end_line_start..]
        .find('\n')
        .map(|i| end_line_start + i)
        .unwrap_or(content.len());
    let end_marker_line = &content[end_line_start..end_line_end];
    let exit_str = end_marker_line
        .strip_prefix(end_marker_prefix)
        .unwrap_or("")
        .trim();
    let code: i32 = exit_str.parse().map_err(|_| {
        TmuxMcpError::CommandExecutionError("Invalid exit code in marker".to_string())
    })?;

    let output_start = content[start_index + start_marker.len()..end_line_start]
        .trim_start_matches(['\r', '\n'])
        .to_string();

    Ok((output_start, code))
}
