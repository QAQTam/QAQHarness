//! transcript 模型 → 渲染视图模型。
//!
//! 适配层是唯一允许同时看到 `timeline_model` 与渲染 block 类型的地方；
//! renderer 保持纯输入，便于快照和主题矩阵测试。工具的富卡片**直接**由
//! `ToolArtifactView`（`ADR-0046`）投影，不再经第二套 display 层。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::app::timeline_model::{
    Block, CompactionMark, InFlightCompact, LineStats, TimelineModel, ToolCard, Turn,
};
use crate::app::transcript_view::{TimelineBlockKind, TimelineBlockState, TimelineToolState};
use crate::protocol::{ContentRef, ToolArtifactView, ToolFileOp};
use tool::{from_tool, tool_state};

use crate::ui::v2::transcript::{
    BlockId, BlockKind, BlockState, PathOp, TODO_TOOL_NAME, TodoBlock, ToolBlock, ToolHeader,
    ToolState, ToolStreams, TranscriptBlock,
};
pub fn from_turns(turns: &[Turn]) -> Vec<TranscriptBlock> {
    from_turns_with_expanded(turns, &HashSet::new())
}

/// 内容引用 → 纯文本（内联直取、窗口取预览、Blob 只画占位）。
///
/// 渲染层拿不到内容缓存（它只吃投影后的字符串），所以 Blob 一律显示引用头；
/// 正文早已由 `timeline_model` 在取回后回填到 `ToolCard` 的文本槽。
fn content_text(content: &ContentRef) -> String {
    match content {
        ContentRef::Inline { text } => text.clone(),
        ContentRef::Windowed {
            preview,
            start_offset,
            total_bytes,
        } => format!(
            "{preview}\n… [窗口 {start_offset}..+{} / {total_bytes} 字节]",
            preview.len()
        ),
        ContentRef::Blob { hash, len } => {
            let head: String = hash.to_hex().chars().take(12).collect();
            format!("[正文 {head}… · {len} 字节]")
        }
    }
}

pub fn from_turns_with_expanded(
    turns: &[Turn],
    expanded_tools: &HashSet<String>,
) -> Vec<TranscriptBlock> {
    from_turns_with_expanded_blocks(turns, expanded_tools, &HashSet::new())
}

/// 从**整个模型**取块：除回合内容外还要带上无损的窗口外状态（压缩分隔锚）与
/// 正在进行的压缩卡。
///
/// 这是渲染路径的入口：`from_turns_*` 只看 `turns`，看不到
/// `compaction_marks`，用它渲染会静默丢掉「此前已压缩」这条事实。
#[cfg(test)] // 全量参考实现，生产全屏走借用源 + cache miss 物化。
pub fn from_model_with_expanded_blocks(
    model: &TimelineModel,
    expanded_tools: &HashSet<String>,
    expanded_thinking: &HashSet<String>,
) -> Vec<TranscriptBlock> {
    let blocks = from_turns_with_expanded_blocks(&model.turns, expanded_tools, expanded_thinking);
    let blocks = splice_compaction_marks(blocks, &model.turns, &model.compaction_marks);
    append_in_flight_compact(blocks, model.in_flight_compact.as_ref())
}

/// 生产全屏缓存的借用输入：热路径只读取身份、revision 与展开状态。
/// 历史正文/工具输出只在渲染缓存 miss 时才转换为 owned 视图。
pub(crate) enum BlockSource<'a> {
    User(&'a Turn),
    Block {
        turn: &'a Turn,
        block: &'a Block,
        expanded: bool,
    },
    System(TranscriptBlock),
}

#[derive(Clone, Copy)]
pub(crate) enum SourceKind {
    User,
    Assistant,
    Thinking,
    Tool,
    System,
}

