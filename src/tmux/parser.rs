use crate::error::{Result, TmuxMcpError};
use crate::tmux::models::{TmuxPane, TmuxSession, TmuxWindow};

pub fn new_boundary() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("~tmx{}~", &hex[..16])
}

pub fn build_format(sep: &str, fields: &[&str]) -> String {
    fields.join(sep)
}

pub const SESSION_VARS: [&str; 4] = [
    "#{session_id}",
    "#{?session_attached,1,0}",
    "#{session_windows}",
    "#{session_name}",
];
pub const WINDOW_VARS: [&str; 3] = ["#{window_id}", "#{?window_active,1,0}", "#{window_name}"];
pub const PANE_VARS: [&str; 3] = ["#{pane_id}", "#{?pane_active,1,0}", "#{pane_title}"];
pub const GLOBAL_WINDOW_VARS: [&str; 4] = [
    "#{window_id}",
    "#{?window_active,1,0}",
    "#{window_name}",
    "#{session_id}",
];
pub const GLOBAL_PANE_VARS: [&str; 4] = [
    "#{pane_id}",
    "#{?pane_active,1,0}",
    "#{pane_title}",
    "#{window_id}",
];
pub const SERVER_VARS: [&str; 4] = ["#{socket_path}", "#{pid}", "#{start_time}", "#{version}"];

pub fn sessions_format(sep: &str) -> String {
    build_format(sep, &SESSION_VARS)
}

pub fn windows_format(sep: &str) -> String {
    build_format(sep, &WINDOW_VARS)
}

pub fn panes_format(sep: &str) -> String {
    build_format(sep, &PANE_VARS)
}

pub fn global_windows_format(sep: &str) -> String {
    build_format(sep, &GLOBAL_WINDOW_VARS)
}

pub fn global_panes_format(sep: &str) -> String {
    build_format(sep, &GLOBAL_PANE_VARS)
}

pub fn format_error(
    operation: &str,
    line: Option<usize>,
    expected_fields: usize,
    actual_fields: usize,
    reason: impl Into<String>,
) -> TmuxMcpError {
    TmuxMcpError::TmuxFormatError {
        operation: operation.to_string(),
        line,
        expected_fields,
        actual_fields,
        reason: reason.into(),
        suggestion: "Inspect tmux version/locale compatibility and verify socket target identity; do not treat malformed output as an empty result."
            .to_string(),
    }
}

fn is_prefixed_digits(value: &str, prefix: char) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_session_id(value: &str) -> bool {
    is_prefixed_digits(value, '$')
}

pub fn is_window_id(value: &str) -> bool {
    is_prefixed_digits(value, '@')
}

pub fn is_pane_id(value: &str) -> bool {
    is_prefixed_digits(value, '%')
}

pub fn is_pane_pid(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|pid| pid > 0)
}

fn rows_with_lines<'a>(
    output: &'a str,
    sep: &str,
    expected: usize,
    operation: &str,
) -> Result<Vec<(usize, Vec<&'a str>)>> {
    if sep.is_empty() || !sep.is_ascii() {
        return Err(format_error(
            operation,
            None,
            expected,
            0,
            "separator must be non-empty ASCII",
        ));
    }
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let body = output
        .strip_suffix("\r\n")
        .or_else(|| output.strip_suffix('\n'))
        .unwrap_or(output);
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (idx, raw_line) in body.split('\n').enumerate() {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.contains('\r') || line.contains('\0') {
            return Err(format_error(
                operation,
                Some(line_no),
                expected,
                0,
                "unexpected carriage return or NUL byte in structured output",
            ));
        }
        let parts: Vec<&str> = line.split(sep).collect();
        if parts.len() != expected {
            return Err(format_error(
                operation,
                Some(line_no),
                expected,
                parts.len(),
                "column count mismatch",
            ));
        }
        out.push((line_no, parts));
    }
    Ok(out)
}

