//! 单会话状态：transcript 模型、流式相位、挂起交互面板、composer、滚动。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::app::timeline_model::TimelineModel;
use crate::app::transcript_view::{TimelineBlockKind, TimelineFailure};
// 权威契约类型（RingingV3 直连 `qaqh-protocol`，无镜像）。
// TUI 自有的展示层类型（AskMode / AskQuestion / PermissionCategory /
// PermissionRisk / ConversationCache）在本模块定义——它们是渲染概念，
// 不是 wire 概念。
use crate::protocol::{
    ActivityState, ContentRef, GoalView, PermissionRequestView, SessionEventFrame, SessionSnapshot,
    TodoListSnapshot, ToolMode, UsageInfo,
};

// ───────────────────────── 展示层本地类型 ─────────────────────────

/// 会话工具档（RingingV3 `ToolMode` 四档：core/standard/custom/ptc）。
/// 会话创建时携带；`session.settings.patch` 的 `tools` 可在线切换（见
/// `transcript_ops::toggle_mode`）。plan/code 旧双档已随 backend-v3 拆除。
pub const DEFAULT_TOOL_MODE: &str = "standard";

/// `ToolMode` → 本仓的工具档字符串（`session.tool_mode` 与设置页对照用的词表）。
pub fn tool_mode_label(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Core => "core",
        ToolMode::Standard => "standard",
        ToolMode::Custom => "custom",
        ToolMode::Ptc => "ptc",
    }
}

/// ask 面板的单题模式（v3 正文是 ASK v1 散文，题数 ≥2 即 batch）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AskMode {
    #[default]
    Single,
    Batch,
}

/// ASK v1 解析出的单个问题（与后端 `NormalizedAskQuestion` 同形状：
/// id 形如 `q1`/`q2`，答复按该 id 回传）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    pub options: Vec<String>,
    pub allow_custom: bool,
    /// 是否多选（`AskQuestionView.multiple`）。多选问题的答案是多条标签，
    /// 协议里 `AskAnswer.answers` 本来就是 `Vec<String>`——不能把它压成一个。
    pub multiple: bool,
}

/// 权限面板类别（canonical body 的 `category` 字符串的展示层枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionCategory {
    Read,
    Write,
    Exec,
    Net,
}

/// 权限面板风险（canonical body 的 `risk` 字符串的展示层枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRisk {
    Low,
    Medium,
    High,
}

/// 会话缓存（backend-v3 快照里只剩 model 单值；用量由 `usage` / `usage_totals` 承担）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationCache {
    pub model: Option<String>,
}

/// `workspace.list` 条目（daemon 工作区注册表的 typed 镜像；与
/// qaqh-electron 的 `WorkspaceEntry` 同源生成物）。只读，本仓不发它的写模型。
///
/// 两条正交轴（electron `tabs/store.ts` 同口径）：`session_ids` 是**组织归属**
/// （`move_session`/`detach` 维护），会话运行目录是 `SessionMeta.cwd`
/// （`workspace.set` 维护）——移动归属不迁移运行目录，反之亦然。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct WorkspaceEntry {
    pub id: String,
    pub path: String,
    pub title: String,
    #[serde(default)]
    pub order: i64,
    #[serde(default)]
    pub session_ids: Vec<String>,
    /// 注册目录已不存在：管理台不给「迁运行目录/在此新建」入口（必败创建）。
    #[serde(default)]
    pub missing_dir: bool,
}

// ───────────────────── provider 目录（model_selection 来源）─────────────

/// `provider.list` 命令结果的 typed 读模型（实测 wire 形状，见
/// `protocol` 闸测试；`api_key` 只有 "set" 标记，无明文）。
///
/// 这是 backend-v3 设置面的**目录权威**（对齐 qaqh-electron `registry.ts`）：
/// providers、模型定义与全局默认模型选择都从这里读；`revision` 是五种目录写
/// 命令（provider.upsert/delete、provider.model.upsert/delete、
/// model.selection.set_default）的 `config_revision` CAS 基线。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ProviderCatalog {
    #[serde(default)]
    pub revision: u64,
    /// 全局默认模型（`model.selection.set_default` 的读回）。缺席 = 未设置。
    #[serde(default)]
    pub default_model_selection: Option<crate::protocol::ModelSelection>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderEntry>,
}

impl ProviderCatalog {
    /// 目录里的全部可选模型（provider 字典序 × 模型字典序，只含 enabled）。
    pub fn selections(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (provider_id, entry) in &self.providers {
            for (model_id, model) in &entry.models {
                if model.enabled {
                    out.push((provider_id.clone(), model_id.clone()));
                }
            }
        }
        out
    }

    /// 第一个（字典序）含启用模型的 provider + 模型。
    pub fn first_enabled_selection(&self) -> Option<(String, String)> {
        self.selections().into_iter().next()
    }

    /// 当前生效的全局默认（目录的 default_model_selection，按 (provider, model) 摊平）。
    pub fn default_selection(&self) -> Option<(String, String)> {
        self.default_model_selection
            .as_ref()
            .map(|s| (s.provider_id.clone(), s.model_id.clone()))
    }
}

/// 目录里的单个 provider。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ProviderEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub wire: String,
    #[serde(default)]
    pub credential: String,
    /// 只回 "set"/"unset" 标记，无明文。
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub models: BTreeMap<String, ProviderModelDef>,
}

/// 目录里的单个模型（`provider.list` 的宽松投影；多余字段忽略）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ProviderModelDef {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub context_window: u32,
    #[serde(default)]
    pub max_output_tokens: u32,
}

// ───────────────────────── 流式相位 ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPhase {
    Thinking,
    ToolCalling,
    Answering,
}

impl StreamPhase {
    pub fn label(self) -> &'static str {
        match self {
            StreamPhase::Thinking => "thinking",
            StreamPhase::ToolCalling => "tool",
            StreamPhase::Answering => "answering",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StreamingState {
    pub turn_id: String,
    pub phase: StreamPhase,
    pub round_num: u32,
    pub tool_name: Option<String>,
    /// 武装时刻：幽灵清除的宽限判据（见 [`STREAM_GHOST_GRACE`]）。
    pub armed_at: Instant,
}

/// 会话事件流游标（单会话单 `seq` 的客户端账本）。
///
/// 三条不变量：
/// 1. **单调去重**：`seq <= last_seq` 的帧是重放（断线续订的正常路径），丢弃且
///    不计为异常；
/// 2. **resync 闸**：收到 `ResyncRequired` 或翻页 `StaleCursor` 后暂停摄入，直到
///    新快照落地（否则旧代际的增量会把错位的历史拼进新时间线）；
/// 3. **快照基线**：快照带 `seq` 与 `timeline_epoch`，落地即成为新基线。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventCursor {
    pub last_seq: u64,
    pub timeline_epoch: u64,
    pub awaiting_resync: bool,
    /// 尚在等待处置的交互 id（重复投递幂等：同 id 只弹一次面板）。
    live_interactions: HashSet<String>,
}

impl EventCursor {

    /// 当前时间线代际（翻页校验用）。
    pub fn timeline_epoch(&self) -> u64 {
        self.timeline_epoch
    }


    /// 尝试摄入一帧：返回 `true` 表示该帧是新的、应当应用。
    pub fn accept(&mut self, frame: &SessionEventFrame) -> bool {
        if self.awaiting_resync {
            return false;
        }
        if frame.meta.seq <= self.last_seq {
            return false;
        }
        self.last_seq = frame.meta.seq;
        true
    }

    /// 进入 resync（缺口/代际不符）：在快照落地前拒绝一切增量。
    pub fn require_resync(&mut self, timeline_epoch: u64) {
        self.awaiting_resync = true;
        self.timeline_epoch = timeline_epoch;
    }

    /// 新快照落地：重置基线并放行增量。
    pub fn rebaseline(&mut self, snapshot: &SessionSnapshot) {
        self.last_seq = snapshot.seq;
        self.timeline_epoch = snapshot.timeline_epoch;
        self.awaiting_resync = false;
    }

