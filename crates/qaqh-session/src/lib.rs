//! qaqh-session — SQLite 业务权威:`Db`(单写执行器 + 纯血 schema v20)与
//! `owner`(会话 owner 目录 + 身份生成 + 资源清理)。v4.10 P5-1:
//! `SessionOwner` 直接广播 `qaqh_ringing_v3::SessionEvent`,对
//! 旧 RingingV2 契约 crate 恒为 0 依赖。

#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod db;
/// exec 输出权威日志路径规则单源(写者/读者/ADR-0035 泄洪通告共用)。
pub mod exec_log;
/// v4.5.1 任务4:exec 进度 SQLite 落库节流(前端 20ms 合帧与日志频率不变)。
pub(crate) mod exec_progress;
pub mod grouping;
pub mod owner;
#[cfg(test)]
mod owner_tests;
pub mod replay_ring;

/// Free-function epoch helper.
pub fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before Unix epoch")
        .as_secs()
}
