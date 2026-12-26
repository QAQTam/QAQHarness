use qaqh_config_schema::provider::ModelSelection;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionMeta {

    #[serde(rename = "session_id")]
    pub session_id: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model_selection: Option<ModelSelection>,

    #[serde(default)]
    pub turn_count: usize,

    #[serde(default)]
    pub settings_revision: u64,

    #[serde(default)]
    pub compact_skip: usize,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_covered_through_msg_id: Option<u64>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_mode: String,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_tools: Vec<String>,

    #[serde(default)]
    pub archived: bool,

    #[serde(default)]
    pub ephemeral: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_annotation: Option<String>,

    #[serde(default)]
    pub usage_totals: qaqh_config_schema::provider::ProviderUsage,

    #[serde(default)]
    pub usage_requests: u32,

    #[serde(default)]
    pub cache_reported_requests: u32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_from_session_id: Option<String>,

    #[serde(default)]
    pub backend_kind: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,

    #[serde(skip)]
    pub resume_session: Option<String>,

    pub title: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,

    #[serde(skip)]
    pub from_resume: bool,
}
impl SessionMeta {
    pub fn effective_cache_reported_requests(&self) -> u32 {
        if self.cache_reported_requests == 0
            && self.usage_requests > 0
            && self
                .usage_totals
                .prompt_cache_hit_tokens
                .saturating_add(self.usage_totals.prompt_cache_miss_tokens)
                > 0
        {
            self.usage_requests
        } else {
            self.cache_reported_requests
        }
    }

    pub fn record_usage(&mut self, usage: &qaqh_config_schema::provider::ProviderUsage) {
        self.cache_reported_requests = self.effective_cache_reported_requests();
        if self.cache_reported_requests > 0 {
            self.usage_totals.cache_usage_reported = Some(true);
        }
        self.usage_totals.prompt_tokens = self
            .usage_totals
            .prompt_tokens
            .saturating_add(usage.prompt_tokens);
        self.usage_totals.completion_tokens = self
            .usage_totals
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        self.usage_totals.total_tokens = self
            .usage_totals
            .total_tokens
            .saturating_add(usage.total_tokens);
        self.usage_totals.prompt_cache_hit_tokens = self
            .usage_totals
            .prompt_cache_hit_tokens
            .saturating_add(usage.prompt_cache_hit_tokens);
        self.usage_totals.prompt_cache_miss_tokens = self
            .usage_totals
            .prompt_cache_miss_tokens
            .saturating_add(usage.prompt_cache_miss_tokens);
        self.usage_totals.reasoning_tokens = self
            .usage_totals
            .reasoning_tokens
            .saturating_add(usage.reasoning_tokens);
        if usage.cache_usage_reported == Some(true) {
            self.usage_totals.cache_usage_reported = Some(true);
        }
        self.usage_requests = self.usage_requests.saturating_add(1);
        if usage.cache_usage_reported == Some(true) {
            self.cache_reported_requests = self.cache_reported_requests.saturating_add(1);
        }
    }

