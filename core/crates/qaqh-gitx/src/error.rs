
#[derive(Debug, thiserror::Error)]
pub enum GitxError {

    #[error("git command failed (`{command}`): {stderr}")]
    Git { command: String, stderr: String },

    #[error("git executable not found on PATH")]
    GitUnavailable,

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("registry json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("not a git repository: {0}")]
    NotARepository(String),

    #[error("invalid branch name `{0}`")]
    InvalidBranch(String),

    #[error("worktree `{0}` is dirty; pass force to remove it anyway")]
    DirtyWorktree(String),

    #[error("worktree `{0}` is not managed by this registry")]
    NotManaged(String),

    #[error("worktree `{0}` is already bound to session `{1}`")]
    OwnerConflict(String, String),

    #[error("session `{1}` does not own worktree `{0}`")]
    NotOwner(String, String),

    #[error("nothing staged to commit")]
    EmptyIndex,

    #[error("git command timed out (`{command}` after {timeout_secs}s)")]
    Timeout { command: String, timeout_secs: u64 },

    #[error("git command cancelled (`{0}`)")]
    Cancelled(String),

    #[error("git grant store error: {0}")]
    GrantStore(String),

    #[error("git repository lock conflict: {0}")]
    LockConflict(String),
}

pub type Result<T> = std::result::Result<T, GitxError>;
