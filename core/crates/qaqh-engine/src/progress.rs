#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressBlockKind {
    Reasoning,
    Answer,
}

pub struct AssistantProgress<'a> {
    pub turn_id: &'a str,
    pub block_id: &'a str,
    pub kind: ProgressBlockKind,
    pub model: &'a str,
    pub text: &'a str,
}

pub struct ToolInputProgress<'a> {
    pub turn_id: &'a str,
    pub call_id: &'a str,
    pub tool_name: &'a str,
    pub args: &'a str,

    pub lines_added: Option<u32>,
    pub lines_removed: Option<u32>,

    pub target_files: Vec<String>,

    pub description: Option<String>,
    pub target_summary: Option<String>,

    pub args_complete: bool,
}

pub struct RetryingProgress<'a> {
    pub turn_id: &'a str,

    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_secs: u64,
    pub error: &'a str,
}

pub trait ProgressSink: Send + Sync + 'static {
    fn assistant_block(&self, update: AssistantProgress<'_>);
    fn tool_input(&self, update: ToolInputProgress<'_>);

    fn retrying(&self, update: RetryingProgress<'_>);

    fn attempt_finished(&self, turn_id: &str, block_ids: &[String], call_ids: &[String]);

    /// 推送临时流式 A2UI 增量帧（`StreamPatch`），不写 SQLite。
    fn surface_op(&self, _op: qaqh_protocol::a2ui::A2uiSurfaceOp) {}

    /// 流式 `a2ui` 调用中止时回收尚未落库的临时 Surface。
    fn rollback_ephemeral_surface(&self, _surface_id: String) {}
}

#[derive(Clone, Debug)]
pub struct AttemptBlocks {
    pub turn_id: String,
    pub model: String,
    pub reasoning_block_id: String,
    pub answer_block_id: String,
}

impl AttemptBlocks {
    pub fn new(turn_id: &str, model: &str) -> Self {
        Self {
            turn_id: turn_id.to_string(),
            model: model.to_string(),
            reasoning_block_id: format!("block_{}", ulid::Ulid::generate()),
            answer_block_id: format!("block_{}", ulid::Ulid::generate()),
        }
    }

    pub fn all_block_ids(&self) -> Vec<String> {
        vec![
            self.reasoning_block_id.clone(),
            self.answer_block_id.clone(),
        ]
    }
}

#[derive(Clone)]
pub struct ProgressStream {
    pub sink: Arc<dyn ProgressSink>,
    pub blocks: AttemptBlocks,
}