impl BlockSource<'_> {
    pub(crate) fn kind(&self) -> SourceKind {
        match self {
            Self::User(_) => SourceKind::User,
            Self::System(_) => SourceKind::System,
            Self::Block { block, .. } => match block.kind {
                TimelineBlockKind::Text => SourceKind::Assistant,
                TimelineBlockKind::Reasoning => SourceKind::Thinking,
                TimelineBlockKind::Tool => SourceKind::Tool,
                TimelineBlockKind::Notice => SourceKind::System,
            },
        }
    }

    /// 系统卡是小且有界的合成显示，不能只按摘要字数缓存（等长改写也必须更新）。
    pub(crate) fn system_text(&self) -> Option<&str> {
        match self {
            Self::System(TranscriptBlock {
                kind: BlockKind::System { text },
                ..
            }) => Some(text),
            _ => None,
        }
    }
    pub(crate) fn turn_id(&self) -> &str {
        match self {
            Self::User(turn) | Self::Block { turn, .. } => &turn.turn_id,
            Self::System(block) => &block.turn_id,
        }
    }

    pub(crate) fn id(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::User(turn) => format!("{}:user", turn.turn_id).into(),
            Self::Block { block, .. } => block.block_id.as_str().into(),
            Self::System(block) => block.id.to_string().into(),
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        match self {
            Self::User(_) => 1,
            Self::Block { block, .. } => block.rev,
            Self::System(block) => block.revision,
        }
    }

    pub(crate) fn state(&self) -> BlockState {
        match self {
            Self::User(_) => BlockState::Sealed,
            Self::Block { turn, block, .. } => block_state(turn.sealed, block),
            Self::System(block) => block.state,
        }
    }

    pub(crate) fn expanded(&self) -> bool {
        matches!(self, Self::Block { expanded: true, .. })
    }

    pub(crate) fn at_ms(&self) -> Option<u64> {
        match self {
            Self::User(turn) => turn.started_at_ms,
            Self::System(block) => block.at_ms,
            _ => None,
        }
    }

    pub(crate) fn materialize(&self) -> TranscriptBlock {
        match self {
            Self::User(turn) => user_block(turn),
            Self::Block {
                turn,
                block,
                expanded,
            } => {
                let mut view =
                    from_block(&turn.turn_id, turn.sealed, block).expect("visible source");
                set_expanded(&mut view, *expanded);
                view
            }
            Self::System(block) => block.clone(),
        }
    }

    pub(crate) fn lookup_key(&self) -> Option<(&str, &str)> {
        let Self::Block {
            turn,
            block,
            expanded,
        } = self
        else {
            return None;
        };
        if block.kind != TimelineBlockKind::Tool {
            return None;
        }
        let tool = block.tool.as_ref()?;
        // 截断由两处权威信号合成：工具自身的输出截断标记（后端策略），与
        // 本地进度缓冲的截断标记（前端展示上限）。
        let truncated = tool.progress_truncated || {
            matches!(
                tool.view.as_ref(),
                Some(ToolArtifactView::ExecOutput { .. })
            ) && tool.output.is_none()
        };
        super::transcript::lookup_group_key(
            &turn.turn_id,
            &tool.name,
            tool_state(tool.state),
            *expanded,
            truncated,
        )
    }
}

pub(crate) fn fullscreen_sources<'a>(
    model: &'a TimelineModel,
    expanded_tools: &HashSet<String>,
    expanded_thinking: &HashSet<String>,
) -> Vec<BlockSource<'a>> {
    let mut sources = Vec::new();
    for turn in &model.turns {
        if !turn.user_text.is_empty() {
            sources.push(BlockSource::User(turn));
        }
        for block in turn.rounds.iter().flat_map(|round| &round.blocks) {
            let state = block_state(turn.sealed, block);
            if !block_visible(block, state) {
                continue;
            }
            let expanded = match block.kind {
                TimelineBlockKind::Tool => expanded_tools.contains(&block.block_id),
                TimelineBlockKind::Reasoning => expanded_thinking.contains(&block.block_id),
                _ => false,
            };
            sources.push(BlockSource::Block {
                turn,
                block,
                expanded,
            });
        }
    }
    // 与 splice_compaction_marks 一致：相同插入位置按原 mark 顺序稳定排列。
    let mut insertions: Vec<_> = model
        .compaction_marks
        .iter()
        .enumerate()
        .map(|(i, mark)| {
            let at = mark
                .after_turn_id
                .as_deref()
                .and_then(|id| sources.iter().rposition(|source| source.turn_id() == id))
                .map_or(0, |index| index + 1);
            (at, i)
        })
        .collect();
    insertions.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    for (at, i) in insertions {
        sources.insert(
            at,
            BlockSource::System(compaction_block(&model.compaction_marks[i])),
        );
    }
    sources.extend(
        append_in_flight_compact(Vec::new(), model.in_flight_compact.as_ref())
            .into_iter()
            .map(BlockSource::System),
    );
    // 必须在压缩锚定位之后过滤，与原全量路径一致；锚可能落在仅含 live reasoning 的回合。
    sources.retain(|source| {
        !matches!(source, BlockSource::Block { block, .. }
        if block.kind == TimelineBlockKind::Reasoning && source.state() == BlockState::Live)
    });
    sources
}

