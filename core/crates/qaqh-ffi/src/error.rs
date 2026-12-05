#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: String },
    #[error("boot failed: {detail}")]
    BootFailed { detail: String },
    #[error("rpc error ({code}): {detail}")]
    Rpc { code: String, detail: String },
    #[error("io error: {detail}")]
    Io { detail: String },
    #[error("runtime error: {detail}")]
    Runtime { detail: String },
}

impl From<qaqh_protocol::RpcError> for CoreError {
    fn from(error: qaqh_protocol::RpcError) -> Self {
        Self::Rpc {
            code: format!("{:?}", error.code),
            detail: error.message,
        }
    }
}