    /// 记一条待处置交互；返回 `true` 表示首次出现（调用方据此弹面板）。
    pub fn note_interaction(&mut self, interaction_id: &str) -> bool {
        self.live_interactions.insert(interaction_id.to_owned())
    }

    /// 交互已被处置/过期；返回 `true` 表示它此前确实在等待（调用方据此收面板）。
    pub fn resolve_interaction(&mut self, interaction_id: &str) -> bool {
        self.live_interactions.remove(interaction_id)
    }

    /// 时间线代际变更（截断事件携带新代际）。
    pub fn set_timeline_epoch(&mut self, timeline_epoch: u64) {
        self.timeline_epoch = timeline_epoch;
    }

    /// 清空交互账本（快照重基线：快照自带权威 `pending_interactions`）。
    pub fn reset_interactions(&mut self) {
        self.live_interactions.clear();
    }
}

/// 工作提示的反闪烁窗口；动画禁用时仍需在越过该边界后显示静态提示。
pub(crate) const STREAM_ANTI_FLASH: Duration = Duration::from_millis(400);

// ───────────────────────── 挂起交互面板 ─────────────────────────

/// ask_user 面板（每个问题可选预设项或自定义输入）。
#[derive(Debug, Clone)]
pub struct AskPanel {
    /// canonical v2 interaction id；用于 resolved / expired 匹配，也是 v2 答复 id。
    pub interaction_id: String,
    pub mode: AskMode,
    pub questions: Vec<AskQuestion>,
    /// 每个问题选中的预设项下标（单选问题：至多一个）。
    pub selections: Vec<Option<usize>>,
    /// 多选问题的已选下标集合（升序；与 `selections` 互斥使用：单选问题写前者，
    /// 多选问题写这里）。
    pub multi: Vec<Vec<usize>>,
    /// 每个问题的自定义输入（提交时优先于预设项）。
    pub customs: Vec<String>,
    /// 正在编辑自定义输入的问题下标。
    pub editing_custom: Option<usize>,
    pub input: String,
    /// 当前问题页。左右键切题；与 `option_cursor[focus]` 分离。
    pub focus: usize,
    /// 每个问题的选项光标。自定义输入行位于 `options.len()`。
    pub option_cursor: Vec<usize>,
    /// 当前问题页的滚动行，供长问题文本使用。
    pub scroll: u16,
    pub error: Option<String>,
}

impl AskPanel {
    pub fn new(
        interaction_id: String,
        mode: AskMode,
        questions: Vec<AskQuestion>,
    ) -> Self {
        let n = questions.len();
        Self {
            interaction_id,
            mode,
            questions,
            selections: vec![None; n],
            multi: vec![Vec::new(); n],
            customs: vec![String::new(); n],
            editing_custom: None,
            input: String::new(),
            focus: 0,
            option_cursor: vec![0; n],
            scroll: 0,
            error: None,
        }
    }

    pub fn option_count(&self, question_idx: usize) -> usize {
        self.questions
            .get(question_idx)
            .map(|q| q.options.len() + usize::from(q.allow_custom))
            .unwrap_or(0)
    }

    pub fn option_cursor(&self, question_idx: usize) -> usize {
        self.option_cursor
            .get(question_idx)
            .copied()
            .unwrap_or(0)
            .min(self.option_count(question_idx).saturating_sub(1))
    }

    pub fn move_option_cursor(&mut self, question_idx: usize, delta: i32) {
        let count = self.option_count(question_idx);
        if count == 0 {
            return;
        }
        let current = self.option_cursor(question_idx) as i32;
        let next = (current + delta).clamp(0, count.saturating_sub(1) as i32) as usize;
        if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
            *cursor = next;
        }
    }

    /// 选项是否处于选中态（`multi` 与 `selections` 两条存储的**唯一**查询入口）。
    pub fn is_selected(&self, question_idx: usize, option_idx: usize) -> bool {
        if self.questions.get(question_idx).is_some_and(|q| q.multiple) {
            return self
                .multi
                .get(question_idx)
                .is_some_and(|picked| picked.contains(&option_idx));
        }
        self.selections
            .get(question_idx)
            .is_some_and(|value| *value == Some(option_idx))
    }

    pub fn select_option(&mut self, question_idx: usize, option_idx: usize) {
        let Some(question) = self.questions.get(question_idx) else {
            return;
        };
        if option_idx >= question.options.len() {
            return;
        }
        if question.multiple {
            self.toggle_option(question_idx, option_idx);
            return;
        }
        if let Some(selection) = self.selections.get_mut(question_idx) {
            *selection = Some(option_idx);
        }
        if let Some(custom) = self.customs.get_mut(question_idx) {
            custom.clear();
        }
        if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
            *cursor = option_idx;
        }
        self.error = None;
    }

    pub fn toggle_option(&mut self, question_idx: usize, option_idx: usize) {
        let Some(question) = self.questions.get(question_idx) else {
            return;
        };
        if option_idx >= question.options.len() {
            return;
        }
        if question.multiple {
            if let Some(picked) = self.multi.get_mut(question_idx) {
                match picked.iter().position(|index| *index == option_idx) {
                    Some(position) => {
                        picked.remove(position);
                    }
                    None => {
                        picked.push(option_idx);
                        picked.sort_unstable();
                    }
                }
            }
            // 多选与自定义文本互斥：选了预设项就清掉自由输入。
            if let Some(custom) = self.customs.get_mut(question_idx) {
                custom.clear();
            }
            if let Some(cursor) = self.option_cursor.get_mut(question_idx) {
                *cursor = option_idx;
            }
            self.error = None;
            return;
        }
        if self.is_selected(question_idx, option_idx) {
            if let Some(selection) = self.selections.get_mut(question_idx) {
                *selection = None;
            }
        } else {
            self.select_option(question_idx, option_idx);
        }
    }

    pub fn is_on_custom_row(&self) -> bool {
        let Some(question) = self.questions.get(self.focus) else {
            return false;
        };
        question.allow_custom && self.option_cursor(self.focus) == question.options.len()
    }

    pub fn first_unanswered(&self) -> Option<usize> {
        (0..self.questions.len()).find(|&idx| {
            let custom = self.customs.get(idx).is_some_and(|v| !v.trim().is_empty());
            if custom {
                return false;
            }
            if self.questions.get(idx).is_some_and(|q| q.multiple) {
                return self.multi.get(idx).is_none_or(|picked| picked.is_empty());
            }
            self.selections.get(idx).and_then(|value| *value).is_none()
        })
    }

    /// 提交前检查：每个问题都必须有答案（自定义输入优先）。
    ///
    /// 返回值是 `(question_id, answers)`：多选问题带回多条标签，单选与自由文本
    /// 各一条——与协议 `AskAnswer.answers: Vec<String>` 一一对应，不在这一层
    /// 把多选压成单选（那会让用户看到自己勾了两个、后端只收到一个）。
    pub fn collect_answers(&self) -> Result<Vec<(String, Vec<String>)>, String> {
        let mut out = Vec::new();
        for (idx, q) in self.questions.iter().enumerate() {
            let custom = self.customs[idx].trim();
            if !custom.is_empty() {
                out.push((q.id.clone(), vec![custom.to_owned()]));
                continue;
            }
            if q.multiple {
                let picked: Vec<String> = self
                    .multi
                    .get(idx)
                    .map(|indices| {
                        indices
                            .iter()
                            .filter_map(|index| q.options.get(*index).cloned())
                            .collect()
                    })
                    .unwrap_or_default();
                if !picked.is_empty() {
                    out.push((q.id.clone(), picked));
                    continue;
                }
            }
            if let Some(sel) = self.selections[idx]
                && let Some(opt) = q.options.get(sel)
            {
                out.push((q.id.clone(), vec![opt.clone()]));
                continue;
            }
            if q.options.is_empty() && q.allow_custom {
                // 仅自由文本的问题。
                return Err(format!("问题 {} 需要输入", idx + 1));
            }
            return Err(format!("问题 {} 尚未作答", idx + 1));
        }
        Ok(out)
    }
}

