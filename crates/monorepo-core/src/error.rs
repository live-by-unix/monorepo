use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid path `{0}`: {1}")]
    InvalidPath(String, String),

    #[error("malformed diff record: {0}")]
    DiffFormat(String),

    #[error("content hash mismatch for `{0}`: expected {1}, got {2}")]
    HashMismatch(String, String, String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("merge conflict in files: {}", .0.join(", "))]
    MergeConflicts(Vec<String>),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("invalid state: {0}")]
    InvalidState(String),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, CoreError>;
