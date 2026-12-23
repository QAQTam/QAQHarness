
use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::artifact::{FileOp, SearchHit, SearchOutcomeMeta};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ContentRef2, ErasedAsyncTool, ResourceAccess, ResourceScope,
    ToolArtifact, ToolDomain, ToolModeMembership, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolExecutionError, ToolRisk};

use crate::file::apply_patch::ApplyPatchTool;
use crate::file::copy_range::CopyRangeTool;
use crate::file::edit::handler::EditTool;
#[cfg(feature = "explore")]
use crate::file::explore::ExploreTool;
use crate::file::file_glob::GlobTool;
use crate::file::file_mutate::{DeleteTool, WriteTool};
use crate::file::file_query::ReadTool;
use crate::file::grep_tool::GrepTool;
use crate::file::read_image::ReadImageTool;
use crate::file::FileRuntime;

const READ_ONLY: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: true,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

const READ_ONLY_IMAGE: ToolCapabilities = ToolCapabilities {
    image_output: true,
    ..READ_ONLY
};

const MUTATING: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: false,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

fn spec_of(
    name: &'static str,
    domain: ToolDomain,
    description: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    capabilities: ToolCapabilities,
    default_timeout: Duration,
) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static tool name must be valid"),
        domain,
        description: description.to_owned(),
        category,
        risk,
        capabilities,
        output_budget: OutputBudget::default(),
        default_timeout,
    }
}

fn to_failure(error: ToolExecutionError) -> qaqh_tool_core::v2::ToolFailure {
    error.to_v2_failure()
}

pub(crate) const READ_TOOL_NAME: &str = "read";

impl AsyncTool for ReadTool {
    type Args = crate::file::file_query::ReadArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            READ_TOOL_NAME,
            ToolDomain::File,
            "Read a file with line numbers; pass start_line/end_line for bounded ranges (issue parallel read calls for multiple files).",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            Duration::from_secs(15),
        )
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: false,
        }
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        if args.path.is_empty() {
            ResourceScope::None
        } else {
            ResourceScope::Declared(vec![ResourceAccess::ReadPath {
                path: args.path.clone(),
            }])
        }
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = ReadTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || read_artifact_of(&tool, &ctx, args))
    }
}

fn read_artifact_of(
    tool: &ReadTool,
    ctx: &Arc<ToolCallContext>,
    args: crate::file::file_query::ReadArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(&ctx, args).map_err(to_failure)?;
    let file = &output.files[0];
    Ok(ToolArtifact::FileRead {
        path: file.path.clone(),
        content: ContentRef2::Inline {
            text: output.body,
        },
        line_count: file.total_lines.map(|count| count as u64),
    })
}

impl AsyncTool for GlobTool {
    type Args = crate::file::file_glob::GlobArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "glob",
            ToolDomain::Search,
            "Find workspace files matching a glob pattern.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: true,
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Search,
            "查找文件",
            "已查找文件",
        )
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let query = args.pattern.clone();
            GlobTool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::SearchHits {
                query,
                hits: output
                    .matches
                    .iter()
                    .map(|path| SearchHit {
                        path: path.clone(),
                        line: None,
                        excerpt: String::new(),
                        is_context: false,
                    })
                    .collect(),
                total_matches: Some(output.count as u64),
                meta: SearchOutcomeMeta {
                    truncated: output.truncated,
                    deadline_hit: output.deadline_hit,
                    cancelled_hit: output.cancelled_hit,
                    files_scanned: None,
                    files_searched: None,
                },
            })
        })
    }
}

impl AsyncTool for GrepTool {
    type Args = crate::file::grep_tool::GrepArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "grep",
            ToolDomain::Search,
            "Search file contents using ripgrep regex (smart-case); pass context to avoid a follow-up read.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            Duration::from_secs(60),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: false,
        }
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = GrepTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let query = args.pattern.clone();
            tool.execute(&ctx, args).map_err(to_failure).map(|output| {
                let mut hits: Vec<SearchHit> = output
                    .matches
                    .iter()
                    .map(|hit| SearchHit {
                        path: hit.path.clone(),
                        line: (!output.files_only).then_some(hit.line),
                        excerpt: if output.files_only {
                            String::new()
                        } else {
                            hit.content.clone()
                        },
                        is_context: false,
                    })
                    .chain(output.context_lines.iter().map(|hit| SearchHit {
                        path: hit.path.clone(),
                        line: Some(hit.line),
                        excerpt: hit.content.clone(),
                        is_context: true,
                    }))
                    .collect();
                hits.sort_by(|a, b| (&a.path, a.line, a.is_context).cmp(&(&b.path, b.line, b.is_context)));
                ToolArtifact::SearchHits {
                    query,
                    hits,
                    total_matches: Some(output.count as u64),
                    meta: SearchOutcomeMeta {
                        truncated: output.truncated,
                        deadline_hit: output.deadline_hit,
                        cancelled_hit: output.cancelled_hit,
                        files_scanned: Some(output.files_scanned as u64),
                        files_searched: Some(output.files_searched as u64),
                    },
                }
            })
        })
    }
}