fn field<'a>(parts: &'a [&'a str], idx: usize, line: usize, operation: &str) -> Result<&'a str> {
    parts
        .get(idx)
        .copied()
        .ok_or_else(|| format_error(operation, Some(line), parts.len(), idx, "missing column"))
}

fn bool01(value: &str, idx: usize, line: usize, operation: &str, cols: usize) -> Result<bool> {
    match value {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err(format_error(
            operation,
            Some(line),
            cols,
            cols,
            format!("field {idx} must be boolean 0 or 1"),
        )),
    }
}

fn parse_num<T: std::str::FromStr>(
    value: &str,
    idx: usize,
    line: usize,
    operation: &str,
    cols: usize,
) -> Result<T> {
    value.parse::<T>().map_err(|_| {
        format_error(
            operation,
            Some(line),
            cols,
            cols,
            format!("field {idx} is not a valid numeric value"),
        )
    })
}

fn req_session_id(
    value: &str,
    line: usize,
    operation: &str,
    cols: usize,
    idx: usize,
) -> Result<()> {
    if is_session_id(value) {
        Ok(())
    } else {
        Err(format_error(
            operation,
            Some(line),
            cols,
            cols,
            format!("field {idx} is not a valid $N session ID"),
        ))
    }
}

fn req_window_id(value: &str, line: usize, operation: &str, cols: usize, idx: usize) -> Result<()> {
    if is_window_id(value) {
        Ok(())
    } else {
        Err(format_error(
            operation,
            Some(line),
            cols,
            cols,
            format!("field {idx} is not a valid @N window ID"),
        ))
    }
}

fn req_pane_id(value: &str, line: usize, operation: &str, cols: usize, idx: usize) -> Result<()> {
    if is_pane_id(value) {
        Ok(())
    } else {
        Err(format_error(
            operation,
            Some(line),
            cols,
            cols,
            format!("field {idx} is not a valid %N pane ID"),
        ))
    }
}

pub fn parse_sessions(output: &str, sep: &str) -> Result<Vec<TmuxSession>> {
    let operation = "list-sessions";
    rows_with_lines(output, sep, 4, operation)?
        .into_iter()
        .map(|(line, parts)| {
            req_session_id(field(&parts, 0, line, operation)?, line, operation, 4, 0)?;
            let attached = bool01(field(&parts, 1, line, operation)?, 1, line, operation, 4)?;
            let windows: u32 =
                parse_num(field(&parts, 2, line, operation)?, 2, line, operation, 4)?;
            let name = field(&parts, 3, line, operation)?;
            Ok(TmuxSession {
                id: parts[0].to_string(),
                name: name.to_string(),
                attached,
                windows,
            })
        })
        .collect()
}

pub fn parse_windows(output: &str, session_id: &str, sep: &str) -> Result<Vec<TmuxWindow>> {
    let operation = "list-windows";
    rows_with_lines(output, sep, 3, operation)?
        .into_iter()
        .map(|(line, parts)| {
            req_window_id(field(&parts, 0, line, operation)?, line, operation, 3, 0)?;
            let active = bool01(field(&parts, 1, line, operation)?, 1, line, operation, 3)?;
            Ok(TmuxWindow {
                id: parts[0].to_string(),
                active,
                name: parts[2].to_string(),
                session_id: session_id.to_string(),
            })
        })
        .collect()
}

pub fn parse_windows_all(output: &str, sep: &str) -> Result<Vec<TmuxWindow>> {
    let operation = "list-windows";
    rows_with_lines(output, sep, 4, operation)?
        .into_iter()
        .map(|(line, parts)| {
            req_window_id(field(&parts, 0, line, operation)?, line, operation, 4, 0)?;
            let active = bool01(field(&parts, 1, line, operation)?, 1, line, operation, 4)?;
            req_session_id(field(&parts, 3, line, operation)?, line, operation, 4, 3)?;
            Ok(TmuxWindow {
                id: parts[0].to_string(),
                active,
                name: parts[2].to_string(),
                session_id: parts[3].to_string(),
            })
        })
        .collect()
}

pub fn parse_panes(output: &str, window_id: &str, sep: &str) -> Result<Vec<TmuxPane>> {
    let operation = "list-panes";
    rows_with_lines(output, sep, 3, operation)?
        .into_iter()
        .map(|(line, parts)| {
            req_pane_id(field(&parts, 0, line, operation)?, line, operation, 3, 0)?;
            let active = bool01(field(&parts, 1, line, operation)?, 1, line, operation, 3)?;
            Ok(TmuxPane {
                id: parts[0].to_string(),
                active,
                title: parts[2].to_string(),
                window_id: window_id.to_string(),
            })
        })
        .collect()
}

pub fn parse_panes_all(output: &str, sep: &str) -> Result<Vec<TmuxPane>> {
    let operation = "list-panes";
    rows_with_lines(output, sep, 4, operation)?
        .into_iter()
        .map(|(line, parts)| {
            req_pane_id(field(&parts, 0, line, operation)?, line, operation, 4, 0)?;
            let active = bool01(field(&parts, 1, line, operation)?, 1, line, operation, 4)?;
            req_window_id(field(&parts, 3, line, operation)?, line, operation, 4, 3)?;
            Ok(TmuxPane {
                id: parts[0].to_string(),
                active,
                title: parts[2].to_string(),
                window_id: parts[3].to_string(),
            })
        })
        .collect()
}

pub fn parse_pane(output: &str, sep: &str) -> Result<TmuxPane> {
    let body = output.trim_end_matches(['\r', '\n']);
    let data_lines: Vec<&str> = body
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| {
            !(l.starts_with("%begin ") || l.starts_with("%end ") || l.starts_with("%exit "))
        })
        .collect();
    if data_lines.len() != 1 {
        return Err(format_error(
            "split-window",
            None,
            1,
            data_lines.len(),
            "expected exactly one pane record line",
        ));
    }
    let line = data_lines[0];
    let parts: Vec<&str> = line.split(sep).collect();
    if parts.len() != 4 {
        return Err(format_error(
            "split-window",
            Some(1),
            4,
            parts.len(),
            "column count mismatch",
        ));
    }
    req_pane_id(parts[0], 1, "split-window", 4, 0)?;
    let active = bool01(parts[1], 1, 1, "split-window", 4)?;
    req_window_id(parts[3], 1, "split-window", 4, 3)?;
    Ok(TmuxPane {
        id: parts[0].to_string(),
        active,
        title: parts[2].to_string(),
        window_id: parts[3].to_string(),
    })
}

