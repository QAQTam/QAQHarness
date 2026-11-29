//! 会话查询与创建面：`todo.list` / `skills.catalog` / `session.create` 的直连实现。
//!
//! v4.12 P6-1：这两条原本也经 `RealBackend` 的 JSON 中继（`method` + `Value`）
//! ——到了旧字符串方法分发表又被 `service.handle` 二次解码。现在
//! 由 `QaqhService` 直接给出强类型结果，daemon 只需把它塞进 V3 响应。
//!
//! 字段表仍是单源：todo 走 `qaqh_workspace::todo` 的权威快照（与
//! `todo.list` 服务面同一函数），skills 走 `qaqh_skills::discover` 的扫描
//! 结果，本模块只做形状收口，不复制业务字段。
//!
//! 返回值直接复用 `qaqh-ringing-v3` 的权威视图 [`TodoListSnapshot`] /
//! [`SkillsCatalogView`]：daemon 侧零映射、零 JSON 往返，也不再维护第二份
//! 同形 DTO（V3 是协议最高准则，转换层一律不写）。

use qaqh_ringing_v3::{
    SkillCatalogDiagnostic, SkillCatalogEntry, SkillsCatalogView, TodoListSnapshot,
};

use crate::error::{QaqhError, QaqhResult};
use crate::service::session_canonical_cwd;

use super::QaqhService;

impl QaqhService {
    /// 会话待办清单的权威快照（`items`/`current_id`/`counts` 三件套）。
    ///
    /// 形状来自 `qaqh_workspace::todo` 的 `to_snapshot_value()`——与
    /// `todo.list` 服务面**同一个**函数，`status` 过滤器缺省（不筛）。
    /// `TodoListSnapshot` 是强类型落点：字段漂移只会在解码处炸成错误，
    /// 不会静默丢列（Fail-Closed）。
    pub fn list_todos(&self, session_id: &str) -> QaqhResult<TodoListSnapshot> {
        let snapshot = qaqh_workspace::todo::todo_list_snapshot_value(self, session_id, None)
            .map_err(|error| QaqhError::message(error))?;
        serde_json::from_value(snapshot).map_err(|error| {
            QaqhError::message(format!(
                "todo.list snapshot drifted from TodoListSnapshot: {error}"
            ))
        })
    }

    /// 扫 `cwd` 的 project/user 级技能目录；`None`/空串回落到进程 cwd。
    ///
    /// 与 `service.handle("skills.catalog")` 同源（`qaqh_skills::discover`），
    /// 语义逐项一致：`scope`/`origin`/`severity` 仍是原词表，`path` 仍是
    /// 磁盘绝对路径。
    pub fn skills_catalog(&self, cwd: Option<&str>) -> QaqhResult<SkillsCatalogView> {
        let workspace = match cwd {
            Some(cwd) if !cwd.is_empty() => std::path::PathBuf::from(cwd),
            _ => std::env::current_dir().map_err(|error| {
                QaqhError::message(format!("skills.catalog: resolve cwd: {error}"))
            })?,
        };
        let catalog = qaqh_skills::discover(&workspace);
        Ok(SkillsCatalogView {
            skills: catalog
                .skills
                .iter()
                .map(|skill| SkillCatalogEntry {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    scope: match skill.scope {
                        qaqh_skills::SkillScope::Project => "project",
                        qaqh_skills::SkillScope::User => "user",
                    }
                    .to_string(),
                    origin: match skill.origin {
                        qaqh_skills::SkillOrigin::Project => "project",
                        qaqh_skills::SkillOrigin::User => "user",
                        qaqh_skills::SkillOrigin::Bundled => "bundled",
                    }
                    .to_string(),
                    path: skill.path.to_string_lossy().into_owned(),
                })
                .collect(),
            diagnostics: catalog
                .diagnostics
                .iter()
                .map(|diagnostic| SkillCatalogDiagnostic {
                    severity: match diagnostic.severity {
                        qaqh_skills::DiagnosticSeverity::Warning => "warning",
                        qaqh_skills::DiagnosticSeverity::Error => "error",
                    }
                    .to_string(),
                    path: diagnostic.path.to_string_lossy().into_owned(),
                    message: diagnostic.message.clone(),
                })
                .collect(),
        })
    }
}


/// 会话创建输入（`session.create` 的强类型入参）。
struct CreateSessionInput {
    cwd: Option<String>,
    title: Option<String>,
    tool_mode: Option<String>,
    custom_tools: Option<Vec<String>>,
    model_selection: Option<qaqh_types::ModelSelection>,
    /// ADR-0015 切片F：handoff fork 血缘(客户端 fork 时传 from_session_id)。
    handoff_from: Option<String>,
}