impl AsyncTool for EditTool {
    type Args = crate::file::edit::handler::EditArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "edit",
            ToolDomain::File,
            "Replace exact `old_string` in a file (must be unique unless `replace_all`).",
            ToolCategory::Write,
            ToolRisk::Write,
            MUTATING,
            Duration::from_secs(60),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Declared(vec![ResourceAccess::WritePath {
            path: args.path.clone(),
        }])
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: true,
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Edit,
            "改写文件",
            "已编辑文件",
        )
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = EditTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::FileMutation {
                path: output.path.clone(),
                op: FileOp::Updated,
                lines_added: output.lines_added as u64,
                lines_removed: output.lines_removed as u64,
                diff: ContentRef2::Inline {
                    text: output
                        .diff
                        .clone()
                        .unwrap_or_else(|| output.model_text.clone()),
                },
            })
        })
    }
}

impl AsyncTool for WriteTool {
    type Args = crate::file::file_mutate::WriteArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "write",
            ToolDomain::File,
            "Write/append a file; use edit for targeted changes.",
            ToolCategory::Write,
            ToolRisk::Write,
            MUTATING,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Declared(vec![ResourceAccess::WritePath {
            path: args.path.clone(),
        }])
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: false,
            minimal_c: false,
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Edit,
            "写入文件",
            "已写入文件",
        )
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = WriteTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || write_artifact_of(&tool, &ctx, args))
    }
}

fn write_artifact_of(
    tool: &WriteTool,
    ctx: &Arc<ToolCallContext>,
    args: crate::file::file_mutate::WriteArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(&ctx, args).map_err(to_failure)?;
    let op = if output.created {
        FileOp::Created
    } else {
        FileOp::Updated
    };
    Ok(ToolArtifact::FileMutation {
        path: output.path.clone(),
        op,
        lines_added: output.lines_added as u64,
        lines_removed: output.lines_removed as u64,
        diff: ContentRef2::Inline {
            text: crate::file::file_mutate::mutation_change_summary(
                &output.path,
                output.lines_added,
                output.lines_removed,
            ),
        },
    })
}

impl AsyncTool for DeleteTool {
    type Args = crate::file::file_mutate::DeleteArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "delete",
            ToolDomain::File,
            "Move a file to trash (.qaqh/trash/).",
            ToolCategory::Write,
            ToolRisk::Destructive,
            MUTATING,
            Duration::from_secs(15),
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["file", "remove", "rm", "trash", "unlink"]
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Trash,
            "删除文件",
            "已删除文件",
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Declared(vec![ResourceAccess::DeletePath {
            path: args.path.clone(),
        }])
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = DeleteTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::FileMutation {
                path: output.path.clone(),
                op: FileOp::Deleted,
                lines_added: 0,
                lines_removed: 0,
                diff: ContentRef2::Inline {
                    text: output.trash_path.clone(),
                },
            })
        })
    }
}

fn patch_scope(input: &str) -> ResourceScope {
    let mut resources = Vec::new();
    for line in input.lines() {
        let Some(target) = line
            .strip_prefix("*** Add File: ")
            .or_else(|| line.strip_prefix("*** Update File: "))
            .or_else(|| line.strip_prefix("*** Move to: "))
            .map(str::trim)
        else {
            continue;
        };
        if !target.is_empty() {
            resources.push(ResourceAccess::WritePath {
                path: target.to_owned(),
            });
        }
    }
    for line in input.lines() {
        if let Some(target) = line.strip_prefix("*** Delete File: ").map(str::trim) {
            if !target.is_empty() {
                resources.push(ResourceAccess::DeletePath {
                    path: target.to_owned(),
                });
            }
        }
    }
    if resources.is_empty() {
        ResourceScope::Opaque(qaqh_tool_core::v2::OpaqueBoundary::ProgrammaticSubcalls)
    } else {
        ResourceScope::Declared(resources)
    }
}