fn set_expanded(block: &mut TranscriptBlock, expanded: bool) {
    match &mut block.kind {
        BlockKind::Tool(tool) => tool.expanded = expanded,
        BlockKind::Thinking {
            expanded: value, ..
        } => *value = expanded,
        _ => {}
    }
}

fn user_block(turn: &Turn) -> TranscriptBlock {
    TranscriptBlock {
        id: BlockId::new(format!("{}:user", turn.turn_id)),
        turn_id: turn.turn_id.clone(),
        revision: 1,
        state: BlockState::Sealed,
        kind: BlockKind::User {
            text: turn.user_text.clone(),
        },
        at_ms: turn.started_at_ms,
    }
}

fn block_state(turn_sealed: bool, block: &Block) -> BlockState {
    if turn_sealed || block.state == TimelineBlockState::Sealed {
        BlockState::Sealed
    } else {
        BlockState::Live
    }
}

fn block_visible(block: &Block, state: BlockState) -> bool {
    match block.kind {
        // RingingV3 不再下发「思考类别」（加密/摘要/抹除）：协议里没有这个字段，
        // 本仓也就没有任何依据把某段思考判成不可展示。空块仍按 B1 丢弃。
        TimelineBlockKind::Reasoning => !(block.text.is_empty() && state == BlockState::Sealed),
        TimelineBlockKind::Tool => block.tool.is_some(),
        _ => true,
    }
}

/// 把「正在压缩上下文」的卡接在 transcript **末尾**（正在发生的事在最下面）。
///
/// 与分隔条同款，用 `BlockKind::System` 承载，不新增块类型。`revision` 取摘要
/// 字数：文本一长块键就变，全屏块缓存（`(block_id, revision)`）才会重画这张卡。
fn append_in_flight_compact(
    mut blocks: Vec<TranscriptBlock>,
    card: Option<&InFlightCompact>,
) -> Vec<TranscriptBlock> {
    let Some(card) = card else {
        return blocks;
    };
    let mut text = format!(
        "正在压缩上下文 · 保留 {}/{} 回合",
        card.turns_keeping, card.turns_total
    );
    let preview = compact_preview(&card.summary);
    if !preview.is_empty() {
        text.push('\n');
        text.push_str(&preview);
    }
    blocks.push(TranscriptBlock {
        id: BlockId::new(format!("compaction:{}:live", card.compact_id)),
        turn_id: String::new(),
        revision: card.summary.chars().count() as u64,
        state: BlockState::Live,
        kind: BlockKind::System { text },
        at_ms: None,
    });
    blocks
}

/// 摘要预览：只取**尾部** `COMPACT_PREVIEW_CHARS` 个字符。
///
/// 流式压缩的新内容总在末尾，头部对「压到哪了」没有信息量；不限高的 live 卡会
/// 把真实对话顶出屏幕，所以这里给死预算。
fn compact_preview(summary: &str) -> String {
    const BUDGET: usize = 220;
    let chars: Vec<char> = summary.chars().collect();
    let tail = chars.len().saturating_sub(BUDGET);
    let mut out = String::with_capacity(chars.len().min(BUDGET) + 1);
    if tail > 0 {
        out.push('…');
    }
    out.extend(&chars[tail..]);
    out
}

/// 把压缩分隔条插进块序列。
///
/// 锚定语义（与 webui W3 同口径）：
/// - 锚点回合仍在窗口里 → 插在该回合**所有块之后**；
/// - 锚点回合已被淘汰（`cap_turns` / 深翻页）或当时还没有回合 → 插在**最前面**。
///
/// 分隔条用 `BlockKind::System` 承载：它本来就是「非对话的系统陈述」，不需要为
/// 一个分隔条再造一种块类型（那会波及命中测试、导出、缓存键三处）。
#[cfg(test)]
pub fn splice_compaction_marks(
    mut blocks: Vec<TranscriptBlock>,
    turns: &[Turn],
    marks: &[CompactionMark],
) -> Vec<TranscriptBlock> {
    if marks.is_empty() {
        return blocks;
    }
    // 每个锚点解析成「插在 blocks 的哪个下标之前」。多个锚点时倒序插入，
    // 保证前面的插入不让后面的下标失效。
    let mut insertions: Vec<(usize, usize)> = Vec::with_capacity(marks.len());
    for (mark_index, mark) in marks.iter().enumerate() {
        let at = match mark.after_turn_id.as_deref() {
            Some(turn_id) => match turns.iter().position(|turn| turn.turn_id == turn_id) {
                // 该回合之后 = 该回合最后一块的下一块。
                Some(turn_pos) => {
                    let last_turn_id = &turns[turn_pos].turn_id;
                    blocks
                        .iter()
                        .rposition(|block| &block.turn_id == last_turn_id)
                        .map_or(0, |index| index + 1)
                }
                // 锚点已被淘汰：顶到最前，分隔条不随锚点消失而消失。
                None => 0,
            },
            None => 0,
        };
        insertions.push((at, mark_index));
    }
    insertions.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    for (at, mark_index) in insertions {
        let at = at.min(blocks.len());
        blocks.insert(at, compaction_block(&marks[mark_index]));
    }
    blocks
}

