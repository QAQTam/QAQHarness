//! `session.*` / `skills.*` / `subagent.*` 服务面。

use serde_json::{Value, json};

use qaqh_ringing::SessionCreateResult;

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;

use crate::service::command::SessionCommand;
use crate::service::params::optional_tool_mode;
use crate::service::session_canonical_cwd;
use crate::service::stats::{activity, dashboard};

pub(crate) fn handle(service: &QaqhService, command: SessionCommand) -> QaqhResult<Value> {
    match command {
        SessionCommand::SessionList(args) => QaqhError::to_value(
            "session list",
            service.list_sessions(args.include_archived)?,
        ),
        SessionCommand::SessionMeta(args) => {
            let session_id = args.session_id;
            let Some(meta) = service.session_meta(&session_id) else {
                return Ok(Value::Null);
            };
            // 单条与 `session.list` 的条目**同一个形状**（G2）：同样的
            // `SessionMeta` + 运行期字段。此前这里也是手拼 `value["running"]`，
            // 且不带 `workspace_id`——同一个形状两处各拼一次，正是漂移的温床。
            // P1-0b（L-01.2 同律）：`registry` 锁只圈住这一次内存查找，guard
            // 出表达式即释放；`session_run_status` 的 DB 兜底与下面
            // `workspace_of` 的 `read_blocking` 都在锁外。旧实现的 guard
            // 一路活到 `read_blocking` 之后，把单条查询也变成了持锁 IO。
            let (loaded, fallback) = {
                let registry = service.registry().map_err(QaqhError::message)?;
                let loaded = registry.is_running(&meta.session_id);
                let fallback = registry
                    .activity(&meta.session_id)
                    .map(|activity| activity.state);
                (loaded, fallback)
            };
            let entry = qaqh_types::SessionListEntry {
                status: service.session_run_status(loaded, fallback, &meta.session_id),
                workspace_id: service
                    .owners
                    .db()
                    .read_blocking(|conn| {
                        qaqh_session::db::workspace::workspace_of(conn, &meta.session_id)
                    })
                    .map_err(QaqhError::message)?,
                meta,
            };
            QaqhError::to_value("session meta", entry)
        }
        SessionCommand::SessionActivity(_) => {
            let activities = service.registry().map_err(QaqhError::message)?.activities();
            QaqhError::to_value("session activity", activities)
        }
        SessionCommand::SessionGetActivity(args) => QaqhError::to_value(
            "session tool activity",
            activity(&service.owners, &args.session_id).map_err(QaqhError::message)?,
        ),
        SessionCommand::SessionDashboard(args) => {
            // B08 权威 DTO:typed 结构直出,序列化即 wire 形状。
            dashboard(service, &service.owners, &args.session_id)
                .and_then(|dashboard| {
                    serde_json::to_value(dashboard).map_err(|error| error.to_string())
                })
                .map_err(QaqhError::message)
        }
        SessionCommand::ExecSessionList(args) => {
            let session_id = args.session_id;
            let snapshots = service
                .owners
                .db()
                .read_blocking(move |conn| {
                    qaqh_session::db::exec_sessions::exec_sessions_for_bootstrap(conn, &session_id)?
                        .iter()
                        .map(|row| qaqh_session::db::projection::exec_session_view(conn, row))
                        .collect::<Result<Vec<_>, _>>()
                })
                .map_err(QaqhError::message)?;
            // v4.10 P5-1:db 读面直产 V3 快照;v2 线缆仍要契约视图,过渡映射
            // (状态语义与内核 map_exec_state 同律),P5-4 随契约面拆除。
            let sessions = snapshots
                .into_iter()
                .map(exec_session_wire_view)
                .collect::<Vec<_>>();
            QaqhError::to_value(
                "exec session list",
                crate::ringing::service_methods::ExecSessionListResult { sessions },
            )
        }
        SessionCommand::ExecSessionOutput(args) => {
            // ringing 层只校验 params.session_id 的 lease 归属;exec 会话与该
            // 会话的绑定在这里判定——别人的会话拿不到别人的 exec 日志。
            let exec_session_id = args.exec_session_id.clone();
            let row = service
                .owners
                .db()
                .read_blocking(move |conn| {
                    qaqh_session::db::exec_sessions::exec_session_by_id(conn, &exec_session_id)
                })
                .map_err(QaqhError::message)?
                .ok_or_else(|| {
                    QaqhError::message(format!("exec session not found: {}", args.exec_session_id))
                })?;
            if row.session_id != args.session_id {
                return Err(QaqhError::Forbidden {
                    message: format!(
                        "exec session {} does not belong to session {}",
                        args.exec_session_id, args.session_id
                    ),
                });
            }
            let max_bytes = args
                .max_bytes
                .unwrap_or(crate::ringing::service_methods::EXEC_OUTPUT_DEFAULT_MAX_BYTES)
                .min(crate::ringing::service_methods::EXEC_OUTPUT_MAX_BYTES);
            if max_bytes == 0 {
                return Err(QaqhError::message("max_bytes must be positive"));
            }
            let (next_offset, text) = qaqh_session::owner::read_exec_output_log_range(
                service.owners.db(),
                &args.session_id,
                &args.exec_session_id,
                row.next_offset,
                args.from_offset,
                max_bytes,
            )
            .map_err(QaqhError::message)?;
            QaqhError::to_value(
                "exec session output",
                crate::ringing::service_methods::ExecSessionOutputResult {
                    exec_session_id: args.exec_session_id,
                    next_offset,
                    output_complete: row.output_complete,
                    text,
                },
            )
        }
        SessionCommand::SessionTurn(_) => {
            // v4.10 P5-1:sessions 块载荷改存 V3 `BlockView`(payload_json),
            // `db::view::load_session_turn` 的 contract `SessionTurnSnapshot`
            // 投影随内核拆分一并退役;重建 contract `TimelineEntry` 属被禁止的
            // 旧契约投影(spec §2),不在过渡期复活。V2 读口到此显式退役,
            // 分页读走 V3 `transcript_page`;P5-4 拆除 contract 面时本命令移除。
            Err(QaqhError::message(
                "session.turn was retired in v4.10 P5-1 (timeline payloads are V3 BlockView now); use the V3 transcript pagination read path",
            ))
        }
        SessionCommand::SkillsListTools(_) => {
            Ok(json!(qaqh_workspace::runtime::process_all_tool_names()))
        }
        SessionCommand::SkillsCatalog(args) => {
            let workspace = match args.cwd {
                Some(cwd) if !cwd.is_empty() => std::path::PathBuf::from(cwd),
                _ => std::env::current_dir().map_err(|error| {
                    QaqhError::message(format!("skills.catalog: resolve cwd: {error}"))
                })?,
            };
            let catalog = qaqh_skills::discover(&workspace);
            let skills = catalog
                .skills
                .iter()
                .map(|skill| crate::ringing::service_methods::SkillCatalogEntry {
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
                .collect();
            let diagnostics = catalog
                .diagnostics
                .iter()
                .map(
                    |diagnostic| crate::ringing::service_methods::SkillCatalogDiagnostic {
                        severity: match diagnostic.severity {
                            qaqh_skills::DiagnosticSeverity::Warning => "warning",
                            qaqh_skills::DiagnosticSeverity::Error => "error",
                        }
                        .to_string(),
                        path: diagnostic.path.to_string_lossy().into_owned(),
                        message: diagnostic.message.clone(),
                    },
                )
                .collect();
            serde_json::to_value(crate::ringing::service_methods::SkillsCatalogResult {
                skills,
                diagnostics,
            })
            .map_err(QaqhError::message)
        } // ── Subagent orchestration ─────────────────────────────────────
          // Spawn an isolated subagent worker and return its seed. The caller
          // (parent agent) then attaches the seed and drives it with ordinary
          // Ringing commands/events.
    }
}

struct CreateSessionInput {
    cwd: Option<String>,
    title: Option<String>,
    tool_mode: Option<String>,
    custom_tools: Option<Vec<String>>,
    model_selection: Option<qaqh_types::ModelSelection>,
    /// ADR-0015 切片F：handoff fork 血缘(客户端 fork 时传 from_session_id)。
    handoff_from: Option<String>,
}

fn create_session(
    service: &QaqhService,
    input: CreateSessionInput,
) -> QaqhResult<SessionCreateResult> {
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
    service
        .registry()
        .map_err(QaqhError::message)?
        .spawn_new(&session_id)
        .map_err(QaqhError::message)?;
    Ok(SessionCreateResult { session_id })
}

impl QaqhService {
    /// RingingV2 `session.create` 命令入口。
    ///
    /// 强类型入参，直连 [`create_session`] 业务实现。
    pub fn create_session_command(
        &self,
        cwd: Option<String>,
        title: Option<String>,
        model_selection: Option<qaqh_types::ModelSelection>,
        tool_mode: Option<String>,
        custom_tools: Option<Vec<String>>,
        handoff_from: Option<String>,
    ) -> QaqhResult<SessionCreateResult> {
        create_session(
            self,
            CreateSessionInput {
                cwd,
                title,
                tool_mode,
                custom_tools,
                model_selection,
                handoff_from,
            },
        )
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

/// v3 `ExecSessionSnapshot` → 契约 `ExecSessionView`(v2 `exec_session.list`
/// 读口的过渡投影;状态词表映射与内核 `db::projection::map_exec_state` 同律,
/// P5-4 随契约面物理拆除)。
fn exec_session_wire_view(
    snapshot: qaqh_ringing_v3::ExecSessionSnapshot,
) -> qaqh_ringing_contract::ExecSessionView {
    use qaqh_ringing_contract::state as contract_state;
    use qaqh_ringing_v3::{ExecOutcomeView, ExecSessionStateView};
    let state = match snapshot.state {
        ExecSessionStateView::Running => contract_state::ExecSessionState::Running,
        // vocab 无 Stopping 中间态(P5-1 快照面已折叠),按 Running 出线。
        ExecSessionStateView::Stopping { .. } => contract_state::ExecSessionState::Running,
        ExecSessionStateView::Finished { outcome } => {
            contract_state::ExecSessionState::Finished {
                outcome: match outcome {
                    ExecOutcomeView::Exited { exit_code } => {
                        contract_state::ExecSessionOutcome::Exited { exit_code }
                    }
                    ExecOutcomeView::Cancelled { reason, exit_code } => {
                        contract_state::ExecSessionOutcome::Cancelled {
                            reason: match reason {
                                qaqh_ringing_v3::ExecCancelReasonView::Interrupt => {
                                    contract_state::ExecCancelReason::Interrupt
                                }
                                qaqh_ringing_v3::ExecCancelReasonView::Terminate => {
                                    contract_state::ExecCancelReason::Terminate
                                }
                                qaqh_ringing_v3::ExecCancelReasonView::TurnCancel => {
                                    contract_state::ExecCancelReason::TurnCancel
                                }
                                qaqh_ringing_v3::ExecCancelReasonView::Shutdown => {
                                    contract_state::ExecCancelReason::Shutdown
                                }
                            },
                            exit_code,
                        }
                    }
                    ExecOutcomeView::TimedOut { exit_code } => {
                        contract_state::ExecSessionOutcome::TimedOut { exit_code }
                    }
                    ExecOutcomeView::Interrupted { reason } => {
                        contract_state::ExecSessionOutcome::Interrupted {
                            reason: match reason {
                                qaqh_ringing_v3::ExecInterruptReasonView::DaemonRestart => {
                                    contract_state::ExecInterruptReason::DaemonRestart
                                }
                                qaqh_ringing_v3::ExecInterruptReasonView::LostExecution => {
                                    contract_state::ExecInterruptReason::LostExecution
                                }
                                qaqh_ringing_v3::ExecInterruptReasonView::UpgradeStateUnknown => {
                                    contract_state::ExecInterruptReason::UpgradeStateUnknown
                                }
                            },
                        }
                    }
                },
            }
        }
    };
    let output = snapshot.output.map(|content| match content {
        qaqh_core_vocab::ContentRef::Inline { text } => {
            qaqh_ringing_contract::fact::ContentValue::Inline { text }
        }
        // V3 Windowed 是执行中的有界尾窗;契约面无对应形状,降级为内联预览。
        qaqh_core_vocab::ContentRef::Windowed { preview, .. } => {
            qaqh_ringing_contract::fact::ContentValue::Inline { text: preview }
        }
        qaqh_core_vocab::ContentRef::Blob { hash, .. } => {
            qaqh_ringing_contract::fact::ContentValue::Ref {
                content_ref: qaqh_ringing_contract::fact::ContentRef::new(
                    qaqh_ringing_contract::fact::ContentHash::new(format!(
                        "sha256:{}",
                        hash.to_hex()
                    )),
                ),
            }
        }
    });
    qaqh_ringing_contract::ExecSessionView {
        id: qaqh_ringing_contract::fact::ExecSessionId::new(
            snapshot.exec_session_id.as_str().to_string(),
        ),
        owner_session_id: qaqh_ringing_contract::fact::SessionId::new(
            snapshot.owner_session_id.as_str().to_string(),
        ),
        origin_turn_id: qaqh_ringing_contract::fact::TurnId::new(
            snapshot
                .origin_turn_id
                .as_ref()
                .map(|id| id.as_str().to_string())
                .unwrap_or_default(),
        ),
        origin_call_id: qaqh_ringing_contract::fact::ToolCallId::new(
            snapshot
                .origin_call_id
                .as_ref()
                .map(|id| id.as_str().to_string())
                .unwrap_or_default(),
        ),
        state,
        tty: snapshot.tty,
        command: snapshot.command,
        cwd: snapshot.cwd,
        started_at_ms: snapshot.started_at_ms.max(0) as i64,
        finished_at_ms: snapshot.finished_at_ms.map(|ms| ms.max(0) as i64),
        next_offset: snapshot.next_offset,
        output_preview: snapshot.output_preview,
        preview_start_offset: snapshot.preview_start_offset,
        output_complete: snapshot.output_complete,
        capture_omitted_bytes: snapshot.capture_omitted_bytes,
        stream_dropped_bytes: snapshot.stream_dropped_bytes,
        output,
    }
}