impl AsyncTool for ApplyPatchTool {
    type Args = crate::file::apply_patch::ApplyPatchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "apply_patch",
            ToolDomain::File,
            "Apply Codex patch (*** Begin Patch ... *** End Patch). Atomic pre-check; see qaqh-apply-patch skill.",
            ToolCategory::Write,
            ToolRisk::Write,
            MUTATING,
            Duration::from_secs(60),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        patch_scope(&args.input)
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: false,
            minimal_b: false,
            minimal_c: false,
        }
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = ApplyPatchTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || patch_artifact_of(&tool, &ctx, args))
    }
}

fn patch_artifact_of(
    tool: &ApplyPatchTool,
    ctx: &Arc<ToolCallContext>,
    args: crate::file::apply_patch::ApplyPatchArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(&ctx, args).map_err(to_failure)?;
    let path = if output.touched.len() == 1 {
        output.touched[0].clone()
    } else {
        output.touched.join("\n")
    };
    Ok(ToolArtifact::FileMutation {
        path,
        op: FileOp::Patched,
        lines_added: output.insertions as u64,
        lines_removed: output.deletions as u64,
        diff: ContentRef2::Inline {
            text: format!(
                "{} file(s): +{} -{}; added {:?}, modified {:?}, deleted {:?}",
                output.files, output.insertions, output.deletions, output.added, output.modified,
                output.deleted
            ),
        },
    })
}

impl AsyncTool for CopyRangeTool {
    type Args = crate::file::copy_range::CopyRangeArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "copy_range",
            ToolDomain::File,
            "Copy a line range between files.",
            ToolCategory::Write,
            ToolRisk::Write,
            MUTATING,
            Duration::from_secs(60),
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["file", "copy", "lines", "move", "snippet"]
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Edit,
            "复制代码段",
            "已复制代码段",
        )
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: false,
            minimal: false,
            minimal_b: false,
            minimal_c: false,
        }
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Declared(vec![
            ResourceAccess::ReadPath {
                path: args.source_path.clone(),
            },
            ResourceAccess::WritePath {
                path: args.target_path.clone(),
            },
        ])
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = CopyRangeTool {
            files: self.files.clone(),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::FileMutation {
                path: output.target_path.clone(),
                op: FileOp::RangeCopy,
                lines_added: output.lines_added as u64,
                lines_removed: output.lines_removed as u64,
                diff: ContentRef2::Inline {
                    text: format!(
                        "{} {}[{}..{}] -> {}@{}",
                        output.mode, output.source_path, output.source_range[0],
                        output.source_range[1], output.target_path, output.insert_at
                    ),
                },
            })
        })
    }
}

impl AsyncTool for ReadImageTool {
    type Args = crate::file::read_image::ReadImageArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "read_image",
            ToolDomain::File,
            "Load an image file or uploaded image_index into visual context.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY_IMAGE,
            Duration::from_secs(30),
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["image", "vision", "picture", "png", "jpg", "screenshot"]
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Image,
            "查看图片",
            "已查看图片",
        )
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: false,
            minimal: false,
            minimal_b: false,
            minimal_c: false,
        }
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        match args.path.as_deref() {
            Some(path) if !path.is_empty() => ResourceScope::Declared(vec![
                ResourceAccess::ReadPath {
                    path: path.to_owned(),
                },
            ]),
            _ => ResourceScope::None,
        }
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            ReadImageTool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::ImageArtifact {
                source: output.source.clone(),
                mime: output
                    .image
                    .as_ref()
                    .map(|image| image.mime_type.clone())
                    .unwrap_or_default(),
                image: ContentRef2::Inline {
                    text: output
                        .image
                        .as_ref()
                        .map(|image| image.data.clone())
                        .unwrap_or_default(),
                },
            })
        })
    }
}

