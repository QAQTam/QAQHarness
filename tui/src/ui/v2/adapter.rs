//! transcript 模型 → 渲染视图模型。
//!
//! 适配层是唯一允许同时看到 `timeline_model` 与渲染 block 类型的地方；
//! renderer 保持纯输入，便于快照和主题矩阵测试。工具的富卡片**直接**由
//! `ToolArtifactView`（`ADR-0046`）投影，不再经第二套 display 层。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::protocol::{ContentRef, ToolArtifactView, ToolFileOp};
use crate::app::transcript_view::{
    TimelineBlockKind, TimelineBlockState, TimelineToolState,
};
use crate::app::timeline_model::{
    Block, CompactionMark, InFlightCompact, LineStats, TimelineModel, ToolCard, Turn,
};
use crate::ui::v2::transcript::{
    BlockId, BlockKind, BlockState, TODO_TOOL_NAME, TodoBlock, ToolBlock, ToolHeader, ToolState,
    PathOp, ToolStreams, TranscriptBlock,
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
        } => format!("{preview}\n… [窗口 {start_offset}..+{} / {total_bytes} 字节]", preview.len()),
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

fn from_tool(tool: &ToolCard) -> ToolBlock {
    // 富卡片的**唯一**事实源是后端的结构化产出视图（`ADR-0046`）：本仓不再
    // 维护第二套「display header/body」投影，也就没有「两层投影各自漂移」这条路。
    let artifact = tool.view.as_ref();
    let header = artifact_header(artifact, tool);
    let body = artifact_body(artifact, tool);

    let typed_has_content = body.has_content();
    let (raw_output, streams) = if typed_has_content {
        (body.output.clone(), body.streams.clone())
    } else {
        (non_empty(tool.output.as_deref().unwrap_or_default()), None)
    };
    // 退出码优先级：结构化视图 → 顶层槽。同一事实的两个投影，取先到者。
    let exit_code = body.exit_code.or(tool.exit_code);
    let truncated = body.truncated || tool.progress_truncated;
    let output = raw_output.map(|text| normalize_cr(&text));
    let streams = streams.map(|streams| ToolStreams {
        stdout: normalize_cr(&streams.stdout),
        stderr: normalize_cr(&streams.stderr),
    });
    let diff = body
        .diff
        .or_else(|| tool.diff.clone().filter(|diff| !diff.is_empty()))
        .map(|diff| normalize_cr(&diff));
    // 进度的 `\r` 覆盖折叠放宽到所有工具：bash 家族在 ToolCard 已归一（幂等），
    // 其余工具（MCP / 自定义）在此处得到同样的终屏语义。
    let progress = (!tool.progress.is_empty()).then(|| normalize_cr(&tool.progress));

    let state = tool_state(tool.state);
    let summary = if header.is_some() {
        // 头部已有命令/路径真相字段：摘要会与头部、状态行三处重复——结论收敛到
        // 状态行，头部只说「做了什么」。
        None
    } else {
        tool.summary.clone().filter(|summary| !summary.is_empty())
    };

    // 失败标签的证据判断用**解析后的正文**：正文非空 → 状态行只放分类 code，
    // 理由留给正文，不重复。
    let has_terminal_body = diff.is_some()
        || streams.is_some()
        || output.as_deref().is_some_and(|out| !out.trim().is_empty());

    // 行差数字（渲染唯一出口）：结构化视图的权威值优先；运行中退到参数流式估算。
    let line_stats = body
        .line_stats
        .filter(|(add, del)| *add > 0 || *del > 0)
        .map(|(add, del)| LineStats {
            add,
            del,
            estimating: false,
        })
        .or_else(|| {
            tool.stream_estimate.map(|estimate| LineStats {
                add: estimate.add,
                del: estimate.del,
                estimating: true,
            })
        });

    let mut block = ToolBlock {
        name: tool.name.clone(),
        summary,
        todo: todo_block(&tool.name, tool.args_json.as_deref()),
        state,
        output,
        diff,
        progress,
        failure: failure_label(tool, state, exit_code, has_terminal_body),
        duration: tool
            .metrics
            .map(|metrics| Duration::from_millis(metrics.elapsed_ms))
            .filter(|duration| !duration.is_zero()),
        bytes: tool
            .metrics
            .map(|metrics| metrics.output_bytes)
            .filter(|bytes| *bytes > 0)
            .or_else(|| (tool.progress_bytes_total > 0).then_some(tool.progress_bytes_total)),
        expanded: false,
        header,
        streams,
        exit_code,
        truncated,
        line_stats,
        outcome: artifact_outcome(artifact),
    };
    // ADR-0087：运行中且 exec 支撑的卡收敛为**单行指针**——输出的唯一出口是
    // 底部尾窗面板，卡内再画 progress/output 就是同一份输出两处渲染。终态卡
    // 不受影响（上面各槽照常赋值）。
    if state == ToolState::Running && tool.exec_session_id.is_some() {
        block.output = None;
        block.progress = None;
        block.streams = None;
        block.diff = None;
        block.line_stats = None;
        block.bytes = None;
        block.todo = None;
    }
    block
}