fn compaction_block(mark: &CompactionMark) -> TranscriptBlock {
    TranscriptBlock {
        id: BlockId::new(format!("compaction:{}", mark.context_revision)),
        turn_id: mark.after_turn_id.clone().unwrap_or_default(),
        revision: mark.context_revision,
        state: BlockState::Sealed,
        kind: BlockKind::System {
            text: "── 此前已压缩 ──".to_string(),
        },
        at_ms: None,
    }
}

pub fn from_turns_with_expanded_blocks(
    turns: &[Turn],
    expanded_tools: &HashSet<String>,
    expanded_thinking: &HashSet<String>,
) -> Vec<TranscriptBlock> {
    let capacity = turns
        .iter()
        .map(|turn| {
            1 + turn
                .rounds
                .iter()
                .map(|round| round.blocks.len())
                .sum::<usize>()
        })
        .sum();
    let mut blocks = Vec::with_capacity(capacity);
    for turn in turns {
        blocks.extend(from_turn(turn));
    }
    for block in &mut blocks {
        match &mut block.kind {
            BlockKind::Tool(tool) => {
                tool.expanded = expanded_tools.contains(&block.id.to_string());
            }
            BlockKind::Thinking { expanded, .. } => {
                *expanded = expanded_thinking.contains(&block.id.to_string());
            }
            _ => {}
        }
    }
    blocks
}

pub fn from_turn(turn: &Turn) -> Vec<TranscriptBlock> {
    let mut blocks = Vec::new();
    if !turn.user_text.is_empty() {
        blocks.push(user_block(turn));
    }
    for round in &turn.rounds {
        for block in &round.blocks {
            if let Some(block) = from_block(&turn.turn_id, turn.sealed, block) {
                blocks.push(block);
            }
        }
    }
    blocks
}

fn from_block(turn_id: &str, turn_sealed: bool, block: &Block) -> Option<TranscriptBlock> {
    let state = block_state(turn_sealed, block);
    if !block_visible(block, state) {
        return None;
    }
    // 工具块带终态墙钟（runtime 盖戳）；其余块缺席保持 None。
    let tool_at_ms = match block.kind {
        TimelineBlockKind::Tool => block.tool.as_ref().and_then(|tool| tool.completed_at_ms),
        _ => None,
    };
    let kind = match block.kind {
        TimelineBlockKind::Reasoning => {
            // 加密思考（`encrypted_content`）与被安全策略抹除的思考是**协议状态**，
            // 不是用户内容：`ReasoningKind::is_displayable()` 明说不该展示。整块丢弃
            // 而不是画个空壳——空壳会让用户以为「模型什么都没想」。
            BlockKind::Thinking {
                text: block.text.clone(),
                duration: None,
                expanded: false,
            }
        }
        TimelineBlockKind::Text => BlockKind::Assistant {
            text: block.text.clone(),
        },
        TimelineBlockKind::Tool => {
            let tool = block.tool.as_ref()?;
            BlockKind::Tool(Box::new(from_tool(tool)))
        }
        TimelineBlockKind::Notice => BlockKind::System {
            text: block.text.clone(),
        },
    };
    Some(TranscriptBlock {
        id: BlockId::new(block.block_id.clone()),
        turn_id: turn_id.to_string(),
        revision: block.rev,
        state,
        kind,
        at_ms: tool_at_ms,
    })
}

/// `todo_write` 的清单解析；其余工具恒为 `None`。
///
/// 参数取自 `TimelineTool.args_json`（"Original structured arguments as supplied
/// by the tool producer"）：服务端输出里**没有**清单，只有
/// `replaced`/`total`/`assigned`/`current_id` 这几个记账字段，所以清单必须从入参取。
fn todo_block(name: &str, args_json: Option<&str>) -> Option<TodoBlock> {
    if name != TODO_TOOL_NAME {
        return None;
    }
    TodoBlock::parse(args_json?)
}

