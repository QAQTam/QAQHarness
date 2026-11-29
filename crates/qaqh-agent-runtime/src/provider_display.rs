//! 流式展示通道的发布节流与工具参数流(v4.10 P5-2 自 provider_job.rs 拆出)。
//! 进度帧只进事件流,不落库;发布间隔见 [`PROGRESS_INTERVAL`]。

use std::collections::HashMap;
use std::time::Instant;


use crate::progress::{AssistantProgress, ProgressBlockKind, ProgressStream, ToolInputProgress};
use crate::provider_job::PROGRESS_INTERVAL;
use qaqh_workspace::arg_estimate::{ArgLineEstimator, RawPatchLineEstimator};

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

/// 累积正文/思考只增不减；按已发布长度切出真增量再发 V3 `AnswerDelta` /
/// `ReasoningDelta`。流末兜底因此不会在工具帧之后重复发一帧——既守住 V3
/// 增量契约（`bus.rs` 与前端均做 `push_str` 追加），又保持正文帧序列连续。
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

/// 工具展示帧落地前，先把已攒的正文/思考全文冲刷到 display。
/// 顺序不变量：同一 attempt 内 answer 的 MessageDelta 连续，工具帧只能排在
/// 其后，不能插在两帧正文之间（前端按到达序把两类帧渲染进不同区域）。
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
    // 没建估算器 = 这个工具没有行数概念：出 null，让客户端画「正在生成参数」
    // 而不是替它编一个 +0 −0。
    let estimate = entry.estimate_lines();
    // V3 `ToolArgumentsDelta.delta` 为真增量片段（`lines_*`/`target_files`/
    // `args_complete` 仍为最新估算快照）；仅切出本次未发布的新尾巴。
    let delta = entry.text.get(entry.published_len..).unwrap_or("").to_string();
    let target_files = entry.target_files();
    display.sink.tool_input(ToolInputProgress {
        turn_id: &display.blocks.turn_id,
        call_id: &entry.call_id,
        tool_name: &entry.name,
        args: &delta,
        lines_added: estimate.map(|estimate| estimate.lines_added),
        lines_removed: estimate.map(|estimate| estimate.lines_removed),
        target_files,
        args_complete: entry.completed,
    });
    entry.published_len = entry.text.len();
}

/// 补齐被节流窗吞掉的参数尾巴。
///
/// [`PROGRESS_INTERVAL`] 的文档早就承诺「Final values are always published
/// regardless of this interval」，但工具参数这条通道此前只在片段到达时按窗发，
/// 模型吐完最后一个调用的收尾几十字符通常不足一个窗 —— 那一帧就永久丢了。
/// 渲染层现在直接从累计前缀解目标文件（前端
/// `tools/presentation.ts` 的 `scanArgsPrefix` / `scanPatchHeaders`），欠这一帧
/// 就等于「将改哪个文件」停在半截上，而 `tool_declared` 要等整条响应结算才发。
/// 按 index 升序补，回放顺序与声明顺序一致。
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