/// 结构化产出视图 → 卡片头部（文件路径 / shell 命令 / 检索词 / 其它标签）。
///
/// `Path` 的 `op` **必须保留**：它是文件改动族动词的唯一事实源（新建/改写/
/// 补丁/删除/预览语义各异，折并成一种说法就是产品说谎）。
fn artifact_header(artifact: Option<&ToolArtifactView>, tool: &ToolCard) -> Option<ToolHeader> {
    let artifact = artifact?;
    match artifact {
        ToolArtifactView::FileRead { path, .. } => Some(ToolHeader::Path {
            path: path.clone(),
            op: PathOp::Read,
        }),
        ToolArtifactView::FileMutation { path, op, .. } => Some(ToolHeader::Path {
            path: path.clone(),
            op: match op {
                ToolFileOp::Created => PathOp::Write,
                ToolFileOp::Updated => PathOp::Edit,
                ToolFileOp::Patched => PathOp::Patch,
                ToolFileOp::Deleted => PathOp::Delete,
                ToolFileOp::RangeCopy => PathOp::Edit,
            },
        }),
        ToolArtifactView::ExecOutput { yielded, .. } => Some(ToolHeader::Shell {
            command: tool
                .summary
                .clone()
                .filter(|summary| !summary.is_empty())
                .unwrap_or_else(|| {
                    if *yielded {
                        format!("{}（已交还控制权）", tool.name)
                    } else {
                        tool.name.clone()
                    }
                }),
        }),
        ToolArtifactView::SearchHits {
            query,
            scope_path,
            glob,
            ..
        } => {
            let scope = match (
                scope_path.as_deref().filter(|s| !s.is_empty()),
                glob.as_deref().filter(|s| !s.is_empty()),
            ) {
                (Some(path), Some(pattern)) => Some(format!("{path} ({pattern})")),
                (Some(path), None) => Some(path.to_owned()),
                (None, Some(pattern)) => Some(pattern.to_owned()),
                (None, None) => None,
            };
            Some(ToolHeader::Query {
                query: query.clone(),
                scope,
            })
        }
        ToolArtifactView::WebDocument { url, .. } => Some(ToolHeader::Other {
            label: url.clone(),
        }),
        ToolArtifactView::SubagentOp { op, name, session_id, .. } => Some(ToolHeader::Other {
            label: match name {
                Some(name) => format!("{op:?} {name} · {session_id}"),
                None => format!("{op:?} · {session_id}"),
            },
        }),
        ToolArtifactView::TaskBoardOp { task_id, .. } => Some(ToolHeader::Other {
            label: format!("task {task_id}"),
        }),
        ToolArtifactView::WorktreeOp {
            worktree_id, branch, ..
        } => Some(ToolHeader::Other {
            label: match (branch, worktree_id) {
                (Some(branch), Some(id)) => format!("worktree {id} · {branch}"),
                (Some(branch), None) => format!("worktree {branch}"),
                (None, Some(id)) => format!("worktree {id}"),
                (None, None) => "worktree".to_string(),
            },
        }),
        ToolArtifactView::ImageArtifact { source, mime, .. } => Some(ToolHeader::Other {
            label: format!("{source} · {mime}"),
        }),
        ToolArtifactView::GoalState { status, .. } => Some(ToolHeader::Other {
            label: format!("goal · {status}"),
        }),
        ToolArtifactView::TodoSnapshot { items } => Some(ToolHeader::Other {
            label: format!("todo · {} 项", items.len()),
        }),
        ToolArtifactView::AskCard {
            question_count, ..
        } => Some(ToolHeader::Other {
            label: format!("ask · {question_count} 题"),
        }),
        ToolArtifactView::SkillListing { names, .. } => Some(ToolHeader::Other {
            label: format!("skills · {}", names.len()),
        }),
        ToolArtifactView::SurfaceAck { surface_id, .. } => Some(ToolHeader::Other {
            label: format!("surface {surface_id}"),
        }),
        ToolArtifactView::McpCatalog { servers } => Some(ToolHeader::Other {
            label: format!("mcp · {} 服务", servers.len()),
        }),
        ToolArtifactView::ControlAck { tool, .. } => Some(ToolHeader::Other {
            label: tool.clone(),
        }),
        ToolArtifactView::ExploreMap { root, query, .. } => {
            let label = match query.as_deref().filter(|q| !q.is_empty()) {
                Some(q) => format!("explore {root} · {q}"),
                None => format!("explore {root}"),
            };
            Some(ToolHeader::Other { label })
        }
        ToolArtifactView::External { server, tool, .. } => Some(ToolHeader::Other {
            label: format!("{server}/{tool}"),
        }),
    }
}

