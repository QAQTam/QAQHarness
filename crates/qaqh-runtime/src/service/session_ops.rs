//! 会话只读查询面：`todo.list` 与 `skills.catalog` 的直连实现。
//!
//! v4.12 P6-1：这两条原本也经 `RealBackend` 的 JSON 中继（`method` + `Value`）
//! ——到了 `service_methods::dispatch` 又被 `service.handle` 二次解码。现在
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