/// 落业务行（纯同步：模型目录磁盘读 + SQLite 单写者）。装载由异步入口点
/// [`QaqhService::create_session_command`] 在 `spawn_blocking` 之后 await。
fn create_session_row(
    service: &QaqhService,
    input: CreateSessionInput,
) -> QaqhResult<qaqh_core_vocab::SessionId> {
    let catalog =
        qaqh_profile::ProfilesStore::load_or_create(&qaqh_profile::default_providers_path())
            .map_err(QaqhError::message)?;
    let model_selection = input
        .model_selection
        .or_else(|| catalog.document().default_model_selection.clone())
        .ok_or_else(|| QaqhError::invalid("请先在电脑端设置默认服务商和模型"))?;
    qaqh_profile::resolve_model_selection(catalog.document(), &model_selection)
        .map_err(QaqhError::message)?;
    let custom_tools = input.custom_tools.unwrap_or_default();
    let preset = optional_tool_mode(input.tool_mode.as_deref(), &custom_tools)
        .map_err(QaqhError::message)?;
    let session_id = service.owners().allocate_session();
    let (tool_mode, custom_tools) = preset
        .map(|(tool_mode, custom_tools)| (Some(tool_mode), Some(custom_tools)))
        .unwrap_or((None, None));
    create_business_row(
        service,
        &session_id,
        CreateRowInput {
            cwd: input.cwd.as_deref(),
            title: input
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty()),
            tool_mode,
            custom_tools,
            model_selection,
            handoff_from: input.handoff_from.as_deref(),
        },
    )
    .inspect_err(|_| {
        let _ = service.owners().delete_session_resources(&session_id);
    })
    .map_err(QaqhError::message)?;
    Ok(qaqh_core_vocab::SessionId::new(session_id)
        .expect("owners.allocate_session yields canonical ids"))
}

impl QaqhService {
    /// 删除整棵会话树（`session.delete`）：撤回/等待在飞回合 → 锁外 flush 屏障
    /// → 短持锁删行 → 锁外清磁盘资源。
    pub async fn delete_session(&self, session_id: &str) -> Result<(), String> {
        // v4.10 P5-3：树锁内取回树内 loop 句柄并 abandon（锁即刻释放），
        // shutdown await 与 DB 收口都不再持任何跨树共享锁。
        let loops = self.roots().loops_for_tree(session_id)?;
        for loop_ in &loops {
            loop_.abandon();
        }
        for loop_ in loops {
            loop_.shutdown().await;
        }
        let service = self.clone();
        let root = session_id.to_string();
        // ① 短持树锁：关整棵树（阻止新回合派发）+ 取 DB 树内 id + 关附属 exec。
        //    Keep command admission serialized for THIS tree until the rows are
        //    gone（别的树不受影响——跨树 0 共享互斥锁）。
        let tree_ids = {
            let service = service.clone();
            let root = root.clone();
            tokio::task::spawn_blocking(move || {
                service.roots().with_tree(&root, |registry| {
                    registry.close(&root);
                    let owned = root.clone();
                    let tree = service
                        .owners
                        .db()
                        .read_blocking(move |conn| {
                            qaqh_session::db::sessions::session_tree(conn, &owned)
                        })
                        .map_err(|error| error.to_string())?;
                    for id in &tree {
                        registry
                            .exec_sessions()
                            .shutdown_session(id)
                            .map_err(|error| error.to_string())?;
                    }
                    Ok::<Vec<String>, String>(tree)
                })
            })
            .await
            .map_err(|error| format!("session deletion task: {error}"))???
        };
        // ② 锁外 flush 屏障：行删掉之前，该树所有会话泵里排到的写必须全部
        //    落库 + emit。树锁此刻已释放，`.await` 不跨任何守卫。
        for id in &tree_ids {
            service
                .owners
                .get_or_create(id)
                .flush()
                .await
                .map_err(|error| error.to_string())?;
        }
        // ③ 再短持一次树锁：删 DB 会话树行 + 忘掉树内实例。
        let deleted_ids = {
            let service = service.clone();
            let root = root.clone();
            tokio::task::spawn_blocking(move || {
                service.roots().with_tree(&root, |registry| {
                    let ids = service
                        .owners
                        .delete_session_tree(&root)
                        .map_err(|error| error.to_string())?;
                    registry.forget_sessions(&ids);
                    Ok::<Vec<String>, String>(ids)
                })
            })
            .await
            .map_err(|error| format!("session deletion task: {error}"))???
        };
        // ④ 锁外清理磁盘资源与进程态。
        for id in deleted_ids {
            service.owners.delete_session_resources(&id)?;
            service.release_session_process_state(&id);
        }
        Ok(())
    }

