use crate::ringing_state::{AdmitError, AdmitOutcome};
use crate::v3_server::facade::ReceiptAdmission;
use qaqh_protocol::{ControlReply, ErrorCode, RpcError};

use super::RealBackend;

fn storage_key(device: &str, command_id: &str) -> String {
    format!("v3:{device}:{command_id}")
}

/// 写命令原子准入：一次 SQLite 事务内查旧终态回执 → 命中则重放，否则受理新命令。
pub(crate) async fn admit(
    backend: &RealBackend,
    device: &str,
    command_id: &str,
    fingerprint: &str,
) -> Result<ReceiptAdmission, RpcError> {
    let receipts = std::sync::Arc::clone(&backend.receipts);
    let key = storage_key(device, command_id);
    let fingerprint = fingerprint.to_string();
    let owner = device.to_string();
    tokio::task::spawn_blocking(move || {
        let mut store = receipts.lock().unwrap_or_else(|error| error.into_inner());
        match store.admit(&key, &fingerprint, &owner) {
            Ok(AdmitOutcome::Admitted) => Ok(ReceiptAdmission::Fresh),
            Ok(AdmitOutcome::Replay(existing)) => {
                let reply: ControlReply =
                    postcard::from_bytes(&existing.reply).map_err(|error| RpcError {
                        code: ErrorCode::Internal,
                        message: format!("持久回执损坏：{error}"),
                        retryable: false,
                    })?;
                Ok(ReceiptAdmission::Replay(reply))
            }
            Err(AdmitError::Unknown) => Err(unavailable(
                "同一 command_id 的上一请求结果未知，拒绝重复执行",
            )),
            Err(AdmitError::Mismatch) => Err(conflict("command_id 已存在且请求指纹不符")),
            Err(AdmitError::Storage(error)) => {
                Err(super::internal(format!("receipt store task: {error}")))
            }
        }
    })
    .await
    .map_err(|error| super::internal(format!("receipt store task: {error}")))?
}

pub(crate) async fn persist(
    backend: &RealBackend,
    device: &str,
    command_id: &str,
    reply: &ControlReply,
) -> Result<(), RpcError> {
    let encoded = postcard::to_allocvec(reply).map_err(|error| RpcError {
        code: ErrorCode::Internal,
        message: format!("序列化 V3 回执失败：{error}"),
        retryable: false,
    })?;
    let receipts = std::sync::Arc::clone(&backend.receipts);
    let key = storage_key(device, command_id);
    tokio::task::spawn_blocking(move || {
        let mut store = receipts.lock().unwrap_or_else(|error| error.into_inner());
        store
            .mark_terminal_reply(&key, &encoded)
            .map_err(|error| super::internal(format!("V3 回执落库失败：{error}")))
    })
    .await
    .map_err(|error| super::internal(format!("receipt store task: {error}")))?
}

fn conflict(message: &str) -> RpcError {
    RpcError {
        code: ErrorCode::Conflict,
        message: message.to_string(),
        retryable: false,
    }
}

fn unavailable(message: &str) -> RpcError {
    RpcError {
        code: ErrorCode::Unavailable,
        message: message.to_string(),
        retryable: false,
    }
}