/// 选项快捷键：1..9 对应前 9 项，a..f 对应第 10..15 项。
pub fn option_shortcut_label(index: usize) -> Option<char> {
    match index {
        0..=8 => Some((b'1' + index as u8) as char),
        9..=14 => Some((b'a' + (index - 9) as u8) as char),
        _ => None,
    }
}

/// 把用户按下的字符映射为 0-based 选项下标。
pub fn option_index_for_key(ch: char) -> Option<usize> {
    match ch {
        '1'..='9' => Some(ch as usize - '1' as usize),
        'a'..='f' => Some(9 + ch as usize - 'a' as usize),
        _ => None,
    }
}

/// 工具权限面板。
#[derive(Debug, Clone)]
pub struct PermissionPanel {
    pub tool_call_id: String,
    pub tool_name: String,
    /// 有界动作摘要（目前 daemon 对 exec 下发 command/args/shell/cwd）。
    pub action_summary: Option<String>,
    pub reason: String,
    pub paths: Vec<String>,
    pub category: PermissionCategory,
    pub level: u8,
    pub risk: PermissionRisk,
    pub consequence: String,
    pub trust_folder: bool,
    /// 正文滚动偏移（审计 F1：弹窗加滚动，内容超视口时不再静默裁剪）。
    pub scroll: usize,
}

/// 「已经解决掉」的权限请求 id 历史（有界 FIFO）。
///
/// 为什么需要它：daemon 的三个频道各自投递，`ToolPermissionRequested` 完全可能
/// 在 `ToolStarted` **之后**才到（补投/乱序）。旧实现只按 tool_call_id 从
/// `pending_permissions` 里 `retain` 再 `push`，于是补投会把已经应答过的请求
/// 重新塞回去——用户看到一个「幽灵面板」，而 `active_permission()` 取
/// `pending_permissions.first()`，它还会把真正该处理的 ask 挤到后面。
///
/// 有界的原因：需要记住的只是「同一个 tool_call 的事件乱序窗口」，量级是个位数；
/// [`RespondedPermissions::CAP`] 给到 256 足够覆盖任何现实的补投，同时保证集合
/// 不随会话长度无界增长。超出容量时淘汰最旧的 id（那时它的补投窗口早已关闭）。
/// 会话关闭时整个 `SessionState` 被移除，历史随之丢弃，不跨会话泄漏。
#[derive(Debug, Clone, Default)]
pub struct RespondedPermissions {
    seen: HashSet<String>,
    order: VecDeque<String>,
}

impl RespondedPermissions {
    /// 容量上限（见类型注释）。
    pub const CAP: usize = 256;

    pub fn insert(&mut self, tool_call_id: &str) {
        if !self.seen.insert(tool_call_id.to_owned()) {
            return;
        }
        self.order.push_back(tool_call_id.to_owned());
        while self.order.len() > Self::CAP {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
    }

    pub fn contains(&self, tool_call_id: &str) -> bool {
        self.seen.contains(tool_call_id)
    }
}

// ───────────────────────── Composer ─────────────────────────

#[derive(Debug, Clone)]
pub struct Attachment {
    pub content: ContentRef,
}

/// 多行输入框（手写：char 粒度光标 + 历史；\n 为行分隔，Enter 发送、Alt+Enter/Ctrl+J 换行）。
#[derive(Debug, Clone, Default)]
pub struct Composer {
    pub input: Vec<char>,
    pub cursor: usize, // char 下标
    pub attachments: Vec<Attachment>,
    pub history: VecDeque<String>,
    pub history_idx: Option<usize>,
    pub draft_saved: Option<String>,
}

impl Composer {
    pub fn value(&self) -> String {
        self.input.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.input.is_empty() && self.attachments.is_empty()
    }

    pub fn insert(&mut self, ch: char) {
        let at = self.cursor.min(self.input.len());
        self.input.insert(at, ch);
        self.cursor = at + 1;
        self.history_idx = None;
    }

    /// 插入字符串；换行归一化（`\r\n`/`\r` → 单个 `\n`）并保留多行（粘贴）。
    pub fn insert_str(&mut self, s: &str) {
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    self.insert('\n');
                }
                _ => self.insert(ch),
            }
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let at = self.cursor - 1;
            if at < self.input.len() {
                self.input.remove(at);
            }
            self.cursor = at;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.input.len() {
            self.input.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        if self.cursor < self.input.len() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.input.len();
    }

