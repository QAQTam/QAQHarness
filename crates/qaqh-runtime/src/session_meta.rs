//! Session metadata reads/writes over the SQLite business row.
//!
//! SessionMeta 字段从 `sessions` 业务行读取;设置写入在同一个 SQLite 串行写边界
//! 递增 settings_revision,并支持调用者提供的 CAS 前置条件。

use qaqh_types::SessionMeta;

/// 会话元数据补丁（v4.10 P5-4 自公共契约 crate 收敛为运行时内部形状）：
/// 只保留内核业务行真实消费的列;`None` = 不改，`Some` = 覆写。
/// 旧契约的 `search_visibility`/`parent_session_id`/`schema_caps`/`usage`
/// 在运行时零读者,物理删除。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionMetadataPatch {
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub archived: Option<bool>,
    /// 会话模型选择（新 BYOK 目录体系）：`Use` 设定，`Inherit` 清除并跟随
    /// 全局 `default_model_selection`；缺省 = 不动。
    pub model_selection: Option<qaqh_types::SettingValue<qaqh_types::ModelSelection>>,
    /// 客户端最近一次显式请求的选择（审计位）；清除语义同上。
    pub requested_model_selection: Option<qaqh_types::SettingValue<qaqh_types::ModelSelection>>,
    /// standard | minimal | custom.
    pub tool_mode: Option<String>,
    pub custom_tools: Option<Vec<String>>,
    /// Frozen `[Environment]` annotation for the first user message.
    pub frozen_annotation: Option<String>,
    /// Subagent sessions are thrown away on close.
    pub ephemeral: Option<bool>,
}

/// 标题来历（`sessions.title_source` 业务列词表,非线缆形状）。
/// `Auto` 由 agent-runtime `session_title` 直写字符串、`Migration` 仅历史
/// 迁移期出现,运行时只主动写 `User`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum TitleSource {
    User,
    Auto,
    Migration,
}

/// vocab → wire(types) 模型绑定投影(v4.10 P5-1:业务行改存 `qaqh_core_vocab`
/// 类型;`SessionMeta` 仍是 v4.9 线缆形状,字段逐一搬运,语义不变)。
pub(crate) fn model_selection_to_types(
    selection: qaqh_core_vocab::ModelSelection,
) -> qaqh_types::ModelSelection {
    qaqh_types::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_types::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
        },
    }
}

/// 契约 `SettingValue` → vocab `SettingOverride`(同一语义的两个词表世代)。
pub(crate) fn setting_value_to_override(
    value: qaqh_types::SettingValue<qaqh_types::ModelSelection>,
) -> qaqh_core_vocab::SettingOverride<qaqh_core_vocab::ModelSelection> {
    match value {
        qaqh_types::SettingValue::Use { value } => {
            qaqh_core_vocab::SettingOverride::Use(model_selection_to_vocab(value))
        }
        qaqh_types::SettingValue::Inherit => qaqh_core_vocab::SettingOverride::Inherit,
    }
}

/// wire(types) → vocab 模型绑定。
pub(crate) fn model_selection_to_vocab(
    selection: qaqh_types::ModelSelection,
) -> qaqh_core_vocab::ModelSelection {
    qaqh_core_vocab::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_core_vocab::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
        },
    }
}

/// Read a session's business row as a [`SessionMeta`].
pub(crate) fn read(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Option<SessionMeta> {
    let owned = session_id.to_string();
    let found = owners
        .db()
        .read_blocking(move |conn| {
            qaqh_session::db::sessions::session_row_with_turn_count(conn, &owned)
        })
        .ok()?      // DbError → None
        ?; // 行不存在 → None
    let (row, turn_count) = found;
    Some(SessionMeta {
        session_id: row.session_id,
        title: Some(row.title).filter(|title| !title.is_empty()),
        cwd: row.cwd,
        model: row.model.unwrap_or_default(),
        tool_mode: row.tool_mode.unwrap_or_default(),
        model_selection: row
            .model_selection
            .map(model_selection_to_types),
        settings_revision: row.settings_revision,
        custom_tools: row.custom_tools,
        frozen_annotation: row.frozen_annotation,
        archived: row.archived,
        ephemeral: row.ephemeral,
        handoff_from_session_id: row.handoff_from_session_id,
        turn_count: turn_count.max(0) as usize,
        created_at: (row.created_at_ms.max(0) as u64) / 1000,
        created_at_ms: Some(row.created_at_ms.max(0) as u64),
        updated_at: (row.updated_at_ms.max(0) as u64) / 1000,
        ..SessionMeta::default()
    })
}

/// Apply a metadata patch to the business row.
pub(crate) fn patch(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
) -> Result<(), String> {
    patch_columns(owners, session_id, patch, None)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn patch_with_settings_revision(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
    expected_revision: u64,
) -> Result<u64, MetadataPatchError> {
    patch_columns(owners, session_id, patch, Some(expected_revision))
}

pub(crate) use qaqh_session::owner::MetadataPatchError;

fn patch_columns(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
    expected_revision: Option<u64>,
) -> Result<u64, MetadataPatchError> {
    let increment_settings_revision = patch.model.is_some()
        || patch.tool_mode.is_some()
        || patch.model_selection.is_some()
        || patch.custom_tools.is_some()
        || patch.frozen_annotation.is_some();
    let columns = qaqh_session::db::sessions::SessionColumnPatch {
        title: None,
        title_source: None,
        cwd: patch.cwd.clone(),
        model: patch.model.clone(),
        tool_mode: patch.tool_mode.clone(),
        model_selection: patch
            .model_selection
            .clone()
            .map(crate::session_meta::setting_value_to_override),
        custom_tools: patch.custom_tools.clone(),
        frozen_annotation: patch.frozen_annotation.clone(),
        archived: patch.archived,
        ephemeral: patch.ephemeral,
        expected_settings_revision: expected_revision,
        increment_settings_revision,
    };
    // P1-2/L-03:`update_metadata` 改 `async`——泵成了宿主 runtime 上的任务,
    // 同步 `rx.recv()` 等回执在 current_thread runtime 上就是死锁。本函数与其
    // 调用臂(`session.settings.patch`/`workspace.set`/rename/archive/resume)
    // 全部经 daemon `block_on_command` 走阻塞池(P1-0a 已收口),故用
    // `async_rt::block_on_host` 桥接:阻塞池线程上合法,worker 上误用当场 panic
    // 而不是静默僵死——这条同步等回执的路径再也不会钉住 worker。
    qaqh_workspace::async_rt::block_on_host(
        owners.get_or_create(session_id).update_metadata(columns),
    )
}

/// Commit a title change to the business row.
///
/// `title_source` 业务列落 snake_case 的 [`TitleSource`]：`session.rename` 写
/// `user`，模型面 `session_title` 控制面工具（qaqh-agent-runtime）写 `auto`。
/// 该列不进 v3.0 冻结契约，仅用于区分标题的来历。
pub(crate) fn set_title(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    title: &str,
    source: TitleSource,
) -> Result<(), String> {
    let source_text = match source {
        TitleSource::User => "user",
        TitleSource::Auto => "auto",
        TitleSource::Migration => "migration",
    };
    qaqh_workspace::async_rt::block_on_host(
        owners
            .get_or_create(session_id)
            .update_metadata(qaqh_session::db::sessions::SessionColumnPatch {
                title: Some(title.to_string()),
                title_source: Some(source_text.to_string()),
                ..Default::default()
            }),
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}
