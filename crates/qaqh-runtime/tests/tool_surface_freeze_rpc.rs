//! v4.9 首回合工具面冻结控制面闸门反证（ADR-0049 §决策五）。
//!
//! 隔离进程与临时 QAQH_DATA_DIR：
//! 1. `turn_count == 0` 时 `set_tool_mode` 与 `patch_session_settings(tools)` 允许落库；
//! 2. 首个 turn 开始后（`turn_count > 0`），两处工具配置 RPC 一律 Fail-Closed 拒绝且
//!    SQLite `tool_mode` / `custom_tools` 保持冻结前原文不变；
//! 3. 仅改 `model_selection`（`tools == None`）不触发工具面冻结拒绝。

use qaqh_ringing_v3::{SessionSettingsPatch, ToolsSettingPatch};
use qaqh_runtime::{QaqhError, QaqhService};
use qaqh_session::db::sessions as store;
use qaqh_session::db::turns;

static SERVICE: std::sync::OnceLock<QaqhService> = std::sync::OnceLock::new();

fn service() -> &'static QaqhService {
    SERVICE.get_or_init(|| {
        static TMP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let tmp = TMP.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("isolated data root tempdir");
            // SAFETY: OnceLock 初始化窗口内的单次进程级设置，此后只读。
            unsafe {
                std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
                std::env::set_var("HOME", tmp.path());
                std::env::set_var("USERPROFILE", tmp.path());
            }
            tmp
        });
        let _ = tmp;
        QaqhService::init(qaqh_types::platform::data_dir())
    })
}

fn read_session(service: &QaqhService, session_id: &str) -> (store::SessionRow, i64) {
    let owned = session_id.to_string();
    service
        .owners()
        .db()
        .read_blocking(move |conn| store::session_row_with_turn_count(conn, &owned))
        .expect("read session")
        .expect("session row exists")
}

#[tokio::test]
async fn set_tool_mode_and_tools_patch_succeed_before_turn_and_freeze_after_first_turn() {
    let service = service();
    let session_id = "SES-FREEZE-RPC";
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            store::create_session(
                conn,
                &store::NewSession {
                    session_id: session_id.into(),
                    parent_session_id: None,
                    title: "freeze-rpc".into(),
                    title_source: Some("user".into()),
                    cwd: None,
                    model: None,
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                },
            )
            .map_err(qaqh_session::db::DbError::from)
        })
        .expect("create session row");

    // 1. turn_count == 0: set_tool_mode 与 patch_session_settings(tools) 均可修改。
    service
        .set_tool_mode(session_id, qaqh_types::tool_mode::MINIMAL)
        .await
        .expect("pre-turn set_tool_mode must succeed");
    let (row, turns) = read_session(service, session_id);
    assert_eq!(turns, 0);
    assert_eq!(row.tool_mode.as_deref(), Some(qaqh_types::tool_mode::MINIMAL));

    let rev2 = service
        .patch_session_settings(
            session_id,
            SessionSettingsPatch {
                model_selection: None,
                tools: Some(ToolsSettingPatch::Custom {
                    tools: vec!["read".to_string()],
                }),
                team_mode: None,
            },
            row.settings_revision,
        )
        .await
        .expect("pre-turn patch tools must succeed");
    let (row, _) = read_session(service, session_id);
    assert_eq!(row.tool_mode.as_deref(), Some(qaqh_types::tool_mode::CUSTOM));
    assert_eq!(row.custom_tools, vec!["read".to_string()]);
    assert_eq!(row.settings_revision, rev2);

    // 2. 首个 turn 开启后（turn_count > 0）：Fail-Closed 拒绝且绝不污染 SQLite。
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            turns::start_turn(conn, "TURN-1", session_id, Some("IN-1"))
                .map_err(qaqh_session::db::DbError::from)
        })
        .expect("start_turn succeeds");
    let (_, turns_after) = read_session(service, session_id);
    assert_eq!(turns_after, 1);

    let mode_err = service
        .set_tool_mode(session_id, qaqh_types::tool_mode::STANDARD)
        .await
        .expect_err("post-turn set_tool_mode must fail closed");
    assert!(mode_err.contains("frozen after the first turn"), "{mode_err}");

    let patch_err = service
        .patch_session_settings(
            session_id,
            SessionSettingsPatch {
                model_selection: None,
                tools: Some(ToolsSettingPatch::Standard),
                team_mode: None,
            },
            rev2,
        )
        .await
        .expect_err("post-turn patch tools must fail closed");
    assert!(
        matches!(patch_err, QaqhError::Conflict { ref message } if message.contains("frozen after the first turn")),
        "unexpected error: {patch_err:?}"
    );

    let (row_after_refusal, _) = read_session(service, session_id);
    assert_eq!(
        row_after_refusal.tool_mode.as_deref(),
        Some(qaqh_types::tool_mode::CUSTOM)
    );
    assert_eq!(row_after_refusal.custom_tools, vec!["read".to_string()]);
    assert_eq!(row_after_refusal.settings_revision, rev2);

    // 3. 仅改 model_selection（不含 tools）仍放行。
    let rev3 = service
        .patch_session_settings(
            session_id,
            SessionSettingsPatch {
                model_selection: Some(qaqh_core_vocab::SettingOverride::Inherit),
                tools: None,
                team_mode: None,
            },
            rev2,
        )
        .await
        .expect("model_selection patch without tools must remain allowed");
    assert_eq!(rev3, rev2 + 1);
}
