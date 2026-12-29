//! 全屏 transcript 渲染缓存。

use super::*;

#[derive(Debug, Default)]
pub(super) struct FullscreenTranscriptCache {
    key: Option<FullscreenTranscriptKey>,
    blocks: HashMap<FullscreenBlockKey, Arc<Vec<Line<'static>>>>,
    pub(super) spans: Vec<FullscreenBlockSpan>,
    /// 与块缓存共享正文，只保存段起点；不再另存一份深拷贝的完整历史。
    segments: Vec<FullscreenLineSegment>,
    total_lines: usize,
    blank_line: Line<'static>,
    #[cfg(test)]
    pub(super) render_misses: usize,
    #[cfg(test)]
    materialized_blocks: usize,
}

#[derive(Debug)]
struct FullscreenLineSegment {
    start: usize,
    lines: Arc<Vec<Line<'static>>>,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SpanKind {
    Message(MessageRole),
    Thinking,
    Tool,
}

#[derive(Debug, Clone)]
pub(super) struct FullscreenBlockSpan {
    pub(super) turn_id: String,
    pub(super) block_id: String,
    pub(super) kind: SpanKind,
    pub(super) start: usize,
    pub(super) end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FullscreenTranscriptKey {
    session_id: String,
    version: u64,
    width: u16,
    expanded_tools_revision: u64,
    expanded_thinking_revision: u64,
    rebaseline_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FullscreenBlockKey {
    turn_id: String,
    block_id: String,
    revision: u64,
    state: BlockState,
    width: u16,
    /// 展开标志（tool/thinking 专属；其余块恒 false）。翻转必须 miss：
    /// 展开不改 rev，键里没有它的话逐块缓存永远命中折叠渲染。
    expanded: bool,
    content_hash: u64,
    rebaseline_epoch: u64,
    at_ms: Option<u64>,
}

impl FullscreenTranscriptCache {
    /// 行索引只在段起点上二分；段间的一行间隔是隐式空行。
    pub(super) fn line_at(&self, index: usize) -> Option<&Line<'static>> {
        if index >= self.total_lines {
            return None;
        }
        let next = self
            .segments
            .partition_point(|segment| segment.start <= index);
        let segment = &self.segments[next.checked_sub(1)?];
        Some(
            segment
                .lines
                .get(index - segment.start)
                .unwrap_or(&self.blank_line),
        )
    }

    /// 只复制可见窗口。先二分定位首段，再顺序走访相交段，成本与窗口而非历史行数相关。
    fn window(&self, start: usize, height: usize) -> Vec<Line<'static>> {
        let end = start.saturating_add(height).min(self.total_lines);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(end - start);
        let mut index = self
            .segments
            .partition_point(|segment| segment.start <= start)
            .saturating_sub(1);
        let mut row = start;
        while row < end {
            let segment = &self.segments[index];
            let segment_end = segment.start + segment.lines.len();
            if row < segment_end {
                let until = segment_end.min(end);
                out.extend_from_slice(&segment.lines[row - segment.start..until - segment.start]);
                row = until;
            } else {
                out.push(Line::default());
                row += 1;
            }
            if index + 1 < self.segments.len() && row >= self.segments[index + 1].start {
                index += 1;
            }
        }
        out
    }