/// 结构化产出视图 → 结论徽标（折叠态先扫的「产出了什么」）。
///
/// 只投影后端已给的权威计数，不数正文、不拼凑：read 的行数、search 的命中总数
/// （截断时附带可见条数）。这些事实从前被拼进正文首/末行——会被 3 行预览截掉、
/// 还要逐字去重特殊处理；现在收敛到头部徽标，正文只留纯证据。未知计数（如
/// read 无 `line_count`）返回 `None`，绝不编一个数字（fail-closed）。
fn artifact_outcome(artifact: Option<&ToolArtifactView>) -> Option<String> {
    match artifact? {
        ToolArtifactView::FileRead {
            line_count: Some(lines),
            ..
        } => Some(format!("{lines} 行")),
        ToolArtifactView::SearchHits {
            hits,
            total_matches,
            file_count,
            files_scanned,
            files_searched,
            truncated,
            ..
        } => {
            let total = total_matches.unwrap_or(hits.len() as u64);
            let mut badge = if total > hits.len() as u64 {
                format!("{total} 处命中 · 显示前 {} 条", hits.len())
            } else {
                format!("{total} 处命中")
            };
            if let Some(files) = file_count {
                badge.push_str(&format!(" · {files} 文件"));
            }
            if *truncated {
                badge.push_str(" · 截断");
            }
            if total == 0 {
                if let (Some(scanned), Some(searched)) = (files_scanned, files_searched) {
                    if *scanned == 0 {
                        badge.push_str(" · 未扫描到文件");
                    } else if *searched == 0 {
                        badge.push_str(&format!(" · 0/{scanned} 文件匹配过滤"));
                    }
                }
            }
            Some(badge)
        }
        ToolArtifactView::ExecOutput {
            line_count,
            output_bytes,
            ..
        } => {
            let mut parts = Vec::new();
            if let Some(lines) = line_count {
                parts.push(format!("{lines} 行"));
            }
            if let Some(bytes) = output_bytes {
                parts.push(format!("{bytes} B"));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        ToolArtifactView::ExploreMap {
            files_scanned,
            files_parsed,
            truncated,
            ..
        } => {
            let suffix = if *truncated { " · 截断" } else { "" };
            Some(format!("{files_scanned} 文件 · {files_parsed} 解析{suffix}"))
        }
        _ => None,
    }
}

/// 结构化产出视图 → 卡片正文（输出/分离流/diff/退出码/行差）。
#[derive(Clone, Default)]
struct ArtifactBody {
    output: Option<String>,
    streams: Option<ToolStreams>,
    diff: Option<String>,
    exit_code: Option<i32>,
    truncated: bool,
    line_stats: Option<(u32, u32)>,
}

impl ArtifactBody {
    fn has_content(&self) -> bool {
        self.diff.is_some()
            || self.streams.is_some()
            || self
                .output
                .as_deref()
                .is_some_and(|output| !output.is_empty())
    }
}

fn artifact_body(artifact: Option<&ToolArtifactView>, _tool: &ToolCard) -> ArtifactBody {
    let Some(artifact) = artifact else {
        return ArtifactBody::default();
    };
    match artifact {
        ToolArtifactView::FileRead { content, .. } => ArtifactBody {
            output: Some(content_text(content)),
            ..ArtifactBody::default()
        },
        ToolArtifactView::FileMutation {
            diff,
            lines_added,
            lines_removed,
            ..
        } => ArtifactBody {
            diff: Some(content_text(diff)),
            line_stats: Some((
                u32::try_from(*lines_added).unwrap_or(u32::MAX),
                u32::try_from(*lines_removed).unwrap_or(u32::MAX),
            )),
            ..ArtifactBody::default()
        },
        ToolArtifactView::ExecOutput {
            exit_code, output, ..
        } => ArtifactBody {
            output: Some(content_text(output)),
            exit_code: *exit_code,
            ..ArtifactBody::default()
        },
        ToolArtifactView::SearchHits { hits, .. } => {
            let mut text = String::new();
            for hit in hits {
                match hit.line {
                    Some(line) => text.push_str(&format!("{}:{line}  {}\n", hit.path, hit.excerpt)),
                    None => text.push_str(&format!("{}  {}\n", hit.path, hit.excerpt)),
                }
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::WebDocument { content, .. } => ArtifactBody {
            output: Some(content_text(content)),
            ..ArtifactBody::default()
        },
        ToolArtifactView::External { preview, payload, .. } => ArtifactBody {
            output: Some(if preview.is_empty() {
                content_text(payload)
            } else {
                preview.clone()
            }),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SubagentOp {
            summary, task_text, ..
        } => {
            let mut text = summary.clone();
            if let Some(task) = task_text
                && !task.is_empty()
            {
                text.push_str("\n");
                text.push_str(task);
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::ExploreMap {
            languages,
            manifests,
            hotspots,
            ..
        } => {
            let mut text = String::new();
            if !languages.is_empty() {
                let langs = languages
                    .iter()
                    .map(|l| format!("{}:{}", l.label, l.count))
                    .collect::<Vec<_>>()
                    .join(" ");
                text.push_str(&format!("langs: {langs}\n"));
            }
            for entry in manifests.iter().take(6) {
                text.push_str(&format!("manifest {} — {}\n", entry.path, entry.summary));
            }
            for entry in hotspots.iter().take(10) {
                let refs = if entry.refs > 0 {
                    format!(" refs={}", entry.refs)
                } else {
                    String::new()
                };
                text.push_str(&format!(
                    "{} ({}L{refs})\n",
                    entry.path, entry.lines
                ));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::TaskBoardOp { summary, .. }
        | ToolArtifactView::WorktreeOp { summary, .. }
        | ToolArtifactView::GoalState { summary, .. }
        | ToolArtifactView::ControlAck {
            message: summary, ..
        } => ArtifactBody {
            output: non_empty(summary),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SurfaceAck { surface_id, revision } => ArtifactBody {
            output: non_empty(&format!("surface {surface_id} rev {revision}")),
            ..ArtifactBody::default()
        },
        ToolArtifactView::TodoSnapshot { items } => {
            let mut text = String::new();
            for item in items {
                text.push_str(&format!(
                    "[{:?}] {} {}\n",
                    item.status, item.id, item.title
                ));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::AskCard {
            document_preview, ..
        } => ArtifactBody {
            output: non_empty(document_preview),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SkillListing {
            names,
            resources,
            entries,
        } => {
            let text = format!(
                "技能：{}\n资源：{}\n条目：{}",
                names.join(", "),
                resources.join(", "),
                entries.join(", ")
            );
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::McpCatalog { servers } => {
            let mut text = String::new();
            for server in servers {
                text.push_str(&format!("{} · {} 个工具\n", server.server, server.tools.len()));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::ImageArtifact { image, .. } => ArtifactBody {
            output: Some(content_text(image)),
            ..ArtifactBody::default()
        },
    }
}

/// 失败标签的状态行上界：状态行只放「为什么失败」的一句话，整段证据在
/// 正文——超界就不再是摘要，是复制。
const FAILURE_LABEL_MAX_CHARS: usize = 80;

/// 失败标签（状态行）：分工是**状态行说分类（结果如何）、正文说证据**，
/// 两者不互相复制。
///
/// 优先级：非零退出码 → `exit N`；正文（output/diff）已有证据 → 裸 code
/// （理由就在正文里，拼进标签必是重复）；正文缺席时理由没有别的落点，
/// 状态行承担 `code: 首行理由`（单行有界，不让多行文本挤进单行 Span）。
fn failure_label(
    tool: &ToolCard,
    state: ToolState,
    exit_code: Option<i32>,
    body_has_evidence: bool,
) -> Option<String> {
    if state != ToolState::Failed {
        return None;
    }
    if let Some(code) = exit_code.filter(|code| *code != 0) {
        return Some(format!("exit {code}"));
    }
    let failure = tool.failure.as_ref()?;
    let code = {
        let code = failure.code.trim();
        if code.is_empty() {
            "tool_execution_failed"
        } else {
            code
        }
    };
    if body_has_evidence {
        return Some(code.to_owned());
    }
    let message = first_line_bounded(&failure.message, FAILURE_LABEL_MAX_CHARS);
    if message.is_empty() || message.eq_ignore_ascii_case(code) {
        return Some(code.to_owned());
    }
    Some(format!("{code}: {message}"))
}

/// 首个非空行压平为单行并按字符数有界（UTF-8 边界安全）。与后端
/// `qaqh_domain::timeline::one_line_bounded` 同语义，是旧数据回放的防御副本
/// （新数据在后端已收敛，此函数只在 TUI 侧兜底）。
fn first_line_bounded(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .map(|ch| if ch == '\r' || ch == '\t' { ' ' } else { ch })
        .collect::<String>();
    let trimmed = line.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut bounded: String = trimmed.chars().take(max_chars).collect();
    bounded.push('…');
    bounded
}

/// 终屏归一（与后端 exec display 的 `normalize_carriage_returns` 同语义）：
/// CRLF → LF；行内 `\r` 覆盖只留最后一个非空段（apt/spinner 进度行）；
/// 纯 `\r` 行丢弃。对已归一的文本幂等。
fn normalize_cr(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut lines: Vec<&str> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(segment) = line.rsplit('\r').find(|segment| !segment.is_empty()) {
            lines.push(segment);
        } else if !line.contains('\r') {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

const fn tool_state(state: TimelineToolState) -> ToolState {
    match state {
        TimelineToolState::Prepared => ToolState::Prepared,
        TimelineToolState::Running => ToolState::Running,
        TimelineToolState::Succeeded => ToolState::Success,
        TimelineToolState::Failed => ToolState::Failed,
        TimelineToolState::Cancelled => ToolState::Cancelled,
        TimelineToolState::Backgrounded => ToolState::Backgrounded,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SessionEvent;
    use crate::app::timeline_model::TimelineModel;
    use crate::app::v3_fixtures as fx;

    fn model_with_tool(view: crate::protocol::ToolArtifactView, name: &str) -> TimelineModel {
        model_with_tool_status(view, name, crate::protocol::ToolCallStatus::Succeeded)
    }

    fn model_with_tool_status(
        view: crate::protocol::ToolArtifactView,
        name: &str,
        status: crate::protocol::ToolCallStatus,
    ) -> TimelineModel {
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
        snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
        let mut call = fx::tool_view("c1", "t1", name, status);
        call.view = Some(view);
        snapshot.tool_calls = vec![call];
        model.replace_from_snapshot(&snapshot, &HashMap::new());
        model
    }

    fn tool_of(model: &TimelineModel) -> ToolBlock {
        let blocks = from_turns(&model.turns);
        blocks
            .into_iter()
            .find_map(|block| match block.kind {
                BlockKind::Tool(tool) => Some(*tool),
                _ => None,
            })
            .expect("工具卡必须被渲染")
    }

    /// **用户消息单投影**：权威 User 块只经 `turn.user_text` 画一次「❯」行；
    /// 若 User 块还落进 `round.blocks` 被投影成 Assistant 文本，同一段用户
    /// 输入就会在消息区出现两条。反证：恢复 `upsert_block_view` 对 User 块
    /// 的落盘（或 `Block::from_view` 放行 User），本测试变红。
    #[test]
    fn user_message_projects_exactly_once() {
        let mut model = TimelineModel::default();
        let cache = HashMap::new();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(fx::user_block("b0", "t1", 1, "跑一下测试")),
            },
            &cache,
        );
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(fx::answer_block("b1", "t1", 2, "好的")),
            },
            &cache,
        );
        let blocks = from_turns(&model.turns);
        let user_lines = blocks
            .iter()
            .filter(|block| matches!(block.kind, BlockKind::User { .. }))
            .count();
        assert_eq!(user_lines, 1, "用户行只能有一条");
        let dupes = blocks
            .iter()
            .filter(|block| match &block.kind {
                BlockKind::Assistant { text } => text == "跑一下测试",
                _ => false,
            })
            .count();
        assert_eq!(dupes, 0, "用户输入不得再以 Assistant 文本投影一次");
    }

    /// **运行中 exec 工具卡指针化**（ADR-0087）：运行中且 exec 支撑的卡收敛为
    /// 单行指针（正文唯一出口是底部尾窗面板），终态卡照常渲染输出正文。
    /// 反证：去掉 `from_tool` 的 live-exec 折叠分支，第一条断言变红。
    #[test]
    fn running_exec_card_collapses_to_pointer_line() {
        let theme = crate::theme::Theme::resolve(
            crate::theme::ThemeKind::QaqhNight,
            crate::theme::ColorSupport::TrueColor,
        );
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
        snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
        let mut running = fx::tool_view("c1", "t1", "bash", crate::protocol::ToolCallStatus::Running);
        running.exec_session_id = Some(crate::protocol::ExecSessionId::new("e1").expect("exec id"));
        running.description = Some("跑全量测试".into());
        running.output = Some(crate::protocol::ContentRef::Inline {
            text: "compiling foo\ncompiling bar".into(),
        });
        snapshot.tool_calls = vec![running];
        model.replace_from_snapshot(&snapshot, &HashMap::new());

        let blocks = from_turns(&model.turns);
        let tool = blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Tool(tool) => Some(tool.as_ref()),
                _ => None,
            })
            .expect("工具卡必须被渲染");
        assert_eq!(tool.state, ToolState::Running);
        let lines = super::super::transcript::render_block(blocks.first().unwrap(), 60, &theme);
        assert_eq!(lines.len(), 1, "运行中 exec 卡必须收敛为单行指针");
        let rendered = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<String>();
        assert!(rendered.contains("跑全量测试"), "指针卡保留意图摘要");

        // 终态回归：同一调用转成功后正文照常渲染（不得被折叠误伤）。
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
        snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
        let mut done = fx::tool_view("c1", "t1", "bash", crate::protocol::ToolCallStatus::Succeeded);
        done.exec_session_id = Some(crate::protocol::ExecSessionId::new("e1").expect("exec id"));
        done.description = Some("跑全量测试".into());
        done.output = Some(crate::protocol::ContentRef::Inline {
            text: "test result: ok".into(),
        });
        snapshot.tool_calls = vec![done];
        model.replace_from_snapshot(&snapshot, &HashMap::new());
        let blocks = from_turns(&model.turns);
        let lines = super::super::transcript::render_block(blocks.first().unwrap(), 60, &theme);
        assert!(
            lines.len() > 1,
            "终态卡必须保留输出正文，不受指针化影响"
        );
    }

    /// **文件改动族**：路径与动词来自 `FileMutation.op`，行数来自权威增量。
    #[test]
    fn file_mutation_renders_path_op_and_lines() {
        let model = model_with_tool(
            crate::protocol::ToolArtifactView::FileMutation {
                path: "src/main.rs".into(),
                op: crate::protocol::ToolFileOp::Patched,
                lines_added: 7,
                lines_removed: 2,
                diff: crate::protocol::ContentRef::Inline {
                    text: "@@ -1 +1 @@\n-a\n+b".into(),
                },
            },
            "apply_patch",
        );
        let tool = tool_of(&model);
        match tool.header.as_ref().expect("文件改动必须有头部") {
            ToolHeader::Path { path, op } => {
                assert_eq!(path, "src/main.rs");
                assert_eq!(*op, PathOp::Patch);
            }
            other => panic!("头部应为 Path：{other:?}"),
        }
        let stats = tool.line_stats.expect("权威行差必须上屏");
        assert_eq!((stats.add, stats.del, stats.estimating), (7, 2, false));
        assert!(tool.diff.as_deref().is_some_and(|diff| diff.contains("+b")));
    }

    /// **执行输出**：退出码进状态行，输出进正文。
    #[test]
    fn exec_output_renders_exit_code_and_body() {
        let model = model_with_tool(
            crate::protocol::ToolArtifactView::ExecOutput {
                exit_code: Some(3),
                output: crate::protocol::ContentRef::Inline {
                    text: "boom".into(),
                },
                exec_session_id: None,
                yielded: false,
                line_count: Some(1),
                output_bytes: Some(4),
            },
            "bash",
        );
        let tool = tool_of(&model);
        assert_eq!(tool.exit_code, Some(3));
        assert_eq!(tool.output.as_deref(), Some("boom"));
        assert_eq!(tool.outcome.as_deref(), Some("1 行 · 4 B"));
        assert!(matches!(tool.header, Some(ToolHeader::Shell { .. })));
    }

    /// **失败退出码**：非零退出码进状态行（不是塞进正文里让人找）。
    #[test]
    fn failed_exec_labels_exit_code() {
        let model = model_with_tool_status(
            crate::protocol::ToolArtifactView::ExecOutput {
                exit_code: Some(3),
                output: crate::protocol::ContentRef::Inline {
                    text: "boom".into(),
                },
                exec_session_id: None,
                yielded: false,
                line_count: Some(1),
                output_bytes: Some(4),
            },
            "bash",
            crate::protocol::ToolCallStatus::Failed,
        );
        let tool = tool_of(&model);
        assert_eq!(tool.failure.as_deref(), Some("exit 3"));
    }

    /// **检索命中**：查询词进头部，命中列表进正文（不解析 JSON）。
    #[test]
    fn search_hits_render_query_and_lines() {
        let model = model_with_tool(
            crate::protocol::ToolArtifactView::SearchHits {
                query: "fn main".into(),
                scope_path: Some("src/".into()),
                glob: Some("*.rs".into()),
                context_lines: None,
                files_only: false,
                hits: vec![crate::protocol::ToolSearchHitView {
                    path: "src/main.rs".into(),
                    line: Some(12),
                    excerpt: "fn main() {".into(),
                }],
                total_matches: Some(9),
                file_count: None,
                files_scanned: Some(10),
                files_searched: Some(5),
                truncated: true,
            },
            "grep",
        );
        let tool = tool_of(&model);
        match tool.header.as_ref().expect("检索必须有头部") {
            ToolHeader::Query { query, scope } => {
                assert_eq!(query, "fn main");
                assert_eq!(scope.as_deref(), Some("src/ (*.rs)"));
            }
            other => panic!("头部应为 Query：{other:?}"),
        }
        let body = tool.output.as_deref().unwrap_or_default();
        assert!(body.contains("src/main.rs:12"), "{body}");
        assert!(!body.contains("处命中"), "摘要不得混进正文：{body}");
        assert_eq!(
            tool.outcome.as_deref(),
            Some("9 处命中 · 显示前 1 条 · 截断"),
            "截断结论必须进徽标且可见"
        );
    }

    /// **文件读取**：行数进结论徽标，正文是纯内容（不再拼「N 行」首行）。
    ///
    /// 反证：把 `artifact_body` 的 FileRead 改回拼首行，`output` 断言变红；
    /// 把 `artifact_outcome` 的 FileRead 臂删掉，`outcome` 断言变红。
    #[test]
    fn file_read_outcome_carries_line_count_not_body() {
        let model = model_with_tool(
            crate::protocol::ToolArtifactView::FileRead {
                path: "src/lib.rs".into(),
                content: crate::protocol::ContentRef::Inline {
                    text: "L1\nL2\nL3".into(),
                },
                line_count: Some(3),
            },
            "read",
        );
        let tool = tool_of(&model);
        assert_eq!(tool.outcome.as_deref(), Some("3 行"));
        assert_eq!(tool.output.as_deref(), Some("L1\nL2\nL3"));
    }

    /// **子代理动作**：名称与摘要上屏（不依赖 timeline 文本）。
    #[test]
    fn subagent_op_renders_label_and_summary() {
        let model = model_with_tool(
            crate::protocol::ToolArtifactView::SubagentOp {
                op: crate::protocol::ToolSubagentOpKind::Spawned,
                session_id: "ses-child".into(),
                name: Some("explorer".into()),
                summary: "已派生".into(),
                task_text: Some("找一下入口".into()),
            },
            "spawn_agent",
        );
        let tool = tool_of(&model);
        match tool.header.as_ref().expect("子代理动作必须有头部") {
            ToolHeader::Other { label } => assert!(label.contains("explorer"), "{label}"),
            other => panic!("头部应为 Other：{other:?}"),
        }
        let body = tool.output.as_deref().unwrap_or_default();
        assert!(body.contains("已派生") && body.contains("找一下入口"), "{body}");
    }

    /// **压缩分隔条**：锚点回合仍在窗口内 → 插在该回合块之后；锚点被淘汰 →
    /// 顶到最前（分隔条不随锚点消失而消失）。
    ///
    /// 反证：把 `splice_compaction_marks` 的 `None => 0` 改成直接跳过，第二条
    /// 断言里的分隔条会消失。
    #[test]
    fn compaction_mark_splices_after_anchor_turn_or_at_head() {
        use crate::app::timeline_model::CompactionMark;
        let theme = crate::theme::Theme::current();
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![
            fx::turn_summary("t1", 1, Some(crate::protocol::TurnTerminal::Completed)),
            fx::turn_summary("t2", 2, Some(crate::protocol::TurnTerminal::Completed)),
        ];
        snapshot.tail_blocks = vec![
            fx::user_block("b1", "t1", 1, "第一轮"),
            fx::answer_block("b2", "t1", 2, "答"),
            fx::user_block("b3", "t2", 3, "第二轮"),
            fx::answer_block("b4", "t2", 4, "答"),
        ];
        model.replace_from_snapshot(&snapshot, &HashMap::new());
        model.compaction_marks = vec![
            CompactionMark {
                after_turn_id: Some("t1".into()),
                context_revision: 1,
            },
            CompactionMark {
                after_turn_id: Some("已淘汰".into()),
                context_revision: 2,
            },
        ];
        let blocks = from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
        let kinds: Vec<&BlockKind> = blocks.iter().map(|block| &block.kind).collect();
        assert!(
            kinds.iter().any(|kind| matches!(kind, BlockKind::System { .. })),
            "压缩分隔条必须出现：{kinds:?}"
        );
        // 顶到最前的那条（锚点已淘汰）是第 0 块。
        assert!(
            matches!(kinds.first(), Some(BlockKind::System { .. })),
            "锚点被淘汰的分隔条必须顶到最前：{kinds:?}"
        );
        let _ = theme;
    }

    /// **思考块**：空思考在封口后不画（B1：丢弃必须可见的是「丢弃」，不是空壳）。
    #[test]
    fn sealed_empty_thinking_is_hidden() {
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, Some(crate::protocol::TurnTerminal::Completed))];
        snapshot.tail_blocks = vec![fx::text_block(
            "b1",
            "t1",
            1,
            crate::protocol::BlockKind::Reasoning,
            "",
        )];
        model.replace_from_snapshot(&snapshot, &HashMap::new());
        assert!(block_visible(&model.turns[0].rounds[0].blocks[0], BlockState::Sealed) == false);
    }
}
