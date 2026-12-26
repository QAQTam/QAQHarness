
use qaqh_protocol::{
    SkillCatalogDiagnostic, SkillCatalogEntry, SkillsCatalogView, TodoListSnapshot,
};

use crate::error::{QaqhError, QaqhResult};
use crate::service::session_canonical_cwd;

use super::QaqhService;

impl QaqhService {

    pub fn list_todos(&self, session_id: &str) -> QaqhResult<TodoListSnapshot> {
        let snapshot = qaqh_tools::workspace::todo::todo_list_snapshot_value(self, session_id, None)
            .map_err(|error| QaqhError::message(error))?;
        serde_json::from_value(snapshot).map_err(|error| {
            QaqhError::message(format!(
                "todo.list snapshot drifted from TodoListSnapshot: {error}"
            ))
        })
    }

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

struct CreateSessionInput {
    cwd: Option<String>,
    title: Option<String>,
    tool_mode: Option<String>,
    custom_tools: Option<Vec<String>>,
    model_selection: Option<qaqh_config_schema::provider::ModelSelection>,
    backend: Option<qaqh_protocol::MemberBackend>,
    handoff_from: Option<String>,
}

fn create_session_row(
    service: &QaqhService,
    input: CreateSessionInput,
) -> QaqhResult<qaqh_protocol::SessionId> {
    let catalog =
        qaqh_config_schema::profile::ProfilesStore::load_or_create(&qaqh_config_schema::profile::default_providers_path())
            .map_err(QaqhError::message)?;
    let is_acp = matches!(input.backend, Some(qaqh_protocol::MemberBackend::Acp { .. }));
    let model_selection = if is_acp {
        input.model_selection.or_else(|| {
            catalog
                .document()
                .default_model_selection
                .clone()
                .or_else(|| Some(qaqh_config_schema::provider::ModelSelection::default()))
        })
    } else {
        input
            .model_selection
            .or_else(|| catalog.document().default_model_selection.clone())
    }
    .ok_or_else(|| QaqhError::invalid("请先在电脑端设置默认服务商和模型"))?;
    if !is_acp {
        qaqh_config_schema::profile::resolve_model_selection(catalog.document(), &model_selection)
            .map_err(QaqhError::message)?;
    }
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
            backend: input.backend,
            handoff_from: input.handoff_from.as_deref(),
        },
    )
    .inspect_err(|_| {
        let _ = service.owners().delete_session_resources(&session_id);
    })
    .map_err(QaqhError::message)?;
    Ok(qaqh_protocol::SessionId::new(session_id)
        .expect("owners.allocate_session yields canonical ids"))
}

impl QaqhService {

    pub async fn delete_session(&self, session_id: &str) -> Result<(), String> {

        let loops = self.roots().loops_for_tree(session_id)?;
        for loop_ in &loops {
            loop_.abandon();
        }
        for loop_ in loops {
            loop_.shutdown().await;
        }
        let service = self.clone();
        let root = session_id.to_string();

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

        for id in &tree_ids {
            service
                .owners
                .get_or_create(id)
                .flush()
                .await
                .map_err(|error| error.to_string())?;
        }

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

        for id in deleted_ids {
            service.owners.delete_session_resources(&id)?;
            service.release_session_process_state(&id);
        }
        Ok(())
    }

    pub async fn create_session_command(
        &self,
        cwd: Option<String>,
        title: Option<String>,
        model_selection: Option<qaqh_config_schema::provider::ModelSelection>,
        tool_mode: Option<String>,
        custom_tools: Option<Vec<String>>,
        handoff_from: Option<String>,
    ) -> QaqhResult<qaqh_protocol::SessionId> {
        self.create_session_command_with_backend(
            cwd,
            title,
            model_selection,
            tool_mode,
            custom_tools,
            handoff_from,
            None,
        )
        .await
    }

    pub async fn create_session_command_with_backend(
        &self,
        cwd: Option<String>,
        title: Option<String>,
        model_selection: Option<qaqh_config_schema::provider::ModelSelection>,
        tool_mode: Option<String>,
        custom_tools: Option<Vec<String>>,
        handoff_from: Option<String>,
        backend: Option<qaqh_protocol::MemberBackend>,
    ) -> QaqhResult<qaqh_protocol::SessionId> {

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
                    backend,
                    handoff_from,
                },
            )
        })
        .await
        .map_err(|error| QaqhError::context("session.create", format!("task join: {error}")))??;

        self.root_directory()
            .ensure_loaded(session_id.as_str())
            .await
            .map_err(QaqhError::message)?;
        Ok(session_id)
    }
}

struct CreateRowInput<'a> {
    cwd: Option<&'a str>,
    title: Option<&'a str>,
    tool_mode: Option<String>,
    custom_tools: Option<Vec<String>>,
    model_selection: qaqh_config_schema::provider::ModelSelection,
    backend: Option<qaqh_protocol::MemberBackend>,
    handoff_from: Option<&'a str>,
}

fn create_business_row(
    service: &QaqhService,
    session_id: &str,
    input: CreateRowInput<'_>,
) -> Result<(), String> {
    let canonical_cwd = session_canonical_cwd(&service.owners, session_id, input.cwd)?;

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
        backend_kind: match &input.backend {
            Some(qaqh_protocol::MemberBackend::Acp { .. }) => "acp".to_string(),
            _ => "native".to_string(),
        },
        acp_agent_id: match &input.backend {
            Some(qaqh_protocol::MemberBackend::Acp { agent_id }) => Some(agent_id.clone()),
            _ => None,
        },
    };
    let error_session_id = session_id.to_string();
    let handoff_from = input.handoff_from.map(str::to_string);
    service
        .owners
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(conn, &row)?;

            if let Some(from) = handoff_from {
                qaqh_session::db::handoff::set_handoff_from(conn, &row.session_id, &from)?;
            }
            Ok::<_, qaqh_session::db::DbError>(())
        })
        .map_err(|error| format!("create business row for {error_session_id}: {error}"))
}

pub(crate) fn optional_tool_mode(
    tool_mode: Option<&str>,
    custom_tools: &[String],
) -> Result<Option<(String, Vec<String>)>, String> {
    let Some(tool_mode) = tool_mode else {
        return Ok(None);
    };

    if tool_mode.is_empty() {
        return Ok(None);
    }
    validate_tool_mode(tool_mode)?;
    if tool_mode == qaqh_tool_core::tool_mode::CUSTOM && custom_tools.is_empty() {
        return Err("custom tool mode requires at least one tool in custom_tools".to_string());
    }
    Ok(Some((tool_mode.to_string(), custom_tools.to_vec())))
}

pub(crate) fn validate_tool_mode(tool_mode: &str) -> Result<(), String> {
    if qaqh_tool_core::is_known(tool_mode) {
        Ok(())
    } else {
        Err(format!(
            "invalid tool_mode '{tool_mode}' (expected {})",
            qaqh_tool_core::KNOWN_MODES.join(" | ")
        ))
    }
}