    pub fn word_left(&mut self) {
        while self.cursor > 0 && self.input[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
        while self.cursor > 0 && !self.input[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
    }

    pub fn word_right(&mut self) {
        while self.cursor < self.input.len() && !self.input[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
        while self.cursor < self.input.len() && self.input[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor = 0;
    }

    pub fn take(&mut self) -> (String, Vec<Attachment>) {
        let text = self.value();
        let atts = std::mem::take(&mut self.attachments);
        self.clear();
        if !text.trim().is_empty() {
            self.history.push_back(text.clone());
            if self.history.len() > 100 {
                self.history.pop_front();
            }
        }
        self.history_idx = None;
        (text, atts)
    }

    pub fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let idx = match self.history_idx {
            None => {
                self.draft_saved = Some(self.value());
                self.history.len() - 1
            }
            Some(i) => i.saturating_sub(1),
        };
        self.history_idx = Some(idx);
        let value = self.history[idx].clone();
        self.set_value(&value);
    }

    pub fn history_down(&mut self) {
        let Some(i) = self.history_idx else { return };
        if i + 1 >= self.history.len() {
            self.history_idx = None;
            let draft = self.draft_saved.take().unwrap_or_default();
            self.set_value(&draft);
        } else {
            self.history_idx = Some(i + 1);
            let value = self.history[i + 1].clone();
            self.set_value(&value);
        }
    }

    fn set_value(&mut self, s: &str) {
        self.input = s.chars().collect();
        self.cursor = self.input.len();
    }
}

// ───────────────────────── 滚动 ─────────────────────────

/// 平滑滚动时长：交互滚动（wheel/PageUp）的偏移变化在此时长内按 outQuad
/// 收敛到目标。语义跳变（跟随/回底/滚动条拖拽）不经过 tween，仍然瞬切。
const SCROLL_TWEEN_SECS: f32 = 0.15;

/// 进行中的平滑滚动：起点视觉偏移 + 起始时刻。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollTween {
    from: usize,
    at: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct ScrollState {
    /// 跟随底部（新内容自动下滚）。
    pub follow: bool,
    /// 非跟随模式下，距底部的行数。**唯一目标值**——其他路径直接改它时
    /// tween 不清除，视觉继续向新目标收敛（短于 tween 时长的改写只会
    /// 让滑行终点平移，不会跳变）。
    pub offset: usize,
    pub(crate) tween: Option<ScrollTween>,
}

impl ScrollState {
    /// 交互滚动：从当前视觉位置向新目标缓动（opentui Timeline 同款语义：
    /// 属性插值，起点取**视觉值**而不是旧目标，连续滚动不叠加跳变）。
    /// 动画总开关关闭时退化为瞬切。
    pub fn scroll_to(&mut self, target: usize) {
        if !crate::app::anim::enabled() {
            self.offset = target;
            return;
        }
        let from = self.visual_offset();
        self.offset = target;
        self.tween = (from != target).then_some(ScrollTween {
            from,
            at: Instant::now(),
        });
    }

    /// 渲染用视觉偏移：tween 进行中按 outQuad 从起点收敛到 `offset`，
    /// 否则等于 `offset`（直接写 `offset` 的路径视觉不受影响，测试稳定）。
    pub fn visual_offset(&self) -> usize {
        let Some(tween) = self.tween else {
            return self.offset;
        };
        let t = tween.at.elapsed().as_secs_f32() / SCROLL_TWEEN_SECS;
        if t >= 1.0 {
            return self.offset;
        }
        let eased = crate::app::anim::ease_out_quad(t);
        (tween.from as f32 + (self.offset as f32 - tween.from as f32) * eased).round() as usize
    }

    /// tween 是否未收敛——`is_animating` 据此保持 60ms 动画 tick。
    pub fn tween_active(&self) -> bool {
        self.tween
            .is_some_and(|tween| tween.at.elapsed().as_secs_f32() < SCROLL_TWEEN_SECS)
    }
}

// ───────────────────────── 会话状态 ─────────────────────────

#[derive(Debug, Clone)]
pub struct SessionState {
    pub session_id: String,
    pub title: Option<String>,
    /// 会话工具档（lts 词表，见 [`DEFAULT_TOOL_MODE`]）。乐观更新 +
    /// `session.settings.patch`（`tools`）。
    pub tool_mode: String,
    pub timeline: TimelineModel,
    /// Accepted inputs waiting for their turn-opening `Input` block
    /// （v3 时序：TurnStarted 先于 Input 块；按 turn_id 暂存）。
    pub pending_input_text: HashMap<String, String>,
    /// Bodies fetched from Ringing v2 content refs, keyed by canonical content hash.
    pub transcript_content: HashMap<String, String>,
    /// Content refs currently being fetched; prevents duplicate requests on replay.
    pub pending_transcript_content: HashSet<String>,
    /// bootstrap 快照的 conversation 缓存（model 单值）。
    pub conversation: Option<ConversationCache>,
    /// 会话事件流游标：单调 `seq` 去重、时间线代际与 resync 闸。
    pub cursor: EventCursor,
    pub activity: Option<ActivityState>,
    /// **最近一次请求**的 provider 真值用量（`AssistantBlock` / `TurnEnded` 携带）。
    pub usage: Option<UsageInfo>,
    /// 会话累计用量：按权威 `TurnFinished.usage` 逐回合累加。
    ///
    /// RingingV3 的 `SessionSummary` 不带聚合用量（后端没有这个聚合点），所以
    /// 累加口径落在客户端，说明书上也写「本会话内已观测累计」而不是「服务端总计」。
    pub usage_totals: Option<UsageInfo>,
    /// 最近**已结束**回合的 `(turn_id, 信封 ts_ms)`。
    ///
    /// 只服务「输出速率」这一个指标：tok/s 需要一个时长，而两端都必须是权威
    /// 墙钟——起点是 `TurnStarted` 的时间（timeline 侧暂存兑现），终点是本条
    /// `TurnEnded` 的到达时刻。只留最近一条（不按回合累积）。
    pub last_turn_finished: Option<(String, u64)>,
    pub streaming: Option<StreamingState>,
    pub pending_ask: Option<AskPanel>,
    pub pending_permissions: Vec<PermissionPanel>,
    /// 已解决的权限请求 id（防「幽灵面板」补投，见 [`RespondedPermissions`]）。
    pub responded_permissions: RespondedPermissions,
    /// 会话持久目标（ADR-0015）。bootstrap `state.goal` 与 `GoalUpdated` 帧
    /// 同形状；`None` = 无 goal。状态行 goal 段只读这里。
    pub goal: Option<GoalView>,
    /// todo 快照（`SessionRequest::GetTodos`；工作区面板与任务板共用）。
    pub todos: Option<TodoListSnapshot>,
    pub last_error: Option<TimelineFailure>,
    pub composer: Composer,
    pub scroll: ScrollState,
    /// 本地发送等待权威 TurnOpened；绑定后按回合 user 行吸顶，不随流输出滚走。
    pub pending_user_pin: Option<String>,
    pub pinned_user_turn: Option<String>,
    /// 用户显式展开的工具卡 block id。
    pub expanded_tools: HashSet<String>,
    /// 展开态版本；渲染缓存用它失效。
    pub expanded_tools_revision: u64,
    /// 用户显式展开的历史 thinking block id。
    pub expanded_thinking: HashSet<String>,
    /// thinking 展开态版本；与工具卡分开，避免无关缓存失效。
    pub expanded_thinking_revision: u64,
    /// bootstrap / re-baseline 是否已就绪。
    pub ready: bool,
    /// 渲染代际：快照替换 / 大内容取回后自增，渲染缓存据此整片失效。
    pub rendering_epoch: u64,
    /// 加载更早：in-flight 去重。
    pub loading_older: bool,
    /// 后台 tab 停流标记：非可见 tab 的 v2 stream 被退订以省事件处理，
    /// 本地模型保持“切走时”的快照；切回时由 v2 bootstrap 自动重基线。
    /// 由 [`App::sync_tracked`] 单点维护，不要手工赋值。
    pub suspended: bool,
}

impl SessionState {
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            title: None,
            tool_mode: DEFAULT_TOOL_MODE.to_owned(),
            timeline: TimelineModel::default(),
            pending_input_text: HashMap::new(),
            transcript_content: HashMap::new(),
            pending_transcript_content: HashSet::new(),
            conversation: None,
            cursor: EventCursor::default(),
            activity: None,
            usage: None,
            usage_totals: None,
            last_turn_finished: None,
            streaming: None,
            pending_ask: None,
            pending_permissions: Vec::new(),
            responded_permissions: RespondedPermissions::default(),
            goal: None,
            todos: None,
            last_error: None,
            composer: Composer::default(),
            scroll: ScrollState {
                follow: true,
                offset: 0,
                tween: None,
            },
            pending_user_pin: None,
            pinned_user_turn: None,
            expanded_tools: HashSet::new(),
            expanded_tools_revision: 0,
            expanded_thinking: HashSet::new(),
            expanded_thinking_revision: 0,
            ready: false,
            rendering_epoch: 0,
            loading_older: false,
            suspended: false,
        }
    }

    /// 切换历史 thinking 展开态；只有真实存在的 reasoning block 才能改状态。
    pub fn toggle_thinking_expanded(&mut self, block_id: &str) -> bool {
        let exists = self.timeline.turns.iter().any(|turn| {
            turn.rounds
                .iter()
                .flat_map(|round| &round.blocks)
                .any(|block| {
                    block.block_id == block_id && block.kind == TimelineBlockKind::Reasoning
                })
        });
        if !exists {
            return false;
        }
        if !self.expanded_thinking.remove(block_id) {
            self.expanded_thinking.insert(block_id.to_owned());
        }
        self.expanded_thinking_revision = self.expanded_thinking_revision.wrapping_add(1);
        true
    }

    /// 切换工具卡展开态；只有真实存在的 tool block 才能改状态。
    pub fn toggle_tool_expanded(&mut self, block_id: &str) -> bool {
        let exists = self.timeline.turns.iter().any(|turn| {
            turn.rounds
                .iter()
                .flat_map(|round| &round.blocks)
                .any(|block| block.block_id == block_id && block.tool.is_some())
        });
        if !exists {
            return false;
        }
        if !self.expanded_tools.remove(block_id) {
            self.expanded_tools.insert(block_id.to_owned());
        }
        self.expanded_tools_revision = self.expanded_tools_revision.wrapping_add(1);
        true
    }

    pub fn display_model(&self) -> Option<String> {
        self.conversation.as_ref().and_then(|c| c.model.clone())
    }

    /// 优先级：permission > ask > plan（winui 语义）。
    pub fn active_permission(&self) -> Option<&PermissionPanel> {
        self.pending_permissions.first()
    }

    /// 权限已解决（用户应答 / 工具已开始 / 已结束）：面板下架并记入历史。
    pub fn resolve_permission(&mut self, tool_call_id: &str) {
        self.pending_permissions
            .retain(|p| p.tool_call_id != tool_call_id);
        self.responded_permissions.insert(tool_call_id);
    }

    /// bootstrap / 异步正文恢复挂起权限：**只补不换**。
    ///
    /// bootstrap 与实时流可能在同一窗口各投递一次，正文下载也可能晚到。
    /// 重复覆盖会把面板挪到队尾、改变 `active_permission()` 的优先级，所以这里
    /// 只在「内存里没有这个 id」时补一条；已解决的 id 同样不再入队。
    ///
    /// 返回是否真的补了面板。
    pub fn restore_permission_from_snapshot(&mut self, panel: PermissionPanel) -> bool {
        if self.responded_permissions.contains(&panel.tool_call_id) {
            return false;
        }
        if self
            .pending_permissions
            .iter()
            .any(|p| p.tool_call_id == panel.tool_call_id)
        {
            return false;
        }
        self.pending_permissions.push(panel);
        true
    }

    pub fn is_waiting_user(&self) -> bool {
        self.activity == Some(ActivityState::WaitingUser)
            || !self.pending_permissions.is_empty()
            || self.pending_ask.is_some()
    }

    /// 只读仅由 resync 状态决定：本地视图已知过期时不给写入口；
    /// 交互应答仍可继续。
    pub fn is_read_only(&self) -> bool {
        self.cursor.awaiting_resync
    }

    /// 状态栏标签（working / waiting / idle…）。
    pub fn activity_label(&self) -> String {
        if !self.pending_permissions.is_empty() {
            return "permission".into();
        }
        if self.pending_ask.is_some() {
            return "ask".into();
        }
        if let Some(s) = &self.streaming {
            return format!("{} · r{}", s.phase.label(), s.round_num);
        }
        match self.activity {
            Some(ActivityState::Running) => "working".into(),
            Some(ActivityState::WaitingUser) => "waiting_user".into(),
            Some(ActivityState::Cancelling) => "cancelling".into(),
            _ => "idle".into(),
        }
    }
}

/// 会话退出流式的统一收口。
pub fn tool_is_terminal(status: crate::protocol::ToolCallStatus) -> bool {
    use crate::protocol::ToolCallStatus as S;
    matches!(
        status,
        S::Succeeded | S::Failed | S::Cancelled | S::Indeterminate
    )
}

/// 会话退出流式的统一收口。
pub fn streaming_done(session: &mut SessionState, turn_id: Option<&str>) {
    let matches = match (&session.streaming, turn_id) {
        (Some(s), Some(t)) => s.turn_id == t,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if matches {
        session.streaming = None;
    }
}

/// 幽灵流式状态的宽限期。
///
/// daemon 侧 timeline `TurnOpened` 先于 conversation `TurnStarted` 发布
///（`agent/engine_input.rs`），但两条 SSE 通道独立投递仍可能反转；宽限期确保
/// "timeline 暂时还没出现这个 turn" 不被误判成 "turn 已终结"。
pub const STREAM_GHOST_GRACE: Duration = Duration::from_secs(2);

// v3 权威活动词表即本仓状态栏词表（`fact::ActivityState` 4 值：
// idle / running / waiting_user / cancelling）——恒等直用，不再映射。
// `waiting_user` 同时由挂起交互面板（permission / ask）判定，
// 见 [`SessionState::is_waiting_user`]。

/// 从 v3 `SessionState` 快照抽出本仓 `conversation` 缓存（只剩 model），
/// 另返回**最新** assistant block 的单次请求用量。
///
/// 换源口径：累计用量取 `SessionMeta.usage_totals`（后端唯一的聚合点，随
/// `session.list` 到达）；上下文窗口分母在 provider 目录（`App::context_limit`），
/// 不在本仓另存副本。
pub fn conversation_cache_from_snapshot(snapshot: &SessionSnapshot) -> ConversationCache {
    ConversationCache {
        model: snapshot
            .model_selection
            .as_ref()
            .map(|selection| format!("{}/{}", selection.provider_id, selection.model_id)),
    }
}

/// 把一帧**回合终态用量**并入会话累计（`TurnFinished.usage` 是权威单回合用量）。
///
/// RingingV3 没有独立的流中采样帧（V2 的 `UsageSampled` 已退役），HUD 的实时
/// 刷新改由 `ContextUsageObserved` 承担——那条事件只更新「当前请求」槽，不参与
/// 累计；累计只认终态，避免同一回合被重试重复累加。
pub fn accumulate_turn_usage(slot: &mut Option<UsageInfo>, turn: &UsageInfo) {
    let target = slot.get_or_insert_with(UsageInfo::default);
    target.input_tokens = target.input_tokens.saturating_add(turn.input_tokens);
    target.output_tokens = target.output_tokens.saturating_add(turn.output_tokens);
    target.cached_input_tokens = match (target.cached_input_tokens, turn.cached_input_tokens) {
        (Some(total), Some(part)) => Some(total.saturating_add(part)),
        (None, Some(part)) => Some(part),
        (total, None) => total,
    };
    target.reasoning_tokens = match (target.reasoning_tokens, turn.reasoning_tokens) {
        (Some(total), Some(part)) => Some(total.saturating_add(part)),
        (None, Some(part)) => Some(part),
        (total, None) => total,
    };
}

#[cfg(test)]
mod multi_select_tests {
    use super::*;

    fn question(multiple: bool) -> AskQuestion {
        AskQuestion {
            id: "q1".into(),
            question: "选哪些？".into(),
            options: vec!["甲".into(), "乙".into(), "丙".into()],
            allow_custom: true,
            multiple,
        }
    }

    /// **多选**：勾选多条全部回传（不退化成单选），自定义文本与预设项互斥。
    ///
    /// 反证：把 `collect_answers` 的多选分支删掉，第一条断言只剩一条答案；
    /// 把 `toggle_option` 的多选分支回退成单选，重复勾选第二条会覆盖第一条。
    #[test]
    fn multiple_choice_returns_every_selected_label() {
        let mut panel = AskPanel::new("i1".into(), AskMode::Single, vec![question(true)]);
        panel.toggle_option(0, 0);
        panel.toggle_option(0, 2);
        assert!(panel.is_selected(0, 0) && panel.is_selected(0, 2));
        let answers = panel.collect_answers().expect("两题都已作答");
        assert_eq!(
            answers,
            vec![("q1".to_string(), vec!["甲".to_string(), "丙".to_string()])]
        );

        // 再点一次取消勾选。
        panel.toggle_option(0, 0);
        let answers = panel.collect_answers().expect("还剩一条");
        assert_eq!(answers[0].1, vec!["丙".to_string()]);

        // 自定义文本优先于预设项。
        panel.customs[0] = "自己填的".into();
        let answers = panel.collect_answers().expect("自定义可作答");
        assert_eq!(answers[0].1, vec!["自己填的".to_string()]);
    }

    /// **单选**：与多选严格分开（勾第二个替换第一个，而不是累积）。
    #[test]
    fn single_choice_replaces_previous_selection() {
        let mut panel = AskPanel::new("i2".into(), AskMode::Single, vec![question(false)]);
        panel.select_option(0, 0);
        panel.select_option(0, 2);
        assert!(!panel.is_selected(0, 0), "单选不得累积");
        assert!(panel.is_selected(0, 2));
        assert_eq!(
            panel.collect_answers().expect("已作答"),
            vec![("q1".to_string(), vec!["丙".to_string()])]
        );
    }

    /// 未作答的多选问题必须在 `first_unanswered` 里被点到。
    #[test]
    fn empty_multiple_choice_counts_as_unanswered() {
        let panel = AskPanel::new("i3".into(), AskMode::Single, vec![question(true)]);
        assert_eq!(panel.first_unanswered(), Some(0));
    }
}

impl PermissionPanel {
    /// 从权威 `PermissionRequestView` 构造授权面板（**不再解析任何正文 JSON**）。
    ///
    /// RingingV3 把审批详情做成结构化字段直接随 `InteractionView` 下发
    /// （`PermissionRequestView`），前端只做薄投影——这是 `ADR-0042` 的
    /// 「开箱即渲染」：审批卡不需要二次取正文，也就没有解析失败这条失败路径。
    pub fn from_request_view(tool_call_id: &str, view: &PermissionRequestView) -> Self {
        Self {
            tool_call_id: tool_call_id.to_owned(),
            tool_name: if view.tool_name.is_empty() {
                "（未标注工具）".to_owned()
            } else {
                view.tool_name.clone()
            },
            action_summary: view.action_summary.clone(),
            reason: view.reason.clone(),
            paths: view.paths.clone(),
            category: permission_category_from_tag(&view.category),
            level: view.level,
            risk: permission_risk_from_tag(&view.risk),
            consequence: view.consequence.clone(),
            trust_folder: false,
            scroll: 0,
        }
    }
}

/// canonical permission body 的 `category` 字符串（snake_case）→ 面板枚举。
pub fn permission_category_from_tag(tag: &str) -> PermissionCategory {
    match tag {
        "write" => PermissionCategory::Write,
        "exec" => PermissionCategory::Exec,
        "net" => PermissionCategory::Net,
        _ => PermissionCategory::Read,
    }
}

/// canonical permission body 的 `risk` 字符串（snake_case）→ 面板枚举。
pub fn permission_risk_from_tag(tag: &str) -> PermissionRisk {
    match tag {
        "high" => PermissionRisk::High,
        "medium" => PermissionRisk::Medium,
        "low" => PermissionRisk::Low,
        _ => PermissionRisk::Medium,
    }
}

/// timeline（transcript 与 turn 生命周期权威）→ streaming 状态收敛。
///
/// 收敛矩阵（本函数是 "working 卡死" 的唯一自愈点）：
/// 1. 窗口内有 running turn：无状态则武装；状态指向别的 turn 则改指（漏 TurnStarted 兜底）。
/// 2. streaming 指向的 turn 在窗口内且已非 Running → 清除。终态条目（TurnSealed）
///    与对话终态事件走两条独立通道，任一方乱序/丢失都不允许把 UI 永久钉在 working。
/// 3. streaming 指向的 turn 已滑出尾部窗口且窗口非空 → 宽限后清除幽灵。
/// 4. 窗口为空（尚未装载 / 全新会话）→ 不动：信息不足，等事件或下一次 rebaseline。
pub fn sync_streaming_from_timeline(session: &mut SessionState) {
    sync_streaming_from_timeline_at(session, Instant::now());
}

/// [`sync_streaming_from_timeline`] 的可注入时钟版本（单测用）。
pub fn sync_streaming_from_timeline_at(session: &mut SessionState, now: Instant) {
    let running = session
        .timeline
        .running_turn_id()
        .map(|turn_id| turn_id.to_owned());
    match (
        session.streaming.as_ref().map(|s| s.turn_id.clone()),
        running,
    ) {
        (None, Some(turn_id)) => {
            session.streaming = Some(StreamingState {
                turn_id,
                phase: StreamPhase::Answering,
                round_num: 0,
                tool_name: None,
                armed_at: now,
            });
        }
        (Some(current), Some(turn_id)) if current != turn_id => {
            // 新 turn 已在窗口 running 而本地还指着旧 turn：会话事件丢失后的改指。
            if let Some(state) = session.streaming.as_mut() {
                state.turn_id = turn_id;
                state.armed_at = now;
            }
        }
        (Some(current), None) => match session.timeline.turn_running(&current) {
            // 权威终态：该 turn 已在窗口内 sealed/failed/cancelled。
            Some(false) => {
                session.streaming = None;
                clear_busy_activity(session);
            }
            // 不在窗口：尾部窗口已淘汰它（窗口非空即有更新的 turn）→ 宽限后清幽灵。
            None if !session.timeline.turns.is_empty()
                && session
                    .streaming
                    .as_ref()
                    .is_some_and(|s| now.duration_since(s.armed_at) >= STREAM_GHOST_GRACE) =>
            {
                session.streaming = None;
                clear_busy_activity(session);
            }
            _ => {}
        },
        _ => {}
    }
}

/// timeline 已证伪 busy：把残留的 Running 降级为 Idle。
///
/// 只在 timeline 给出"无 running turn"证据时调用——daemon 真的卡在流式中时
/// timeline 仍是 Running，此处不会说谎（两类 "working" 因此可区分）。
fn clear_busy_activity(session: &mut SessionState) {
    if session.activity == Some(ActivityState::Running) {
        session.activity = Some(ActivityState::Idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_str_keeps_paste_newlines() {
        let mut c = Composer::default();
        c.insert_str("第一行\n第二行\r\n第三行");
        assert_eq!(c.value().lines().count(), 3);
        assert!(c.value().starts_with("第一行\n第二行\n第三行"));
    }

    // ───────────── 平滑滚动 tween（wheel 视觉偏移收敛） ─────────────

    #[test]
    fn scroll_to_glides_from_visual_start_toward_target() {
        let mut scroll = ScrollState {
            follow: false,
            offset: 10,
            tween: None,
        };
        // 连续滚动以**视觉值**为起点：再滚 30 行，目标 40，起点仍是 10。
        scroll.scroll_to(40);
        assert!(scroll.tween_active(), "tween 进行中");
        let visual = scroll.visual_offset();
        assert!(
            (10..=40).contains(&visual),
            "视觉偏移必须在起点与目标之间：{visual}"
        );
    }

    #[test]
    fn scroll_tween_converges_and_then_reports_offset() {
        let mut scroll = ScrollState {
            follow: false,
            offset: 5,
            tween: None,
        };
        scroll.scroll_to(25);
        // tween 时长 150ms；睡过窗口后视觉必须精确落到目标。
        std::thread::sleep(std::time::Duration::from_millis(170));
        assert!(!scroll.tween_active());
        assert_eq!(scroll.visual_offset(), 25);
    }

    /// 直接写 `offset` 的路径（跟随回零、clamp、滚动条等）不经过 tween：
    /// 视觉立即等于目标，既有语义与全部既有测试不受影响。
    #[test]
    fn direct_offset_writes_bypass_the_tween() {
        let mut scroll = ScrollState {
            follow: false,
            offset: 7,
            tween: None,
        };
        assert_eq!(scroll.visual_offset(), 7);
        assert!(!scroll.tween_active());
        // 同值 scroll_to 不产生 tween。
        scroll.scroll_to(7);
        assert!(scroll.tween.is_none());
    }

    #[test]
    fn scroll_to_same_target_is_a_noop() {
        let mut scroll = ScrollState::default();
        scroll.scroll_to(0);
        assert!(scroll.tween.is_none(), "目标与视觉相同不得起 tween");
    }

    // ───────────── streaming ↔ timeline 收敛（"working 卡死"回归） ─────────────

    use crate::app::transcript_view::TimelineTurnState;
    use crate::app::timeline_model::Turn;

    fn turn(id: &str, state: TimelineTurnState) -> Turn {
        Turn {
            thinking: Default::default(),
            turn_index: None,
            started_at_ms: None,
            turn_id: id.into(),
            user_text: "hi".into(),
            state,
            failure: None,
            // 夹具约定：封口必与终态同时出现（后端 `seal_turn_with_state`
            // 也是 `sealed = true` 与 `state = <终态>` 一同写入）。
            sealed: state != TimelineTurnState::Running,
            offloaded: false,
            rounds: Vec::new(),
        }
    }

    fn session_with(turns: Vec<Turn>, streaming: Option<(&str, Instant)>) -> SessionState {
        let mut session = SessionState::new("session".into());
        session.timeline.turns = turns;
        session.streaming = streaming.map(|(turn_id, armed_at)| StreamingState {
            turn_id: turn_id.into(),
            phase: StreamPhase::Answering,
            round_num: 0,
            tool_name: None,
            armed_at,
        });
        session
    }

    #[test]
    fn tool_expansion_toggles_only_existing_tool_blocks() {
        use crate::app::transcript_view::{
            TimelineBlockKind, TimelineBlockState, TimelineToolState,
        };
        use crate::app::timeline_model::{Block, Round, ToolCard};

        let mut s = SessionState::new("session".into());
        let mut turn = turn("t1", TimelineTurnState::Running);
        turn.rounds.push(Round {
            round_num: 0,
            sealed: false,
            is_final: false,
            blocks: vec![Block {
                block_id: "tool".into(),
                block_order: 0,
                kind: TimelineBlockKind::Tool,
                state: TimelineBlockState::Sealed,
                text: String::new(),
                tool: Some(ToolCard {
                    exit_code: None,
                    completed_at_ms: None,
                    tool_call_id: "call".into(),
                    name: "exec".into(),
                    state: TimelineToolState::Succeeded,
                    summary: Some("cargo test".into()),
                    args_json: None,
                    output: Some("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight".into()),
                    diff: None,
                    progress: String::new(),
                    progress_truncated: false,
                    progress_bytes_total: 0,
                    progress_stream: None,
                    metrics: None,
                    failure: None,
                    permission: None,
                    view: None,
                    stream_estimate: None,
                }),
                last_fragment: 0,
                rev: 1,
            }],
        });
        s.timeline.turns = vec![turn];

        assert!(s.toggle_tool_expanded("tool"));
        assert!(s.expanded_tools.contains("tool"));
        assert_eq!(s.expanded_tools_revision, 1);
        assert!(s.toggle_tool_expanded("tool"));
        assert!(!s.expanded_tools.contains("tool"));
        assert_eq!(s.expanded_tools_revision, 2);
        assert!(!s.toggle_tool_expanded("missing"));
        assert_eq!(s.expanded_tools_revision, 2, "未知 block 不得改版本");
    }

    #[test]
    fn thinking_expansion_toggles_only_reasoning_blocks() {
        use crate::app::transcript_view::{TimelineBlockKind, TimelineBlockState};
        use crate::app::timeline_model::{Block, Round};

        let mut s = SessionState::new("session".into());
        let mut turn = turn("t1", TimelineTurnState::Completed);
        turn.rounds.push(Round {
            round_num: 0,
            sealed: true,
            is_final: true,
            blocks: vec![Block {
                block_id: "thinking".into(),
                block_order: 0,
                kind: TimelineBlockKind::Reasoning,
                state: TimelineBlockState::Sealed,
                text: "first\nsecond".into(),
                tool: None,
                last_fragment: 0,
                rev: 1,
            }],
        });
        s.timeline.turns = vec![turn];

        assert!(s.toggle_thinking_expanded("thinking"));
        assert!(s.expanded_thinking.contains("thinking"));
        assert_eq!(s.expanded_thinking_revision, 1);
        assert!(s.toggle_thinking_expanded("thinking"));
        assert!(!s.expanded_thinking.contains("thinking"));
        assert!(!s.toggle_thinking_expanded("missing"));
        assert_eq!(s.expanded_thinking_revision, 2);
    }

    #[test]
    fn sealed_turn_clears_streaming_and_downgrades_busy_activity() {
        let now = Instant::now();
        let mut s = session_with(
            vec![turn("t1", TimelineTurnState::Completed)],
            Some(("t1", now - STREAM_GHOST_GRACE * 2)),
        );
        s.activity = Some(ActivityState::Running);
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(s.streaming.is_none(), "sealed turn must clear streaming");
        assert_eq!(
            s.activity,
            Some(ActivityState::Idle),
            "busy activity must be downgraded together with streaming"
        );
    }

    #[test]
    fn sealed_turn_converges_after_late_timeline_rearm() {
        // 旧 bug 的关键序列：TurnCompleted 已收口（streaming=None），但该 turn
        // 的终态条目尚未到达（模型仍 Running）→ 旧实现 (None, true) 会重新武装，
        // 且因 (Some, false) 分支不清理而永久停在 working。
        let now = Instant::now();
        let mut s = session_with(vec![turn("t1", TimelineTurnState::Running)], None);
        s.activity = Some(ActivityState::Running);
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(s.streaming.is_some(), "running turn still arms streaming");

        // TurnSealed 到达：权威终态必须把 UI 收敛回 idle。
        s.timeline.turns = vec![turn("t1", TimelineTurnState::Completed)];
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(
            s.streaming.is_none(),
            "sealed turn must converge back to idle"
        );
        assert_eq!(s.activity, Some(ActivityState::Idle));
    }

    #[test]
    fn ghost_turn_evicted_from_window_clears_after_grace() {
        let now = Instant::now();
        let mut s = session_with(
            vec![turn("t2", TimelineTurnState::Completed)],
            Some(("t1", now - STREAM_GHOST_GRACE - Duration::from_millis(1))),
        );
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(
            s.streaming.is_none(),
            "turn evicted from the tail window must not keep the UI busy"
        );
    }

    #[test]
    fn fresh_arm_survives_timeline_lag() {
        // TurnStarted 早于 timeline TurnOpened 到达（跨通道投递反转）：
        // 宽限期内不得被误判为幽灵。
        let now = Instant::now();
        let mut s = session_with(
            vec![turn("t9", TimelineTurnState::Completed)],
            Some(("t10", now)),
        );
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(
            s.streaming.is_some(),
            "freshly armed streaming must survive window lag"
        );
    }

    #[test]
    fn empty_window_is_not_evidence() {
        let now = Instant::now();
        let mut s = session_with(Vec::new(), Some(("t1", now - STREAM_GHOST_GRACE * 10)));
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(
            s.streaming.is_some(),
            "an empty timeline proves nothing about the turn"
        );
    }

    #[test]
    fn newer_running_turn_repoints_stale_streaming() {
        let now = Instant::now();
        let mut s = session_with(
            vec![turn("t2", TimelineTurnState::Running)],
            Some(("t1", now - STREAM_GHOST_GRACE * 2)),
        );
        sync_streaming_from_timeline_at(&mut s, now);
        assert_eq!(s.streaming.as_ref().map(|s| s.turn_id.as_str()), Some("t2"));
    }

    /// 回归（长会话 spinner 卡死）：窗口里更旧的 running 幽灵不得把 streaming
    /// 重新武装成 `answering`。
    ///
    /// 实测症状：长会话里模型完成最终作答后，输入框上方的思考动画仍在转、
    /// 状态栏仍写着 `answering · r0`。链路是 `running_turn_id()` 认了幽灵 →
    /// `(None, Some(ghost))` 分支凭空造出一个 `Answering` 的 streaming 状态。
    #[test]
    fn stale_older_running_ghost_does_not_rearm_streaming() {
        let now = Instant::now();
        let mut s = session_with(
            vec![
                turn("t1", TimelineTurnState::Running),   // 幽灵
                turn("t2", TimelineTurnState::Completed), // 当前回合已完成
            ],
            None,
        );
        sync_streaming_from_timeline_at(&mut s, now);
        assert!(s.streaming.is_none(), "幽灵不得重新武装 streaming");
        assert_eq!(s.activity_label(), "idle", "状态栏不得停在 answering");
    }

    // ───────────── 权限面板：已响应后不得被补投复活（幽灵面板回归） ─────────────

    fn perm(tool_call_id: &str) -> PermissionPanel {
        PermissionPanel {
            tool_call_id: tool_call_id.into(),
            tool_name: "bash".into(),
            action_summary: None,
            reason: String::new(),
            paths: Vec::new(),
            category: PermissionCategory::Read,
            level: 0,
            risk: PermissionRisk::Medium,
            consequence: String::new(),
            trust_folder: false,
            scroll: 0,
        }
    }

    #[test]
    fn permission_panel_from_request_view_keeps_approval_details() {
        // V3 把审批详情做成结构化字段随交互帧下发：面板构造不再解析任何 JSON
        //（旧 `from_interaction_body(bytes)` 的畸形/缺字段失败路径已退役）。
        let view = PermissionRequestView {
            tool_name: "exec".into(),
            action_summary: Some("run cargo test".into()),
            justification: None,
            reason: "需要执行命令".into(),
            paths: vec!["/tmp/workspace".into()],
            category: "exec".into(),
            level: 3,
            risk: "high".into(),
            consequence: "会运行本地测试".into(),
        };
        let panel = PermissionPanel::from_request_view("call_1", &view);
        assert_eq!(panel.tool_call_id, "call_1");
        assert_eq!(panel.tool_name, "exec");
        assert_eq!(panel.action_summary.as_deref(), Some("run cargo test"));
        assert_eq!(panel.reason, "需要执行命令");
        assert_eq!(panel.paths, ["/tmp/workspace"]);
        assert_eq!(panel.category, PermissionCategory::Exec);
        assert_eq!(panel.level, 3);
        assert_eq!(panel.risk, PermissionRisk::High);
        assert_eq!(panel.consequence, "会运行本地测试");
    }

    /// 回归：同一 tool_call_id 在已响应后不得重新入队。
    ///
    /// 证伪方式：去掉 `restore_permission_from_snapshot` 里的
    /// `responded_permissions.contains` 判断——已响应面板会复活。
    #[test]
    fn responded_permission_is_not_requeued() {
        let mut s = SessionState::new("session".into());
        assert!(s.restore_permission_from_snapshot(perm("c1")));
        s.resolve_permission("c1"); // 用户按 a/d 应答
        assert!(s.active_permission().is_none(), "应答后面板必须下架");

        assert!(
            !s.restore_permission_from_snapshot(perm("c1")),
            "已响应的 tool_call_id 不得重新入队"
        );
        assert!(s.active_permission().is_none(), "幽灵面板不许出现");
        assert_ne!(s.activity_label(), "permission");

        // 别的 tool_call 不受影响（集合是按 id 判定的，不是一刀切丢弃）。
        assert!(s.restore_permission_from_snapshot(perm("c2")));
        assert_eq!(
            s.active_permission().map(|p| p.tool_call_id.as_str()),
            Some("c2")
        );
    }

    /// 回归：真实事故序列——权限请求 → 工具已开始（面板下架）→ 权限请求补投到。
    #[test]
    fn late_permission_after_tool_started_does_not_resurrect_panel() {
        let mut s = SessionState::new("session".into());
        assert!(s.restore_permission_from_snapshot(perm("c1")));
        // ToolStarted / ToolFinished 走的就是 resolve_permission。
        s.resolve_permission("c1");
        assert!(
            !s.restore_permission_from_snapshot(perm("c1")),
            "补投必须被丢弃，否则它会挤掉真正该处理的 ask"
        );
        assert!(s.active_permission().is_none());
    }

    /// 反方向：没被解决过的同 id 重放只保留一个面板，且不改变队首优先级。
    #[test]
    fn same_tool_call_redelivery_keeps_existing_panel() {
        let mut s = SessionState::new("session".into());
        let mut original = perm("c1");
        original.reason = "原始理由".into();
        assert!(s.restore_permission_from_snapshot(original));
        let mut updated = perm("c1");
        updated.reason = "新的理由".into();
        assert!(!s.restore_permission_from_snapshot(updated));
        assert_eq!(
            s.pending_permissions.len(),
            1,
            "同一 tool_call 只留一个面板"
        );
        assert_eq!(
            s.active_permission().map(|p| p.reason.as_str()),
            Some("原始理由")
        );
    }

    /// 历史必须有界（否则长会话里 `responded_permissions` 无界增长）。
    ///
    /// 这里直接读私有字段（同模块单测），不额外暴露只为测试存在的 API。
    #[test]
    fn responded_history_is_bounded() {
        let mut hist = RespondedPermissions::default();
        let total = RespondedPermissions::CAP + 32;
        for i in 0..total {
            hist.insert(&format!("c{i}"));
        }
        assert_eq!(hist.seen.len(), RespondedPermissions::CAP, "容量必须封顶");
        assert!(
            hist.contains(&format!("c{}", total - 1)),
            "最新的 id 必须记住"
        );
        assert!(!hist.contains("c0"), "最旧的 id 被淘汰");
        let oldest_survivor = format!("c{}", total - RespondedPermissions::CAP);

        // 重复 insert 必须幂等：既不增长，也**不淘汰别的 id**。
        // （只断言 `seen.len()` 是恒真的——`seen` 是 HashSet，重复插入本就不会变大；
        // 判别力在顺序表上：把已存在的 id 当新条目 push 会挤掉最旧的幸存者。）
        hist.insert(&format!("c{}", total - 1));
        assert_eq!(hist.order.len(), RespondedPermissions::CAP, "顺序表不堆积");
        assert!(
            hist.contains(&oldest_survivor),
            "重复 insert 不得淘汰别的 id（{oldest_survivor} 被挤掉了）"
        );
    }

    /// 建议项 1（PR #20 二轮）：晚到的 bootstrap 快照「只补不换」。
    ///
    /// 证伪方式：允许重复 body 覆盖已有面板——「已有面板不覆盖」与
    /// 「详情不得被降级」两条断言同时变红。
    #[test]
    fn late_snapshot_never_downgrades_live_panels() {
        let mut s = SessionState::new("session".into());
        let mut live = perm("c1");
        live.reason = "需要写文件".into();
        live.risk = PermissionRisk::High;
        assert!(s.restore_permission_from_snapshot(live));
        assert!(s.restore_permission_from_snapshot(perm("c2")));

        // 快照晚到：只带 c1，且只有「（恢复中）」占位详情。
        let mut snapshot = perm("c1");
        snapshot.tool_name = "（恢复中）".into();
        snapshot.reason = String::new();
        assert!(
            !s.restore_permission_from_snapshot(snapshot),
            "已有面板不得被快照覆盖"
        );
        assert_eq!(s.pending_permissions.len(), 2, "快照里没有的条目不得被挤掉");
        assert_eq!(
            s.active_permission().map(|p| p.tool_call_id.as_str()),
            Some("c1"),
            "优先级（队首）不变"
        );
        assert_eq!(
            s.active_permission().map(|p| p.reason.as_str()),
            Some("需要写文件"),
            "详情不得被「（恢复中）」占位符降级"
        );
        assert_eq!(
            s.active_permission().map(|p| p.risk),
            Some(PermissionRisk::High)
        );

        // 快照里有、内存里没有的：补上（恢复语义仍然成立）。
        assert!(s.restore_permission_from_snapshot(perm("c9")));
        assert!(s.pending_permissions.iter().any(|p| p.tool_call_id == "c9"));
        // 已解决的 id 不被快照复活。
        s.resolve_permission("c9");
        assert!(!s.restore_permission_from_snapshot(perm("c9")));
    }
    /// workspace.list 条目镜像的 wire 形状闸：snake_case 字段，
    /// `order`/`session_ids`/`missing_dir` 可缺省（serde default）。
    #[test]
    fn workspace_entry_mirror_parses_daemon_wire() {
        let entry: WorkspaceEntry = serde_json::from_value(serde_json::json!({
            "id": "w1",
            "path": "D:/p1",
            "title": "p1",
            "order": 3,
            "session_ids": ["a", "b"],
            "missing_dir": true,
        }))
        .expect("完整条目可解析");
        assert_eq!(entry.id, "w1");
        assert_eq!(entry.order, 3);
        assert_eq!(entry.session_ids.len(), 2);
        assert!(entry.missing_dir);

        let minimal: WorkspaceEntry = serde_json::from_value(serde_json::json!({
            "id": "w2",
            "path": "D:/p2",
            "title": "",
        }))
        .expect("缺省字段可解析");
        assert_eq!(minimal.order, 0);
        assert!(minimal.session_ids.is_empty());
        assert!(!minimal.missing_dir);
    }
}

/// `/remote` 页的一次性配对邀请（邀请码 + 到期时刻）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairInvite {
    /// 邀请码（二维码正文，只在这一次下发）。
    pub code: String,
    /// 到期时刻（毫秒 Unix）。
    pub expires_at_ms: u64,
}