    pub fn display_title(&self) -> String {
        if let Some(title) = self.title.as_deref().filter(|s| !s.is_empty()) {
            return title.to_owned();
        }
        if let Some(cwd) = self.cwd.as_deref().filter(|s| !s.is_empty()) {

            let trimmed = cwd.trim_end_matches(['/', '\\']);
            return match trimmed.rsplit_once(['/', '\\']) {
                Some((_, tail)) => tail.to_owned(),
                None => trimmed.to_owned(),
            };
        }
        self.session_id.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionRunStatus {

    #[default]
    NotRunning,

    Idle,
    Running,
    WaitingUser,
    Cancelling,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionListEntry {

    #[serde(flatten)]
    pub meta: SessionMeta,

    #[serde(default)]
    pub status: SessionRunStatus,

    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fully_populated_meta() -> SessionMeta {
        SessionMeta {
            session_id: "0123abcd".into(),
            created_at: 1,
            updated_at: 2,
            model: "m1".into(),
            model_selection: Some(ModelSelection::default()),
            requested_model_selection: Some(ModelSelection::default()),
            turn_count: 4,
            settings_revision: 8,
            compact_skip: 5,
            compact_covered_through_msg_id: Some(9),
            tool_mode: "custom".into(),
            custom_tools: vec!["bash".into()],
            archived: true,
            ephemeral: true,
            frozen_annotation: Some("<today>2026-09-15</today>".into()),
            usage_totals: qaqh_config_schema::provider::ProviderUsage::default(),
            usage_requests: 6,
            cache_reported_requests: 7,
            handoff_from_session_id: Some("ses_parent".into()),
            backend_kind: "acp".into(),
            acp_agent_id: Some("agy".into()),
            acp_session_id: Some("acp-42".into()),
            created_at_ms: Some(1_000),
            title: Some("Bun 引导 daemon".into()),
            cwd: Some("F:\\code\\qaqh".into()),
            resume_session: Some("skip-me".into()),
            from_resume: true,
        }
    }

    #[test]
    fn session_list_entry_wire_keys_are_locked() {
        let entry = SessionListEntry {
            meta: fully_populated_meta(),
            status: SessionRunStatus::Running,
            workspace_id: Some("w1".into()),
        };
        let wire = serde_json::to_value(&entry).expect("serialize");
        let mut keys: Vec<&str> = wire
            .as_object()
            .expect("条目必须是对象（flatten 不得改成嵌套）")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();

        let mut expected = vec![
            "acp_agent_id",
            "acp_session_id",
            "archived",
            "backend_kind",
            "cache_reported_requests",
            "compact_covered_through_msg_id",
            "compact_skip",
            "created_at",
            "created_at_ms",
            "custom_tools",
            "cwd",
            "ephemeral",
            "frozen_annotation",
            "handoff_from_session_id",
            "model",
            "model_selection",
            "requested_model_selection",
            "session_id",
            "settings_revision",

            "status",
            "title",
            "tool_mode",
            "turn_count",
            "updated_at",
            "usage_requests",
            "usage_totals",
            "workspace_id",
        ];
        expected.sort_unstable();
        assert_eq!(keys, expected, "session.list 条目的 wire 键集合变了");

        for runtime_only in ["resume_session", "from_resume"] {
            assert!(
                !wire.as_object().unwrap().contains_key(runtime_only),
                "{runtime_only} 是运行期字段，不得出现在 session.list 里"
            );
        }
    }

    #[test]
    fn session_list_entry_recovers_fields_the_hand_parse_dropped() {
        let entry = SessionListEntry {
            meta: fully_populated_meta(),
            status: SessionRunStatus::Running,
            workspace_id: Some("w1".into()),
        };
        let wire = serde_json::to_value(&entry).expect("serialize");
        let back: SessionListEntry = serde_json::from_value(wire.clone()).expect("deserialize");

        assert_eq!(back.meta.created_at, 1);
        assert_eq!(back.meta.turn_count, 4);
        assert_eq!(back.meta.settings_revision, 8);
        assert_eq!(back.meta.tool_mode, "custom");

        assert_eq!(back.meta.compact_skip, 5);
        assert_eq!(back.meta.custom_tools, vec!["bash".to_string()]);
        assert_eq!(back.meta.usage_requests, 6);
        assert_eq!(back.meta.cache_reported_requests, 7);

        assert_eq!(back.status, SessionRunStatus::Running);
        assert_eq!(back.workspace_id.as_deref(), Some("w1"));

        assert_eq!(serde_json::to_value(&back).unwrap(), wire);

        let entry = SessionListEntry {
            meta: fully_populated_meta(),
            status: SessionRunStatus::NotRunning,
            workspace_id: None,
        };
        let wire = serde_json::to_value(&entry).unwrap();
        assert!(
            wire.as_object().unwrap().contains_key("workspace_id")
                && wire["workspace_id"].is_null(),
            "未分组必须是 `null`（历史形状如此），不是缺键"
        );
    }

    #[test]
    fn session_run_status_wire_vocabulary_is_locked() {
        assert_eq!(
            serde_json::to_value(SessionRunStatus::WaitingUser).unwrap(),
            serde_json::json!("waiting_user")
        );
        assert_eq!(
            serde_json::to_value(SessionRunStatus::NotRunning).unwrap(),
            serde_json::json!("not_running")
        );
        assert_eq!(
            serde_json::from_value::<SessionRunStatus>(serde_json::json!("running")).unwrap(),
            SessionRunStatus::Running
        );

        assert!(
            serde_json::from_value::<SessionRunStatus>(serde_json::json!("waiting_plan")).is_err()
        );
    }

    #[test]
    fn display_title_prefers_title_then_cwd_tail_then_session() {
        let mut meta = SessionMeta {
            session_id: "0123abcd".into(),
            title: Some("Bun 引导 daemon".into()),
            cwd: Some("/home/me/proj".into()),
            ..Default::default()
        };
        assert_eq!(meta.display_title(), "Bun 引导 daemon");

        meta.title = Some(String::new());
        assert_eq!(meta.display_title(), "proj");
        meta.cwd = Some("F:\\code\\qaqh\\".into());
        assert_eq!(meta.display_title(), "qaqh");
        meta.cwd = Some("qaqh".into());
        assert_eq!(meta.display_title(), "qaqh");

        meta.cwd = None;
        assert_eq!(meta.display_title(), "0123abcd");
    }

    #[test]
    fn session_meta_serializes_session_id() {
        let meta: SessionMeta = serde_json::from_str(
            r#"{"session_id":"s-1","created_at":1,"updated_at":1,"model":"m","message_count":0}"#,
        )
        .expect("session meta must deserialize");
        assert_eq!(meta.session_id, "s-1");

        let wire = serde_json::to_value(&meta).expect("serialize");
        assert_eq!(wire["session_id"], "s-1");
        assert!(wire.get("seed").is_none(), "seed must not be emitted");
    }

    #[test]
    fn legacy_session_metadata_defaults_cache_counters() {
        let meta: SessionMeta = serde_json::from_str(
            r#"{
            "session_id":"s","created_at":0,"updated_at":0,"model":"m",
            "message_count":0,"turn_count":0,"last_summary":"","compact_skip":0,"mode":0
        }"#,
        )
        .unwrap();
        assert_eq!(meta.cache_reported_requests, 0);
    }

    #[test]
    fn legacy_session_metadata_defaults_tool_mode_to_standard() {

        let meta: SessionMeta = serde_json::from_str(
            r#"{
            "session_id":"s","created_at":0,"updated_at":0,"model":"m",
            "message_count":0,"turn_count":0,"last_summary":"","compact_skip":0,"mode":1
        }"#,
        )
        .unwrap();
        assert_eq!(meta.tool_mode, "");
        assert!(meta.custom_tools.is_empty());
    }

    #[test]
    fn tool_mode_round_trips_through_json() {
        let meta = SessionMeta {
            tool_mode: "custom".to_string(),
            custom_tools: vec!["bash".to_string(), "edit".to_string()],
            ..Default::default()
        };
        let json = serde_json::to_string(&meta).unwrap();
        let back: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tool_mode, "custom");
        assert_eq!(back.custom_tools, vec!["bash", "edit"]);

        let meta2 = SessionMeta {
            tool_mode: "minimal".to_string(),
            ..Default::default()
        };
        let json2 = serde_json::to_string(&meta2).unwrap();
        assert!(!json2.contains("custom_tools"));
    }