/// 一路在飞的工具参数流：累计原文 + 行差估算器。
///
/// 估算只服务展示（[`crate::progress`] 的旁路面）：永不参与执行、永不授权调用、
/// 也永不进模型上下文，所以任何一步读不出数都只是「这一帧没数」，不影响回合。
pub(crate) struct ToolInputStream {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) text: String,
    /// 参数来自哪条 provider 面：JSON 参数面，还是 codex 原生 freeform 文本面。
    pub(crate) native: bool,
    pub(crate) estimator: Option<Estimator>,
    /// 最后一次发布的累计长度。[`due()`] 的合并窗必然吞掉尾巴，终帧补齐就靠它
    /// 判断「还欠不欠一帧」——不欠就不多发一帧。
    published_len: usize,
    /// 参数是否已经吐完并已抢发过一次：只抢发一次，后续片段回到节流窗。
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
            published_len: 0,
            completed: false,
        }
    }

    /// 声明名换值（首帧起才有名字，或 provider 改写了名字）：估算键跟着换，并
    /// 立刻拿已累计文本重数一遍——读数不许因为改名倒退成 0；正文本身未换代，
    /// 不得清零 `published_len` 以免重复发送已发布的增量前缀。
    pub(crate) fn rebind(&mut self, name: String) {
        self.name = name;
        self.rebuild_estimator();
    }

    fn rebuild_estimator(&mut self) {
        self.estimator = Estimator::new(&self.name, self.native);
        if let Some(estimator) = &mut self.estimator {
            estimator.push_fragment(&self.text);
        }
    }

    pub(crate) fn reseed(&mut self) {
        self.rebuild_estimator();
        // 正文换代（provider 重发不同快照）：长度与"已吐完"都要作废，
        // 否则新正文的补齐会被旧值判成「不欠帧」。
        self.published_len = 0;
        self.completed = false;
    }

    /// 投喂**新到达的片段**：累计串与计数同步前进。
    pub(crate) fn push_fragment(&mut self, fragment: &str) {
        if fragment.is_empty() {
            return;
        }
        if let Some(estimator) = &mut self.estimator {
            estimator.push_fragment(fragment);
        }
        self.text.push_str(fragment);
    }

    /// 吸收一个累计快照：切出新到的尾巴照常喂片段；快照不再是已累计串的前缀
    /// 延伸（provider 换代重发）时整段重来，绝不把两种正文混数成一个读数。
    pub(crate) fn absorb_snapshot(&mut self, snapshot: &str) {
        match snapshot.strip_prefix(self.text.as_str()) {
            Some(suffix) => self.push_fragment(suffix),
            None => {
                self.text = snapshot.to_string();
                self.reseed();
            }
        }
    }

    /// 参数是否**刚刚**吐完。两条 provider 面的闭合条件本来就不是一回事，
    /// 不能都拿「末字符是 `}`」当准：
    /// - JSON 参数面：末字符是 `}` 且整段 parse 得动。先做 O(1) 末字符试探再
    ///   parse，绝不在每个片段上重 parse 一遍——一个 50KB 补丁能吐几百片。
    /// - codex 原生 freeform 面：正文不是 JSON，`*** End Patch` 行就是终态。
    ///
    /// 返回 `true` = 这一帧要抢在节流窗外立刻发（此后回到节流窗，见
    /// [`Self::completed`]）。**永不参与执行与授权**：执行仍等
    /// [`crate::session_loop`] 从终帧 `Done` 取完整参数，这里只提前渲染。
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

    /// 当前累计估算。`None` = 该工具没有行数概念（或估算器还没建起来）。
    pub(crate) fn estimate_lines(&self) -> Option<qaqh_workspace::arg_estimate::ArgLineEstimate> {
        self.estimator
            .as_ref()
            .map(|estimator| estimator.estimate())
    }

    /// 内核认出的目标文件（见 [`qaqh_workspace::arg_estimate::ArgLineEstimator::target_files`]：
    /// 只有补丁类调用出得来）。没有估算器 = 空表，不是「不改文件」。
    /// 在发布时刻读一次 hunk 表，代价与节流窗同频，不随片段增长。
    pub(crate) fn target_files(&self) -> Vec<String> {
        self.estimator
            .as_ref()
            .map(|estimator| estimator.target_files())
            .unwrap_or_default()
    }
}

/// 参数文本有两条完全不同的到达形状，计数规则也完全不同，禁止混为一谈：
/// JSON 参数面按参数键数文本行，codex 原生 freeform 面直接数补丁的 `+`/`-` 行
/// （那段文本不是 JSON，当 JSON 扫必然数错）。
pub(crate) enum Estimator {
    Json(ArgLineEstimator),
    RawPatch(RawPatchLineEstimator),
}

impl Estimator {
    /// 值得估算才建估算器：JSON 面只认三个写工具，原生面上只有 `apply_patch`
    /// 的参数是补丁文本。其余工具（read/grep/exec/…）不建，因此不出行数字段。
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

    fn estimate(&self) -> qaqh_workspace::arg_estimate::ArgLineEstimate {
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