/// 当前生效的待办清单 = timeline 里最后一次成功的 `todo_write` 入参，
/// **再按时间顺序折叠其后所有成功的 `todo_update` delta**。
///
/// 与 bugent `currentTodoList` 同思路：只认**成功**的调用——被拒的清单不能当成
/// 生效的（实测 `items[0] references unknown id T1` 那次就是硬失败，参数本身还
/// 能解析，只有状态能区分）。`todo_write` 是整表替换，所以最后一次成功的入参
/// 就是全量；`todo_update` 是单条 delta（`{id, status, evidence?}`），必须叠上去
/// ——B1：渲染侧曾只认 `todo_write` 精确名，模型逐条推进状态时面板纹丝不动。
///
/// 走**前向**扫而不是倒扫，是为了补标题：入参里 `title` 省略时后端沿用同 id 的
/// 旧标题，而最后一次入参里看不到那个旧标题——必须带着 id→标题的历史往前走。
/// 代价是丢掉倒扫的提前退出，但每帧只按 timeline 版本算一次（见
/// `FullscreenView::sync_todo`），与 transcript 缓存同阶。
pub fn current_todo(model: &TimelineModel) -> Option<TodoBlock> {
    let mut titles: HashMap<String, String> = HashMap::new();
    let mut current: Option<TodoBlock> = None;
    for turn in &model.turns {
        for round in &turn.rounds {
            for block in &round.blocks {
                let Some(tool) = block.tool.as_ref() else {
                    continue;
                };
                if !crate::ui::v2::transcript::is_todo_tool(&tool.name)
                    || tool_state(tool.state) != ToolState::Success
                {
                    continue;
                }
                if tool.name == "todo_list" {
                    // 只读工具：不改变清单状态。
                    continue;
                }
                if tool.name == "todo_update" {
                    // B1：delta 折叠。还没有基线（write 未成功落地）时无处可叠，
                    // 忽略；id 不在当前清单也不在历史标题里 = 乱序/悬空 delta，
                    // 同样忽略——宁可少改也不错改。
                    let Some(todo) = current.as_mut() else {
                        continue;
                    };
                    let Some((id, status, evidence)) =
                        TodoBlock::parse_update(tool.args_json.as_deref().unwrap_or_default())
                    else {
                        continue;
                    };
                    let known = todo
                        .items
                        .iter()
                        .any(|item| item.id.as_deref() == Some(&id))
                        || titles.contains_key(&id);
                    if known {
                        todo.apply_update(&id, status, evidence);
                    }
                    continue;
                }
                let Some(mut todo) = todo_block(&tool.name, tool.args_json.as_deref()) else {
                    continue;
                };
                // 入参省略 `id` 的条目由服务端按顺序分配，成功回执里的 `assigned`
                // 就是那份编号——不读回执的话，本轮**新建**的条目在后续轮次里
                // 永远认不出自己的 id，继承必然落空。
                //
                // 数量对不上说明这次混进了「未知 id 被重编」（后端把它们也塞进
                // `assigned`），一一对应不再成立：那就不记这次，宁可少继承也
                // 不错继承。
                let assigned = assigned_ids(tool);
                let anonymous = todo.items.iter().filter(|item| item.id.is_none()).count();
                let resolvable = assigned.len() == anonymous;
                let mut pending = assigned.iter();
                for item in &mut todo.items {
                    let id = match item.id.clone() {
                        Some(id) => Some(id),
                        None if resolvable => pending.next().cloned(),
                        None => None,
                    };
                    let Some(id) = id else {
                        continue;
                    };
                    // 回写的 id 必须落回条目本身：`todo_update` delta 靠 id 找
                    // 条目（`apply_update`），只记进 titles 表的话，匿名条目
                    // 永远认不出后续 delta 是自己的（B1 折叠链上的隐坑）。
                    item.id = Some(id.clone());
                    if item.title.is_empty() {
                        if let Some(title) = titles.get(&id) {
                            item.title = title.clone();
                        }
                    } else {
                        titles.insert(id, item.title.clone());
                    }
                }
                current = Some(todo);
            }
        }
    }
    current
}

/// 成功回执里的 `assigned`：本轮新分配的 ID，按条目顺序排列。
///
/// 拿不到（老会话没落 `output`、回放、回执被截断）就返回空——调用方据此放弃
/// 这一轮的 id 映射，不会误配。
fn assigned_ids(tool: &ToolCard) -> Vec<String> {
    let Some(output) = tool.output.as_deref() else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output) else {
        return Vec::new();
    };
    value
        .get("assigned")
        .and_then(serde_json::Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

mod tool;

#[cfg(test)]
mod tests;
