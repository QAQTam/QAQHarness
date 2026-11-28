//! QAQ-Harness RingingV3 daemon client(本地 IPC)。
//!
//! v4.8 P3-6:V2 HTTP/SSE 客户端面(reqwest/rustls/tungstenite 全家桶)随栈
//! 物理退役,本 crate 只剩:
//! - [`v3::V3Client`]:连接句柄(`connect_local` + Control RPC);
//! - [`v3::SessionEventsStream`]:会话事件真相源;
//! - [`discovery`]:数据根/可执行定位/daemon 拉起/共享 runtime。

#![cfg_attr(not(test), deny(unsafe_code))]
pub mod discovery;
pub mod remote_path;
pub mod v3;

pub use discovery::{data_dir, runtime_handle};
