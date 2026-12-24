use axum::http::StatusCode;
use axum::response::{IntoResponse, Json};
use serde_json::json;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum TmuxMcpError {
    #[error("tmux command failed: {0}")]
    TmuxError(String),

    #[error("tmux command timed out after {0} seconds")]
    TmuxTimeout(u64),

    #[error("tmux not found or not running")]
    TmuxNotAvailable,

    #[error("session not found: {0}")]
    SessionNotFound(String),

    #[error("window not found: {0}")]
    WindowNotFound(String),

    #[error("pane not found: {0}")]
    PaneNotFound(String),

    #[error("command not found: {0}")]
    CommandNotFound(String),

    #[error("invalid parameter: {0}")]
    InvalidParameter(String),

    #[error("command execution failed: {0}")]
    CommandExecutionError(String),

    #[error("internal error: {0}")]
    InternalError(String),

    #[error("serialization error: {0}")]
    SerializationError(String),

    #[error(
        "tmux format error in {operation} at line {line:?} (expected {expected_fields} fields, got {actual_fields}): {reason}"
    )]
    TmuxFormatError {
        operation: String,
        line: Option<usize>,
        expected_fields: usize,
        actual_fields: usize,
        reason: String,
        suggestion: String,
    },

    #[error("pane snapshot is unstable: {0}")]
    SnapshotUnstable(String),

    #[error("target conflict: {0}")]
    TargetConflict(String),

    #[error("write outcome is unknown (do not retry automatically): {0}")]
    WriteOutcomeUnknown(String),
}

impl IntoResponse for TmuxMcpError {
    fn into_response(self) -> axum::response::Response {
        let (status, error_message) = match &self {
            TmuxMcpError::TmuxNotAvailable => (StatusCode::SERVICE_UNAVAILABLE, self.to_string()),
            TmuxMcpError::SessionNotFound(_)
            | TmuxMcpError::WindowNotFound(_)
            | TmuxMcpError::PaneNotFound(_)
            | TmuxMcpError::CommandNotFound(_) => (StatusCode::NOT_FOUND, self.to_string()),
            TmuxMcpError::InvalidParameter(_) | TmuxMcpError::TmuxTimeout(_) => {
                (StatusCode::BAD_REQUEST, self.to_string())
            }
            TmuxMcpError::TmuxFormatError { .. } => (StatusCode::BAD_GATEWAY, self.to_string()),
            TmuxMcpError::TargetConflict(_) => (StatusCode::CONFLICT, self.to_string()),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error".to_string(),
            ),
        };

        let body = Json(json!({
            "error": error_message,
            "code": status.as_u16()
        }));

        (status, body).into_response()
    }
}

impl From<serde_json::Error> for TmuxMcpError {
    fn from(e: serde_json::Error) -> Self {
        TmuxMcpError::SerializationError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, TmuxMcpError>;
