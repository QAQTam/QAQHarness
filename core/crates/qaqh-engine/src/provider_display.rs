#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::time::Instant;

use crate::progress::{AssistantProgress, ProgressBlockKind, ProgressStream, ToolInputProgress};
use crate::provider_job::PROGRESS_INTERVAL;
use qaqh_tool_fs::arg_estimate::{ArgLineEstimator, ArgPreviewExtractor, RawPatchLineEstimator};

pub(crate) fn due(last: &mut Option<Instant>) -> bool {
    match last {
        Some(at) if at.elapsed() < PROGRESS_INTERVAL => false,
        _ => {
            *last = Some(Instant::now());
            true
        }
    }
}

pub(crate) fn publish_block(display: &ProgressStream, kind: ProgressBlockKind, text: &str) {
    if text.is_empty() {
        return;
    }
    let block_id = match kind {
        ProgressBlockKind::Reasoning => &display.blocks.reasoning_block_id,
        ProgressBlockKind::Answer => &display.blocks.answer_block_id,
    };
    display.sink.assistant_block(AssistantProgress {
        turn_id: &display.blocks.turn_id,
        block_id,
        kind,
        model: &display.blocks.model,
        text,
    });
}

pub(crate) fn publish_text_if_grown(
    display: &ProgressStream,
    kind: ProgressBlockKind,
    text: &str,
    published_len: &mut usize,
) -> bool {
    if text.is_empty() || text.len() <= *published_len {
        return false;
    }
    let delta = &text[*published_len..];
    publish_block(display, kind, delta);
    *published_len = text.len();
    true
}

pub(crate) fn flush_text_before_tool(
    display: &ProgressStream,
    partial_text: &str,
    partial_reasoning: &str,
    published_answer_len: &mut usize,
    published_reasoning_len: &mut usize,
) {
    publish_text_if_grown(
        display,
        ProgressBlockKind::Reasoning,
        partial_reasoning,
        published_reasoning_len,
    );
    publish_text_if_grown(
        display,
        ProgressBlockKind::Answer,
        partial_text,
        published_answer_len,
    );
}

pub(crate) fn publish_tool_input(display: &ProgressStream, entry: &mut ToolInputStream) {

    let estimate = entry.estimate_lines();

    let delta = entry.text.get(entry.published_len..).unwrap_or("").to_string();
    let target_files = entry.target_files();
    let description = entry.description();
    let target_summary = entry.target_summary(&target_files);
    display.sink.tool_input(ToolInputProgress {
        turn_id: &display.blocks.turn_id,
        call_id: &entry.call_id,
        tool_name: &entry.name,
        args: &delta,
        lines_added: estimate.map(|estimate| estimate.lines_added),
        lines_removed: estimate.map(|estimate| estimate.lines_removed),
        target_files,
        description,
        target_summary,
        args_complete: entry.completed,
    });
    entry.published_len = entry.text.len();
}

pub(crate) fn flush_tool_input_tails(
    display: &Option<ProgressStream>,
    tool_args: &mut HashMap<usize, ToolInputStream>,
) {
    let Some(display) = display else {
        return;
    };
    let mut indices = tool_args.keys().copied().collect::<Vec<_>>();
    indices.sort_unstable();
    for index in indices {
        let Some(entry) = tool_args.get_mut(&index) else {
            continue;
        };
        if entry.text.len() > entry.published_len {
            publish_tool_input(display, entry);
        }
    }
}

pub(crate) struct ToolInputStream {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) text: String,

    pub(crate) native: bool,
    pub(crate) estimator: Option<Estimator>,
    preview: Option<ArgPreviewExtractor>,

    published_len: usize,

    pub(crate) completed: bool,
}

impl ToolInputStream {
    pub(crate) fn new(call_id: String, native: bool) -> Self {
        Self {
            call_id,
            name: String::new(),
            text: String::new(),
            native,
            estimator: None,
            preview: (!native).then(|| ArgPreviewExtractor::new("")),
            published_len: 0,
            completed: false,
        }
    }

    pub(crate) fn rebind(&mut self, name: String) {
        self.name = name;
        self.rebuild_estimator();
    }

    fn rebuild_estimator(&mut self) {
        self.estimator = Estimator::new(&self.name, self.native);
        if let Some(estimator) = &mut self.estimator {
            estimator.push_fragment(&self.text);
        }
        self.preview = (!self.native).then(|| {
            let mut preview = ArgPreviewExtractor::new(&self.name);
            preview.push_fragment(&self.text);
            preview
        });
    }

    pub(crate) fn reseed(&mut self) {
        self.rebuild_estimator();

        self.published_len = 0;
        self.completed = false;
    }

    pub(crate) fn push_fragment(&mut self, fragment: &str) {
        if fragment.is_empty() {
            return;
        }
        if let Some(estimator) = &mut self.estimator {
            estimator.push_fragment(fragment);
        }
        if let Some(preview) = &mut self.preview {
            preview.push_fragment(fragment);
        }
        self.text.push_str(fragment);
    }

    pub(crate) fn absorb_snapshot(&mut self, snapshot: &str) {
        match snapshot.strip_prefix(self.text.as_str()) {
            Some(suffix) => self.push_fragment(suffix),
            None => {
                self.text = snapshot.to_string();
                self.reseed();
            }
        }
    }

    pub(crate) fn mark_complete(&mut self) -> bool {
        if self.completed {
            return false;
        }
        let closed = if self.native {
            self.text.contains("*** End Patch")
        } else {
            self.text.ends_with('}')
                && serde_json::from_str::<serde_json::Value>(&self.text).is_ok()
        };
        self.completed = closed;
        closed
    }

    pub(crate) fn estimate_lines(&self) -> Option<qaqh_tool_fs::arg_estimate::ArgLineEstimate> {
        self.estimator
            .as_ref()
            .map(|estimator| estimator.estimate())
    }

    pub(crate) fn target_files(&self) -> Vec<String> {
        self.estimator
            .as_ref()
            .map(|estimator| estimator.target_files())
            .unwrap_or_default()
    }

    pub(crate) fn description(&self) -> Option<String> {
        self.preview.as_ref().and_then(ArgPreviewExtractor::description)
    }

    pub(crate) fn target_summary(&self, target_files: &[String]) -> Option<String> {
        if let Some(preview) = &self.preview {
            return preview.target_summary(target_files);
        }
        qaqh_tool_core::v2::format_target_files_summary(target_files)
    }
}

pub(crate) enum Estimator {
    Json(ArgLineEstimator),
    RawPatch(RawPatchLineEstimator),
}

impl Estimator {

    fn new(tool_name: &str, native: bool) -> Option<Self> {
        if native {
            return (tool_name == "apply_patch")
                .then(|| Self::RawPatch(RawPatchLineEstimator::default()));
        }
        ArgLineEstimator::for_tool(tool_name).map(Self::Json)
    }

    fn push_fragment(&mut self, fragment: &str) {
        match self {
            Self::Json(estimator) => estimator.push_fragment(fragment),
            Self::RawPatch(estimator) => estimator.push_fragment(fragment),
        }
    }

    fn estimate(&self) -> qaqh_tool_fs::arg_estimate::ArgLineEstimate {
        match self {
            Self::Json(estimator) => estimator.estimate(),
            Self::RawPatch(estimator) => estimator.estimate(),
        }
    }

    fn target_files(&self) -> Vec<String> {
        match self {
            Self::Json(estimator) => estimator.target_files(),
            Self::RawPatch(estimator) => estimator.target_files(),
        }
    }
}
