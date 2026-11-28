//! # qaqh-ringing — Ringing 线协议层（Wire）
//!
//! Ringing wire command and transport-independent DTO definitions:
//!
//! - `command`：业务命令目录与命令信封词汇表（`CommandTarget`/回执词表/
//!   provider DTO 等,v4.8 起自退役的 `v2` 模块收编到此处）
//! - `envelope`：`RingingCommandAck` 与业务命令状态
//! - `worker`：daemon → agent command envelope
//! - `protocol`：线协议标识（`schema: "qaqh.Ringing"`）与安全整数常量
//!
//! ## 架构硬规则
//!
//! - Public command payloads come from `qaqh-ringing-contract`.
//! - Wire 不决定业务可靠性。
//! - 本 crate 不含任何传输实现（HTTP/SSE/WebSocket/pipe 在 transport 层）。
//! - v4.8 P3-6:RingingV2 HTTP/SSE 线缆面(open/配对/设备/lease/approval/
//!   content)已物理删除;仅存词表的物理清零归 v4.9/v4.10。

#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod command;
pub mod envelope;
pub mod protocol;
pub mod worker;

pub use command::{
    CommandRejection, CommandTarget, ProviderUpsertDto, RingingV2AskOutcome,
    RingingV2CommandResult, RingingV2CommandStatus, RingingV2ExistingResult, RingingV2SyncResult,
    SecretWrite, SessionCreateResult, SessionSettingsPatch, SettingValue, ToolsSettingPatch,
    COMMAND_CONTRACT_REVISION, SESSION_CONTRACT_REVISION,
};
pub use command::{ConversationSendMessage, RingingCommand};
pub use qaqh_ringing_contract::PermissionGrantScope;
pub use envelope::{
    RingingCommandAck, RingingCommandAckStatus, RingingCommandState, RingingCommandStatus,
};
pub use protocol::{CLIENT_SESSION_HEADER, MAX_SAFE_INTEGER, RINGING_SCHEMA, is_safe_integer};
pub use worker::{RingingWorkerCommandEnvelope, WorkerActor};
