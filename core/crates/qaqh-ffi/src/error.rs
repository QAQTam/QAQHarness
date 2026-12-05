#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("invalid argument: {message}")]
    InvalidArgument { message: String },
    #[error("boot failed: {message}")]
    BootFailed { message: String },
    #[error("rpc error ({code}): {message}")]
    Rpc { code: String, message: String },
    #[error("io error: {message}")]
    Io { message: String },
    #[error("runtime error: {message}")]
    Runtime { message: String },
}

impl From<qaqh_protocol::RpcError> for CoreError {
    fn from(error: qaqh_protocol::RpcError) -> Self {
        Self::Rpc {
            code: format!("{:?}", error.code),
            message: error.message,
        }
    }
}