    pub(super) fn sync(&mut self, session: &SessionState, width: u16, theme: &Theme) {
        let key = FullscreenTranscriptKey {
            session_id: session.session_id.clone(),
            version: session.timeline.version,
            width,
            expanded_tools_revision: session.expanded_tools_revision,
            expanded_thinking_revision: session.expanded_thinking_revision,
            rebaseline_epoch: session.timeline.rebaseline_epoch,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }

        // Live reasoning 仍在 composer 上方单独显示，避免“单行思考链”在历史区
        // 重复；其余 live block（尤其流式 assistant）必须进入全屏历史，否则全屏
        // 模式下只能看到最后一行。
        // 走**整个模型**而不是只有 `turns`：压缩分隔锚（W3/D10）与回合墙钟都在
        // 模型上，只读 turns 会把它们静默丢掉。
        let blocks = adapter::fullscreen_sources(
            &session.timeline,
            &session.expanded_tools,
            &session.expanded_thinking,
        );

        let mut used = HashSet::with_capacity(blocks.len());
        let mut spans = Vec::with_capacity(blocks.len());
        let mut segments = Vec::with_capacity(blocks.len());
        let mut total_lines = 0;
        let mut index = 0;
        while index < blocks.len() {
            if index > 0 {
                total_lines += 1;
            }
            let start = total_lines;
            // 连续查询族合并成一张卡（与 `render_transcript` 同一条规则，
            // 免得子代理视图和全屏视图长得不一样）。
            let lookup_key = blocks[index].lookup_key();
            let group = if lookup_key.is_some() {
                blocks[index..]
                    .iter()
                    .take_while(|source| source.lookup_key() == lookup_key)
                    .count()
            } else {
                0
            };
            let (span, rendered) = if group >= 2 {
                let members = &blocks[index..index + group];
                let block_key = FullscreenBlockKey::from_group(
                    members,
                    width,
                    session.timeline.rebaseline_epoch,
                );
                used.insert(block_key.clone());
                let rendered = self.blocks.entry(block_key).or_insert_with(|| {
                    #[cfg(test)]
                    {
                        self.render_misses = self.render_misses.saturating_add(1);
                        self.materialized_blocks += members.len();
                    }
                    let materialized: Vec<_> = members
                        .iter()
                        .map(adapter::BlockSource::materialize)
                        .collect();
                    Arc::new(crate::ui::v2::transcript::render_lookup_group(
                        &materialized,
                        usize::from(width),
                        theme,
                    ))
                });
                // 合并卡只有一个命中区域，指向**首成员**：点它即展开，而展开态会
                // 让 `lookup_group_len` 归零——卡片自己拆回 N 张独立卡，正好是
                // 「给我看每一次调用」。
                let head = &members[0];
                index += group;
                (
                    Some(FullscreenBlockSpan {
                        turn_id: head.turn_id().to_string(),
                        block_id: head.id().into_owned(),
                        kind: SpanKind::Tool,
                        start,
                        end: start + rendered.len(),
                    }),
                    rendered,
                )
            } else {
                let block = &blocks[index];
                let block_key = FullscreenBlockKey::from_source(
                    block,
                    width,
                    session.timeline.rebaseline_epoch,
                );
                used.insert(block_key.clone());
                let rendered = self.blocks.entry(block_key).or_insert_with(|| {
                    #[cfg(test)]
                    {
                        self.render_misses = self.render_misses.saturating_add(1);
                        self.materialized_blocks += 1;
                    }
                    Arc::new(crate::ui::v2::transcript::render_block(
                        &block.materialize(),
                        usize::from(width),
                        theme,
                    ))
                });
                let kind = match block.kind() {
                    adapter::SourceKind::User => Some(SpanKind::Message(MessageRole::User)),
                    adapter::SourceKind::Assistant => {
                        Some(SpanKind::Message(MessageRole::Assistant))
                    }
                    adapter::SourceKind::Thinking => Some(SpanKind::Thinking),
                    adapter::SourceKind::Tool => Some(SpanKind::Tool),
                    adapter::SourceKind::System => None,
                };
                let span = kind.map(|kind| FullscreenBlockSpan {
                    turn_id: block.turn_id().to_string(),
                    block_id: block.id().into_owned(),
                    kind,
                    start,
                    end: start + rendered.len(),
                });
                index += 1;
                (span, rendered)
            };
            total_lines += rendered.len();
            segments.push(FullscreenLineSegment {
                start,
                lines: Arc::clone(rendered),
            });
            if let Some(span) = span {
                spans.push(span);
            }
        }
        self.blocks.retain(|key, _| used.contains(key));
        self.spans = spans;
        self.segments = segments;
        self.total_lines = total_lines;
        self.key = Some(key);
    }
}

impl FullscreenBlockKey {
    fn from_source(block: &adapter::BlockSource<'_>, width: u16, rebaseline_epoch: u64) -> Self {
        // 展开标志必须在键里（点击展开 bug 的根因）：`ceaf7ae` 把键改成
        // (block_id, revision) 后，展开翻转不动 rev——逐块缓存全部命中旧的
        // 折叠渲染，外层重建空转，表现为「点击后闪一下但没展开」。
        let mut hasher = DefaultHasher::new();
        block.system_text().hash(&mut hasher);
        Self {
            turn_id: block.turn_id().to_string(),
            block_id: block.id().into_owned(),
            revision: block.revision(),
            state: block.state(),
            width,
            expanded: block.expanded(),
            // 内容身份由 (block_id, revision) 承担：rev 是「可见内容可能变化
            // 即自增」的权威计数（timeline_model::Block::touch），缓存键不再
            // 哈希块内容——那曾要求 BlockKind/ToolBlock derive Hash。
            content_hash: hasher.finish(),
            rebaseline_epoch,
            at_ms: block.at_ms(),
        }
    }