    /// `session.create` 的强类型入口（V3 桥直连）。
    pub async fn create_session_command(
        &self,
        cwd: Option<String>,
        title: Option<String>,
        model_selection: Option<qaqh_types::ModelSelection>,
        tool_mode: Option<String>,
        custom_tools: Option<Vec<String>>,
        handoff_from: Option<String>,
    ) -> QaqhResult<qaqh_core_vocab::SessionId> {
        // 模型目录读 + 业务行写是阻塞叶子：先落到阻塞池，再回异步面装载。
        let service = self.clone();
        let session_id = tokio::task::spawn_blocking(move || {
            create_session_row(
                &service,
                CreateSessionInput {
                    cwd,
                    title,
                    tool_mode,
                    custom_tools,
                    model_selection,
                    handoff_from,
                },
            )
        })
        .await
        .map_err(|error| QaqhError::context("session.create", format!("task join: {error}")))??;
        // v4.10 P5-3：新根会话 → 目录 EnsureLoaded（建树 + Actor 内 spawn）。
        self.root_directory()
            .ensure_loaded(session_id.as_str())
            .await
            .map_err(QaqhError::message)?;
        Ok(session_id)
    }
}

/// 业务行创建输入，model_selection 已由模型目录校验。
struct CreateRowInput<'a> {
    cwd: Option<&'a str>,
    title: Option<&'a str>,
    tool_mode: Option<String>,
    custom_tools: Option<Vec<String>>,
    model_selection: qaqh_types::ModelSelection,
    handoff_from: Option<&'a str>,
}

/// 会话创建的第一站:一次性落 SQLite 业务行(cwd/model/tool_mode/
/// model_selection/title)。行存在即 spawn 可读,无 meta.json 中间态。
fn create_business_row(
    service: &QaqhService,
    session_id: &str,
    input: CreateRowInput<'_>,
) -> Result<(), String> {
    let canonical_cwd = session_canonical_cwd(&service.owners, session_id, input.cwd)?;
    // v4.10 P5-1:业务行 model_selection 改存 vocab 类型(选择已过目录校验,
    // 逐字段升格,语义不变)。
    let model_selection = crate::session_meta::model_selection_to_vocab(input.model_selection);
    let row = qaqh_session::db::sessions::NewSession {
        session_id: session_id.to_string(),
        parent_session_id: None,
        title: input.title.map(str::to_string).unwrap_or_default(),
        title_source: input.title.map(|_| "user".to_string()),
        cwd: Some(canonical_cwd),
        model: Some(model_selection.model_id.clone()),
        tool_mode: input.tool_mode,
        model_selection: Some(model_selection),
        custom_tools: input.custom_tools,
        frozen_annotation: None,
        ephemeral: false,
    };
    let error_session_id = session_id.to_string();
    let handoff_from = input.handoff_from.map(str::to_string);
    service
        .owners
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(conn, &row)?;
            // ADR-0015 切片F：handoff 血缘与建行同事务——要么都有,要么都没有。
            if let Some(from) = handoff_from {
                qaqh_session::db::handoff::set_handoff_from(conn, &row.session_id, &from)?;
            }
            Ok::<_, qaqh_session::db::DbError>(())
        })
        .map_err(|error| format!("create business row for {error_session_id}: {error}"))
}

// ── 会话参数规则（原 `service/params.rs`，v4.12 P6-2 并入） ──────────────────

/// 可选工具模式预置：缺省 = None（保持旧行为）；显式空串 = None（未指定，
/// 交由 SessionMeta.tool_mode 默认 standard 完成零迁移）。
/// 供 `session.create` 在 spawn 前落盘使用。
pub(crate) fn optional_tool_mode(
    tool_mode: Option<&str>,
    custom_tools: &[String],
) -> Result<Option<(String, Vec<String>)>, String> {
    let Some(tool_mode) = tool_mode else {
        return Ok(None);
    };
    // 显式空串 = 未指定（与 SessionMeta.tool_mode 的空串零迁移语义一致）。
    if tool_mode.is_empty() {
        return Ok(None);
    }
    validate_tool_mode(tool_mode)?;
    if tool_mode == qaqh_types::tool_mode::CUSTOM && custom_tools.is_empty() {
        return Err("custom tool mode requires at least one tool in custom_tools".to_string());
    }
    Ok(Some((tool_mode.to_string(), custom_tools.to_vec())))
}

/// 工具模式白名单校验（session.create 预置与 session.settings.patch 共用）。
/// 白名单由 `qaqh_types::tool_mode::KNOWN_MODES` 单一契约提供（BUG-013）。
pub(crate) fn validate_tool_mode(tool_mode: &str) -> Result<(), String> {
    if qaqh_types::is_known(tool_mode) {
        Ok(())
    } else {
        Err(format!(
            "invalid tool_mode '{tool_mode}' (expected {})",
            qaqh_types::KNOWN_MODES.join(" | ")
        ))
    }
}
