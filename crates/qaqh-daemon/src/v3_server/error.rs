
use qaqh_ringing_v3::{ErrorCode, HandshakeRejectReason, RpcError};
pub(crate) use qaqh_v3_transport::FrameIoError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ServerError {

    #[error("传输层失败：{0}")]
    Mux(#[from] qaqh_v3_transport::MuxError),

    #[error("帧 I/O 失败：{0}")]
    Frame(#[from] FrameIoError),

    #[allow(dead_code)]
    #[error("握手被拒：{0:?}")]
    Handshake(HandshakeRejectReason),
}

pub(crate) fn rpc(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),

        retryable: matches!(code, ErrorCode::Unavailable | ErrorCode::RateLimited),
    }
}

pub(crate) fn denied(message: impl Into<String>) -> RpcError {
    rpc(ErrorCode::PermissionDenied, message)
}

pub(crate) fn not_wired(message: impl Into<String>) -> RpcError {
    RpcError {
        code: ErrorCode::Unavailable,
        message: message.into(),
        retryable: false,
    }
}

pub(crate) fn not_found(message: impl Into<String>) -> RpcError {
    rpc(ErrorCode::NotFound, message)
}