    /// 合并卡的缓存键：没有单一 block，就把**每个成员**的 id 与内容都揉进去，
    /// 任何一个成员变了都会 miss 重渲（缓存命中率不受影响——同一次同步里
    /// 逐帧比对的是同一组成员）。
    fn from_group(members: &[adapter::BlockSource<'_>], width: u16, rebaseline_epoch: u64) -> Self {
        let mut hasher = DefaultHasher::new();
        let mut revision = 0u64;
        let mut ids = Vec::with_capacity(members.len());
        for block in members {
            // 逐成员 revision（而不是 max）：max 不动的成员更新也要 miss。
            block.revision().hash(&mut hasher);
            block.state().hash(&mut hasher);
            revision = revision.max(block.revision());
            ids.push(block.id().into_owned());
        }
        // 合并卡只在全员折叠时存在（`groupable` 要求 `!expanded`），展开态下
        // 成员拆回独立卡、各自走 `from_block`——这里恒为 false 即可，但显式
        // 写出来让键的语义完整。
        Self {
            turn_id: members
                .first()
                .map(|block| block.turn_id().to_string())
                .unwrap_or_default(),
            block_id: ids.join("\u{1}"),
            revision,
            state: members
                .first()
                .map(|block| block.state())
                .unwrap_or(BlockState::Sealed),
            width,
            expanded: false,
            content_hash: hasher.finish(),
            rebaseline_epoch,
            at_ms: None,
        }
    }
}

pub(super) fn render_fullscreen_history(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    caches: &mut TranscriptCaches,
) -> (Vec<Line<'static>>, usize) {
    let Some(session) = app.active_session() else {
        caches.clear();
        return (Vec::new(), 0);
    };
    let height = usize::from(height);
    if height == 0 {
        return (Vec::new(), 0);
    }

    let cache = caches.touch(&session.session_id);
    cache.sync(session, width, theme);
    let total = cache.total_lines;
    let top = session
        .pinned_user_turn
        .as_ref()
        .and_then(|id| {
            cache
                .spans
                .iter()
                .find(|span| {
                    span.turn_id == *id && matches!(span.kind, SpanKind::Message(MessageRole::User))
                })
                .map(|span| span.start)
        })
        .unwrap_or_else(|| {
            crate::ui::viewport_top(
                total,
                height,
                session.scroll.follow,
                session.scroll.visual_offset(),
            )
        });
    (cache.window(top, height), top)
}

/// 每会话独立的 transcript 渲染缓存（秒切的核心）。
///
/// 单例缓存时代：一切 tab，`retain` 把旧会话的全部已渲染块逐出，
/// 切回要重走 markdown + syntect 高亮整个会话——这就是切换卡顿的根源。
/// 现在切走只挪 LRU 顺位，切回直接命中已渲染行，零重渲染。
#[derive(Debug, Default)]
pub(in crate::terminal::agent) struct TranscriptCaches {
    pub(super) entries: HashMap<String, FullscreenTranscriptCache>,
    /// LRU 顺位；尾部 = 最近使用。
    lru: Vec<String>,
}

impl TranscriptCaches {
    /// active + 最近切走的 3 个。
    const CAP: usize = 4;

    /// 取该会话的缓存并刷新 LRU 顺位；超出容量时逐出最久未用的。
    pub(super) fn touch(&mut self, session_id: &str) -> &mut FullscreenTranscriptCache {
        if let Some(pos) = self.lru.iter().position(|id| id == session_id) {
            let id = self.lru.remove(pos);
            self.lru.push(id);
        } else {
            self.lru.push(session_id.to_string());
            self.entries
                .insert(session_id.to_string(), FullscreenTranscriptCache::default());
            while self.lru.len() > Self::CAP {
                let evicted = self.lru.remove(0);
                self.entries.remove(&evicted);
            }
        }
        self.entries
            .get_mut(session_id)
            .expect("entry inserted above")
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
    }

    pub(in crate::terminal::agent) fn len_for(&self, session_id: &str) -> usize {
        self.entries
            .get(session_id)
            .map(|cache| cache.total_lines)
            .unwrap_or(0)
    }
}
