//! 会话活动观测面 DTO（v4.12 P6-2 自 `ringing/views.rs` 收敛）。
//!
//! 只留**活着**的观测形状：`session.activity` / daemon `/activity` 的条目。
//! 同文件的 `ExecSessionView` / `ContentValue` 族只被已物理删除的 V2
//! `service/handlers/session.rs` 使用，随 `ringing/views.rs` 一起退场。
//!
//! 状态词表直接用 [`qaqh_core_vocab::ActivityState`]（同四变体、同
//! `snake_case` 线缆形状、同 `Default = Idle`）。旧 `SessionActivityState`
//! 是同一词表的第二份定义，v4.12 P6-2 起物理消灭——两版并存只会让
//! 「加一个活动状态」变成改两处。

use qaqh_core_vocab::ActivityState;
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

/// Typed `session.activity` and `/activity` result entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionActivity {
    #[serde(rename = "session_id")]
    pub session_id: String,
    pub state: ActivityState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub seq: u64,
    pub updated_at: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 线缆形状冻结钉（自 `ringing/views.rs` 迁入，断言逐字不变）：
    /// 字段命名与 snake_case 变体不得漂移。
    #[test]
    fn activity_wire_shape_is_frozen() {
        let activity = SessionActivity {
            session_id: "s1".into(),
            state: ActivityState::WaitingUser,
            turn_id: None,
            seq: 7,
            updated_at: 42,
        };
        let value = serde_json::to_value(&activity).expect("serialize activity");
        assert_eq!(value["session_id"], "s1");
        assert_eq!(value["state"], "waiting_user");
        assert_eq!(value["seq"], 7);
        assert!(value.get("turn_id").is_none());
    }
}