    #[test]
    fn usage_tracks_cache_reporting_separately_from_hit_rate() {
        let mut meta = SessionMeta::default();
        meta.record_usage(&qaqh_config_schema::provider::ProviderUsage {
            prompt_tokens: 100,
            prompt_cache_miss_tokens: 100,
            cache_usage_reported: Some(true),
            ..Default::default()
        });
        meta.record_usage(&qaqh_config_schema::provider::ProviderUsage {
            prompt_tokens: 50,
            ..Default::default()
        });

        assert_eq!(meta.usage_requests, 2);
        assert_eq!(meta.cache_reported_requests, 1);
        assert_eq!(meta.usage_totals.cache_usage_reported, Some(true));
        assert_eq!(meta.usage_totals.prompt_cache_hit_tokens, 0);
        assert_eq!(meta.usage_totals.prompt_cache_miss_tokens, 100);
    }

    #[test]
    fn frozen_annotation_round_trips_and_legacy_meta_defaults_to_none() {

        let legacy: SessionMeta = serde_json::from_str(
            r#"{
            "session_id":"s","created_at":0,"updated_at":0,"model":"m","message_count":0
        }"#,
        )
        .unwrap();
        assert_eq!(legacy.frozen_annotation, None);

        let meta = SessionMeta {
            frozen_annotation: Some(
                "<workspace_path>F:\\proj</workspace_path>\n<today>2026-09-10</today>".into(),
            ),
            ..Default::default()
        };
        let json = serde_json::to_string(&meta).unwrap();
        assert!(json.contains("frozen_annotation"));
        let back: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(back.frozen_annotation, meta.frozen_annotation);

        let none_json = serde_json::to_string(&SessionMeta::default()).unwrap();
        assert!(!none_json.contains("frozen_annotation"));
    }

    #[test]
    fn legacy_cache_totals_infer_full_request_coverage() {
        let meta = SessionMeta {
            usage_requests: 3,
            usage_totals: qaqh_config_schema::provider::ProviderUsage {
                prompt_cache_hit_tokens: 60,
                prompt_cache_miss_tokens: 40,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(meta.effective_cache_reported_requests(), 3);
    }
}
