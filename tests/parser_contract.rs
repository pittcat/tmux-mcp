//! Tests for strict parser boundary conditions

use tmux_mcp_server::error::TmuxMcpError;
use tmux_mcp_server::tmux::pane_state::{parse_pane_info, parse_pane_state};
use tmux_mcp_server::tmux::parser;

const SEP: &str = "~tmxTESTSEP~";

#[test]
fn test_parse_sessions_empty_output() {
    assert!(parser::parse_sessions("", SEP).unwrap().is_empty());
    assert!(parser::parse_sessions("\n", SEP).unwrap().is_empty());
}

#[test]
fn test_parse_sessions_whitespace_only_is_error() {
    let err = parser::parse_sessions("   \n\t\n  ", SEP).unwrap_err();
    assert!(matches!(err, TmuxMcpError::TmuxFormatError { .. }));
}

#[test]
fn test_parse_sessions_malformed_line_fails_whole_batch() {
    let err = parser::parse_sessions("$0␞1␞3", SEP).unwrap_err();
    assert!(matches!(err, TmuxMcpError::TmuxFormatError { .. }));

    let mixed = format!(
        "$0{SEP}1{SEP}3{SEP}{name1}\n$1_corrupted\n$2{SEP}0{SEP}1{SEP}{name2}\n",
        name1 = "a",
        name2 = "b"
    );
    let err = parser::parse_sessions(&mixed, SEP).unwrap_err();
    assert!(matches!(
        err,
        TmuxMcpError::TmuxFormatError {
            line: Some(2),
            expected_fields: 4,
            actual_fields: 1,
            ..
        }
    ));
}

#[test]
fn test_parse_sessions_valid() {
    let output = format!("$0{SEP}1{SEP}3{SEP}session1\n$1{SEP}0{SEP}1{SEP}session2");
    let sessions = parser::parse_sessions(&output, SEP).unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].id, "$0");
    assert_eq!(sessions[0].name, "session1");
    assert!(sessions[0].attached);
    assert_eq!(sessions[0].windows, 3);
}

#[test]
fn test_parse_sessions_roundtrip_legacy_and_pipe_delimiters_and_whitespace() {
    let name = " lead ␞ | tail  ";
    let output = format!("$0{SEP}0{SEP}0{SEP}{name}\n");
    let sessions = parser::parse_sessions(&output, SEP).unwrap();
    assert_eq!(sessions[0].name, name);
    assert_eq!(sessions[0].windows, 0);
    assert!(!sessions[0].attached);
}

#[test]
fn test_parse_sessions_rejects_bad_bool_count_and_id_and_extra_columns() {
    for bad in [
        format!("$x{SEP}0{SEP}1{SEP}n"),
        format!("$0{SEP}true{SEP}1{SEP}n"),
        format!("$0{SEP}2{SEP}1{SEP}n"),
        format!("$0{SEP}0{SEP}-1{SEP}n"),
        format!("$0{SEP}0{SEP}abc{SEP}n"),
        format!("$0{SEP}0{SEP}1{SEP}n{SEP}extra"),
        format!("$0{SEP}0{SEP}1"),
    ] {
        assert!(parser::parse_sessions(&bad, SEP).is_err(), "accepted {bad}");
    }
}

#[test]
fn test_parse_windows_strict() {
    assert!(parser::parse_windows("", "$0", SEP).unwrap().is_empty());
    let err = parser::parse_windows(&format!("@0{SEP}1"), "$0", SEP).unwrap_err();
    assert!(matches!(err, TmuxMcpError::TmuxFormatError { .. }));

    let text = format!("@0{SEP}1{SEP}win | ␞ title{SEP}$0\n");
    let all = parser::parse_windows_all(&text, SEP).unwrap();
    assert_eq!(all[0].name, "win | ␞ title");
    assert_eq!(all[0].session_id, "$0");
    assert!(parser::parse_windows_all(&format!("@0{SEP}1{SEP}w{SEP}$x"), SEP).is_err());
}

#[test]
fn test_parse_panes_strict_and_full_id() {
    assert!(parser::parse_panes("", "@0", SEP).unwrap().is_empty());
    assert!(parser::parse_panes(&format!("%x{SEP}1{SEP}t"), "@0", SEP).is_err());

    let line = format!("%4{SEP}1{SEP}title with | and ␞ and  spaces {SEP}@2");
    let pane = parser::parse_pane(&line, SEP).unwrap();
    assert_eq!(pane.id, "%4");
    assert_eq!(pane.title, "title with | and ␞ and  spaces ");
    assert!(pane.active);
    assert_eq!(pane.window_id, "@2");
}

#[test]
fn test_parse_pane_rejects_zero_or_multiple_rows() {
    assert!(parser::parse_pane("", SEP).is_err());
    assert!(parser::parse_pane(
        &format!("%1{SEP}1{SEP}t{SEP}@0\n%2{SEP}0{SEP}u{SEP}@0"),
        SEP
    )
    .is_err());
    assert!(parser::parse_pane("%begin 1 2 1\n%end 1 2 1", SEP).is_err());
}

#[test]
fn test_parse_pane_info_and_state_reject_missing_or_corrupt_fields() {
    let mut fields = vec!["0"; 28];
    fields[0] = "%1";
    fields[1] = "$0";
    fields[2] = "@0";
    fields[3] = "0";
    fields[5] = " padded | title ";
    fields[6] = "80";
    fields[7] = "24";
    fields[16] = "";
    fields[17] = "0";
    fields[21] = "1234";
    let info = parse_pane_info(&fields.join(SEP), SEP).unwrap();
    assert_eq!(info.title, " padded | title ");
    assert_eq!(info.scroll_position, 0);
    assert_eq!(info.history_size, 0);
    assert_eq!(info.pane_pid, "1234");

    assert!(parse_pane_info(&fields[..27].join(SEP), SEP).is_err());
    fields[4] = "yes";
    assert!(parse_pane_info(&fields.join(SEP), SEP).is_err());

    assert!(parse_pane_state(&format!("0{SEP}0{SEP}24{SEP}1234{SEP}0{SEP}0"), SEP).is_ok());
    assert!(parse_pane_state(&format!("0{SEP}0{SEP}0{SEP}1234{SEP}0"), SEP).is_err());
    assert!(parse_pane_state(&format!("x{SEP}0{SEP}24{SEP}1234{SEP}0{SEP}0"), SEP).is_err());
}