#[cfg(feature = "explore")]
impl AsyncTool for ExploreTool {
    type Args = crate::file::explore::ExploreArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "explore",
            ToolDomain::Search,
            "Map a directory with AST symbols, imports, and hotspot files (Rust, C/C++, TS/JS, Kotlin/Java, manifests, Markdown).",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        match args.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => ResourceScope::Declared(vec![ResourceAccess::ReadPath {
                path: path.to_owned(),
            }]),
            None => ResourceScope::None,
        }
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: false,
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Search,
            "探索项目",
            "已探索项目",
        )
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            ExploreTool.execute(&ctx, args).map_err(to_failure).map(|output| {
                ToolArtifact::ExploreMap {
                    root: output.root,
                    query: output.query,
                    files_scanned: output.files_scanned.min(u32::MAX as usize) as u32,
                    files_parsed: output.files_parsed.min(u32::MAX as usize) as u32,
                    total_bytes: output.total_bytes,
                    truncated: output.truncated,
                    languages: output.languages,
                    manifests: output.manifests,
                    hotspots: output.hotspots,
                    model_summary: output.summary,
                }
            })
        })
    }
}

pub fn v2_tools(files: &FileRuntime) -> Vec<ErasedAsyncTool> {
    #[cfg_attr(not(feature = "explore"), allow(unused_mut))]
    let mut tools = vec![
        ErasedAsyncTool::erase(ReadTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(GlobTool),
        ErasedAsyncTool::erase(GrepTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(EditTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(WriteTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(DeleteTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(ApplyPatchTool {
            files: files.clone(),
        }),
        ErasedAsyncTool::erase(CopyRangeTool {
            files: files.clone(),
        }),
        read_image_tool(),
    ];
    #[cfg(feature = "explore")]
    tools.push(ErasedAsyncTool::erase(ExploreTool));
    tools
}

pub fn read_image_tool() -> ErasedAsyncTool {
    ErasedAsyncTool::erase(ReadImageTool)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};
    use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec};

    fn ctx(root: &std::path::Path) -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "c1".to_owned(),
            session_id: "s1".to_owned(),
            workspace_root: root.to_path_buf(),
            permission_level: qaqh_tool_core::permission::PermissionLevel::WorkspaceWrite,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(10),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        })
    }

    fn erased_args(tool: &ErasedAsyncTool, name: &str) {
        assert_eq!(tool.spec().name.as_str(), name);
        assert!(
            tool.spec().description.chars().count() <= 280,
            "{name} description must stay within the 280-char guard"
        );
    }

    #[test]
    fn all_nine_specs_are_declared_and_match_capability_table() {
        let files = FileRuntime::default();
        let tools = v2_tools(&files);
        let expected_len = if cfg!(feature = "explore") { 10 } else { 9 };
        assert_eq!(tools.len(), expected_len);
        let mut names: Vec<&str> = tools.iter().map(|t| t.spec().name.as_str()).collect();
        names.sort();
        let mut expected = vec![
            "apply_patch", "copy_range", "delete", "edit", "glob", "grep",
            "read", "read_image", "write",
        ];
        if cfg!(feature = "explore") {
            expected.push("explore");
            expected.sort();
        }
        assert_eq!(names, expected);
        for tool in &tools {
            let name = tool.spec().name.as_str().to_owned();
            erased_args(tool, &name);
        }
    }

    #[tokio::test]
    async fn read_tool_decodes_runs_and_declares_read_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "hello\nworld\n").unwrap();
        let files = FileRuntime::default();
        let tool = ErasedAsyncTool::erase(ReadTool {
            files: files.clone(),
        });
        let raw = serde_json::json!({ "path": "a.txt" });
        let scope = tool.resources(&raw);
        let ResourceScope::Declared(declared) = &scope else {
            panic!("read must declare read paths");
        };
        assert_eq!(declared[0].key(), "a.txt");

        let artifact = tool
            .run(ctx(dir.path()), &raw)
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::FileRead {
            path,
            content,
            line_count,
        } = artifact
        else {
            panic!("read must produce FileRead");
        };
        assert_eq!(path, dir.path().join("a.txt").to_string_lossy());
        let ContentRef2::Inline { text } = content else {
            panic!("small content stays inline");
        };
        assert!(text.contains("hello"));
        assert_eq!(line_count, Some(2));
    }

    #[tokio::test]
    async fn edit_mismatch_maps_to_precise_text_mismatch_failure() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let tool = ErasedAsyncTool::erase(EditTool {
            files: FileRuntime::default(),
        });
        let raw = serde_json::json!({ "path": "a.txt", "old_string": "nope", "new_string": "beta" });
        let failure = tool
            .run(ctx(dir.path()), &raw)
            .expect("decode ok")
            .await
            .expect_err("mismatch must fail");
        assert!(matches!(
            failure.detail,
            ErrorDetail::TextMismatch { .. }
        ));
    }

    #[tokio::test]
    async fn write_tool_declares_write_path_and_reports_created_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ErasedAsyncTool::erase(WriteTool {
            files: FileRuntime::default(),
        });
        let raw = serde_json::json!({ "path": "new.txt", "content": "hi" });
        let ResourceScope::Declared(declared) = tool.resources(&raw) else {
            panic!("write must declare its write path");
        };
        assert_eq!(declared[0].key(), "new.txt");

        let artifact = tool
            .run(ctx(dir.path()), &raw)
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::FileMutation { path, op, .. } = artifact else {
            panic!("write must produce FileMutation");
        };
        assert_eq!(path, dir.path().join("new.txt").to_string_lossy());
        assert_eq!(op, FileOp::Created);
    }

    #[tokio::test]
    async fn strict_args_decode_fails_closed_before_run() {
        let tool = ErasedAsyncTool::erase(WriteTool {
            files: FileRuntime::default(),
        });
        let failure = match tool.run(
            ctx(std::env::temp_dir().as_path()),
            &serde_json::json!({ "unexpected": true }),
        ) {
            Err(failure) => failure,
            Ok(_) => panic!("unknown field must fail decode"),
        };
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert!(matches!(failure.detail, ErrorDetail::FieldViolation { .. }));
    }

    #[test]
    fn patch_scope_extracts_header_paths_and_falls_back_opaque() {
        let declared = patch_scope(
            "*** Begin Patch\n*** Add File: a.txt\n+hi\n*** Delete File: b.txt\n*** End Patch",
        );
        let ResourceScope::Declared(resources) = declared else {
            panic!("header paths must be declared");
        };
        assert_eq!(resources.len(), 2);
        assert_eq!(resources[0].key(), "a.txt");
        assert_eq!(resources[1].key(), "b.txt");

        assert_eq!(
            patch_scope("no headers at all"),
            ResourceScope::Opaque(qaqh_tool_core::v2::OpaqueBoundary::ProgrammaticSubcalls)
        );
    }

    #[tokio::test]
    async fn grep_tool_preserves_filter_empty_and_truncation_meta_in_search_hits() {
        let dir = tempfile::tempdir().unwrap();
        let many: String = (0..220).map(|i| format!("needle {i}\n")).collect();
        std::fs::write(dir.path().join("a.rs"), many).unwrap();
        let tool = ErasedAsyncTool::erase(GrepTool {
            files: FileRuntime::default(),
        });

        let filtered_out = tool
            .run(
                ctx(dir.path()),
                &serde_json::json!({ "pattern": "needle", "glob": "*.py" }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::SearchHits { meta, total_matches, .. } = &filtered_out else {
            panic!("grep must produce SearchHits");
        };
        assert_eq!(*total_matches, Some(0));
        assert_eq!(meta.files_scanned, Some(1));
        assert_eq!(meta.files_searched, Some(0));
        let rendered = qaqh_tool_core::v2::project_model(
            &filtered_out,
            &OutputBudget::default(),
            &qaqh_tool_core::v2::FoldPolicy::default(),
        );
        assert!(rendered.text.contains("0/1 files matched filter"), "{}", rendered.text);

        let truncated_out = tool
            .run(
                ctx(dir.path()),
                &serde_json::json!({ "pattern": "needle" }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::SearchHits { meta, total_matches, .. } = &truncated_out else {
            panic!("grep must produce SearchHits");
        };
        assert_eq!(*total_matches, Some(200));
        assert!(meta.truncated, "{meta:?}");
        let rendered_trunc = qaqh_tool_core::v2::project_model(
            &truncated_out,
            &OutputBudget::default(),
            &qaqh_tool_core::v2::FoldPolicy::default(),
        );
        assert!(rendered_trunc.text.contains("(truncated)"), "{}", rendered_trunc.text);

        let files_only_out = tool
            .run(
                ctx(dir.path()),
                &serde_json::json!({ "pattern": "needle", "files_only": true }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::SearchHits { hits, total_matches, .. } = &files_only_out else {
            panic!("grep must produce SearchHits");
        };
        assert_eq!(*total_matches, Some(1));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, None);
        assert!(hits[0].excerpt.is_empty());
    }
}
