//! Agent Skill 工具（单工具）：`skill_list`。
//!
//! 无激活语义：不带 `name` 列技能目录（仅元数据）；带 `name` 列该技能的
//! 内部资源——磁盘技能给绝对路径，模型用标准 `read` 直读；bundled 嵌入
//! 技能内容随响应直接返回（read 够不到二进制内嵌文件）。

#![allow(clippy::result_large_err)] // TypedTool's frozen public error boundary.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::tool_api::{
    ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
// List skills, or list one skill's internal files.
pub struct SkillListArgs {
    /// Skill name (exact match from the current catalog). Omit to list the whole catalog.
    pub name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SkillListEntry {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) scope: &'static str,
    pub(crate) origin: &'static str,
    pub(crate) source: PathBuf,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SkillDiagnosticEntry {
    pub(crate) severity: &'static str,
    pub(crate) source: PathBuf,
    pub(crate) message: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SkillResourceEntry {
    pub(crate) relative_path: String,
    /// Disk skill: absolute path for the read tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) absolute_path: Option<String>,
    /// Bundled skill: content returned inline (not reachable from disk).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) content: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
/// Catalog (no `name`) or one skill's resource listing (`name`).
pub struct SkillListOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skills: Option<Vec<SkillListEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) diagnostics: Option<Vec<SkillDiagnosticEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) resources: Option<Vec<SkillResourceEntry>>,
}

pub struct SkillListTool;

impl SkillListTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 方法；v2 桥（crate::v2）
    /// 经此入口复用业务逻辑。
    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: SkillListArgs,
    ) -> Result<SkillListOutput, ToolExecutionError> {
        match args.name.as_deref() {
            None => Ok(list_catalog(&ctx.workspace_root)),
            Some(name) => list_resources(&ctx.workspace_root, name),
        }
    }
}

fn recoverable(error: ToolError) -> ToolExecutionError {
    ToolExecutionError::Recoverable(error)
}

fn legacy_error(kind: ToolErrorKind, code: &str, detail: impl Into<String>) -> ToolError {
    let mut error = ToolError::new(kind, detail);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    error
}

fn list_catalog(workspace_root: &std::path::Path) -> SkillListOutput {
    let catalog = qaqh_skills::discover(workspace_root);
    SkillListOutput {
        skills: Some(
            catalog
                .skills
                .iter()
                .map(|skill| SkillListEntry {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    scope: match skill.scope {
                        qaqh_skills::SkillScope::Project => "project",
                        qaqh_skills::SkillScope::User => "user",
                    },
                    origin: match skill.origin {
                        qaqh_skills::SkillOrigin::Project => "project",
                        qaqh_skills::SkillOrigin::User => "user",
                        qaqh_skills::SkillOrigin::Bundled => "bundled",
                    },
                    source: skill.path.clone(),
                })
                .collect(),
        ),
        diagnostics: Some(
            catalog
                .diagnostics
                .iter()
                .map(|diagnostic| SkillDiagnosticEntry {
                    severity: match diagnostic.severity {
                        qaqh_skills::DiagnosticSeverity::Warning => "warning",
                        qaqh_skills::DiagnosticSeverity::Error => "error",
                    },
                    source: diagnostic.path.clone(),
                    message: diagnostic.message.clone(),
                })
                .collect(),
        ),
        skill: None,
        resources: None,
    }
}

fn list_resources(
    workspace_root: &std::path::Path,
    name: &str,
) -> Result<SkillListOutput, ToolExecutionError> {
    let resources = qaqh_skills::skill_resources(workspace_root, name).map_err(|error| {
        recoverable(
            legacy_error(ToolErrorKind::NotFound, "skill_not_available", error).with_hint(
                "Use an exact name from the skill catalog (call skill_list without arguments).",
            ),
        )
    })?;
    Ok(SkillListOutput {
        skills: None,
        diagnostics: None,
        skill: Some(name.to_string()),
        resources: Some(
            resources
                .into_iter()
                .map(|resource| {
                    let (absolute_path, content) = match resource.source {
                        qaqh_skills::SkillResourceSource::Disk { absolute_path } => {
                            (Some(absolute_path.to_string_lossy().into_owned()), None)
                        }
                        qaqh_skills::SkillResourceSource::Embedded { content } => {
                            (None, Some(content))
                        }
                    };
                    SkillResourceEntry {
                        relative_path: resource.relative_path,
                        absolute_path,
                        content,
                    }
                })
                .collect(),
        ),
    })
}
