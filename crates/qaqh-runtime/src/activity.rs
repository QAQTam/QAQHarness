
use qaqh_core_vocab::ActivityState;
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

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
