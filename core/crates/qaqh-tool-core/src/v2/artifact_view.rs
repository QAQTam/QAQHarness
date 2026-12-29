use serde::{Deserialize, Serialize};

use super::artifact::{
    ContentRef2, ExploreEntry, ExploreLangCount, FileOp, McpServerCatalog, SearchHit,
    SubagentOpKind, TaskBoardOpKind, TodoItemView, ToolArtifact, WorktreeOpKind,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum V3ToolView {
    FileRead {
        path: String,
        content: ContentRef2,
        line_count: Option<u64>,
    },
    FileMutation {
        path: String,
        op: FileOp,
        lines_added: u64,
        lines_removed: u64,
        diff: ContentRef2,
    },
    ImageArtifact {
        source: String,
        mime: String,
        image: ContentRef2,
    },
    SearchHits {
        query: String,
        #[serde(default)]
        scope_path: Option<String>,
        #[serde(default)]
        glob: Option<String>,
        #[serde(default)]
        context_lines: Option<u32>,
        #[serde(default)]
        files_only: bool,
        hits: Vec<SearchHit>,
        total_matches: Option<u64>,
        #[serde(default)]
        file_count: Option<u64>,
        #[serde(default)]
        files_scanned: Option<u64>,
        #[serde(default)]
        files_searched: Option<u64>,
        #[serde(default)]
        truncated: bool,
    },
    ExecOutput {
        exit_code: Option<i32>,
        output: ContentRef2,
        exec_session_id: Option<String>,
        #[serde(default)]
        yielded: bool,
        #[serde(default)]
        line_count: Option<u64>,
        #[serde(default)]
        output_bytes: Option<u64>,
    },
    SubagentOp {
        op: SubagentOpKind,
        session_id: String,
        name: Option<String>,
        summary: String,
        #[serde(default)]
        task_text: Option<String>,
    },
    TaskBoardOp {
        op: TaskBoardOpKind,
        task_id: String,
        summary: String,
    },
    WorktreeOp {
        op: WorktreeOpKind,
        worktree_id: Option<String>,
        branch: Option<String>,
        summary: String,
    },
    GoalState {
        status: String,
        summary: String,
    },
    TodoSnapshot {
        items: Vec<TodoItemView>,
    },
    AskCard {
        question_count: u32,
        document_preview: String,
    },
    WebDocument {
        url: String,
        content: ContentRef2,
    },
    SkillListing {
        names: Vec<String>,
        resources: Vec<String>,
        #[serde(default)]
        entries: Vec<String>,
    },
    SurfaceAck {
        surface_id: String,
        revision: u64,
    },
    McpCatalog {
        servers: Vec<McpServerCatalog>,
    },
    ControlAck {
        tool: String,
        message: String,
    },
    ExploreMap {
        root: String,
        query: Option<String>,
        files_scanned: u32,
        files_parsed: u32,
        total_bytes: u64,
        truncated: bool,
        languages: Vec<ExploreLangCount>,
        manifests: Vec<ExploreEntry>,
        hotspots: Vec<ExploreEntry>,
    },
    External {
        server: String,
        tool: String,
        payload: ContentRef2,
        preview: String,
    },
}

pub fn project_v3_view(artifact: &ToolArtifact) -> V3ToolView {
    match artifact.clone() {
        ToolArtifact::FileRead {
            path,
            content,
            line_count,
        } => V3ToolView::FileRead {
            path,
            content,
            line_count,
        },
        ToolArtifact::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
        } => V3ToolView::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
        },
        ToolArtifact::ImageArtifact {
            source,
            mime,
            image,
        } => V3ToolView::ImageArtifact {
            source,
            mime,
            image,
        },
        ToolArtifact::SearchHits {
            query,
            hits,
            total_matches,
            meta,
        } => V3ToolView::SearchHits {
            query,
            scope_path: meta.scope_path,
            glob: meta.glob,
            context_lines: meta.context_lines,
            files_only: meta.files_only,
            hits,
            total_matches,
            file_count: meta.file_count,
            files_scanned: meta.files_scanned,
            files_searched: meta.files_searched,
            truncated: meta.truncated,
        },
        ToolArtifact::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            line_count,
            output_bytes,
            ..
        } => V3ToolView::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            line_count,
            output_bytes,
        },
        ToolArtifact::SubagentOp {
            op,
            session_id,
            name,
            summary,
            task_text,
        } => V3ToolView::SubagentOp {
            op,
            session_id,
            name,
            summary,
            task_text,
        },
        ToolArtifact::TaskBoardOp {
            op,
            task_id,
            summary,
        } => V3ToolView::TaskBoardOp { op, task_id, summary },
        ToolArtifact::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        } => V3ToolView::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        },
        ToolArtifact::GoalState { status, summary } => V3ToolView::GoalState { status, summary },
        ToolArtifact::TodoSnapshot { items } => V3ToolView::TodoSnapshot { items },
        ToolArtifact::AskCard {
            question_count,
            document_preview,
        } => V3ToolView::AskCard {
            question_count,
            document_preview,
        },
        ToolArtifact::WebDocument { url, content } => V3ToolView::WebDocument { url, content },
        ToolArtifact::SkillListing {
            names,
            resources,
            entries,
        } => V3ToolView::SkillListing {
            names,
            resources,
            entries,
        },
        ToolArtifact::SurfaceAck { surface_id, revision } => {
            V3ToolView::SurfaceAck { surface_id, revision }
        }
        ToolArtifact::McpCatalog { servers } => V3ToolView::McpCatalog { servers },
        ToolArtifact::ControlAck { tool, message } => V3ToolView::ControlAck { tool, message },
        ToolArtifact::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            manifests,
            hotspots,
            model_summary: _,
        } => V3ToolView::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            manifests,
            hotspots,
        },
        ToolArtifact::External {
            server,
            tool,
            payload,
            preview,
            images: _,
        } => V3ToolView::External {
            server,
            tool,
            payload,
            preview,
        },
    }
}