pub fn parse_server_identity(output: &str, sep: &str) -> Result<(String, u32, u64, String)> {
    let rows = rows_with_lines(output, sep, 4, "server-info")?;
    if rows.len() != 1 {
        return Err(format_error(
            "server-info",
            None,
            1,
            rows.len(),
            "expected exactly one server identity row",
        ));
    }
    let (line, parts) = &rows[0];
    let socket_path = parts[0];
    if socket_path.trim().is_empty() {
        return Err(format_error(
            "server-info",
            Some(*line),
            4,
            4,
            "socket_path is empty",
        ));
    }
    let pid: u32 = parse_num(parts[1], 1, *line, "server-info", 4)?;
    if pid == 0 {
        return Err(format_error(
            "server-info",
            Some(*line),
            4,
            4,
            "server pid must be positive",
        ));
    }
    let start_time: u64 = parse_num(parts[2], 2, *line, "server-info", 4)?;
    if start_time == 0 {
        return Err(format_error(
            "server-info",
            Some(*line),
            4,
            4,
            "server start_time must be positive",
        ));
    }
    if parts[3].trim().is_empty() {
        return Err(format_error(
            "server-info",
            Some(*line),
            4,
            4,
            "server version is empty",
        ));
    }
    Ok((
        socket_path.to_string(),
        pid,
        start_time,
        parts[3].to_string(),
    ))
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
