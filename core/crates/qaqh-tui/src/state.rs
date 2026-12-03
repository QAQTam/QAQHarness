use std::collections::{HashMap, VecDeque};

use qaqh_protocol::{
    ActivityState, BlockId, ExecSessionId, ExecSessionSnapshot, InteractionId, InteractionView,
    SessionId, SessionSummary, ToolCallId, ToolCallStatus, TurnPhase, UsageInfo,
};

use crate::port::LinkMode;

pub const MAX_ENTRIES: usize = 500;
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_OUTPUT_TAIL: usize = 2048;
pub const MAX_EXEC_PREVIEW: usize = 2048;
pub const MAX_EXEC_SESSIONS: usize = 8;

pub fn push_bounded(target: &mut String, text: &str, cap: usize) {
    if text.is_empty() {
        return;
    }
    target.push_str(text);
    if target.len() <= cap {
        return;
    }
    let overshoot = target.len() - cap;
    let mut cut = overshoot;
    while cut < target.len() && !target.is_char_boundary(cut) {
        cut += 1;
    }
    target.drain(..cut);
}

pub fn truncate_bounded(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut start = text.len() - cap;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text.get(start..).unwrap_or_default().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EntryKey {
    Block(BlockId),
    Tool(ToolCallId),
    Interaction(InteractionId),
    Notice(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    User,
    Answer,
    Reasoning,
    Tool,
    Result,
    System,
    Handoff,
    Notice,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub key: EntryKey,
    pub kind: EntryKind,
    pub title: String,
    pub text: String,
    pub output_tail: String,
    pub status: Option<ToolCallStatus>,
    pub failed: bool,
    pub finished: bool,
    pub collapsed: bool,
    pub ord: u64,
}

impl Entry {
    pub fn new_entry(key: EntryKey, kind: EntryKind) -> Self {
        Self {
            key,
            kind,
            title: String::new(),
            text: String::new(),
            output_tail: String::new(),
            status: None,
            failed: false,
            finished: false,
            collapsed: kind == EntryKind::Reasoning,
            ord: 0,
        }
    }

    pub fn is_noise(&self) -> bool {
        self.collapsed && self.kind == EntryKind::Reasoning
    }
}

#[derive(Debug, Default)]
pub struct Timeline {
    order: VecDeque<EntryKey>,
    entries: HashMap<EntryKey, Entry>,
    notices: u64,
    pub appended_total: u64,
    pub evicted_total: u64,
}

impl Timeline {
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn order(&self) -> &VecDeque<EntryKey> {
        &self.order
    }

    pub fn get(&self, key: &EntryKey) -> Option<&Entry> {
        self.entries.get(key)
    }

    pub fn entry_mut(&mut self, key: &EntryKey) -> Option<&mut Entry> {
        self.entries.get_mut(key)
    }

    pub fn push(&mut self, mut entry: Entry) -> &mut Entry {
        if let EntryKey::Notice(_) = entry.key {
        } else if let Some(existing) = self.entries.get_mut(&entry.key) {
            if existing.title.is_empty() && !entry.title.is_empty() {
                existing.title = entry.title;
            }
            return existing;
        }
        self.appended_total += 1;
        entry.ord = self.appended_total;
        let key = entry.key.clone();
        self.order.push_back(key.clone());
        self.entries.insert(key.clone(), entry);
        self.trim();
        self.entries
            .get_mut(&key)
            .expect("entry was just inserted")
    }

    pub fn ensure(&mut self, key: EntryKey, kind: EntryKind) -> &mut Entry {
        if !self.entries.contains_key(&key) {
            self.push(Entry::new_entry(key.clone(), kind));
        }
        self.entries.get_mut(&key).expect("entry is present")
    }

    pub fn next_notice_key(&mut self) -> EntryKey {
        self.notices += 1;
        EntryKey::Notice(self.notices)
    }

    fn trim(&mut self) {
        while self.order.len() > MAX_ENTRIES {
            if let Some(oldest) = self.order.pop_front()
                && self.entries.remove(&oldest).is_some()
            {
                self.evicted_total += 1;
            }
        }
    }

    pub fn clear_terminal_output_tails(&mut self) {
        for key in self.order.iter() {
            if let Some(entry) = self.entries.get_mut(key)
                && entry.finished
            {
                entry.output_tail.clear();
            }
        }
    }

    pub fn toggle_reasoning_collapse(&mut self) {
        for key in self.order.iter() {
            if let Some(entry) = self.entries.get_mut(key)
                && entry.kind == EntryKind::Reasoning
            {
                entry.collapsed = !entry.collapsed;
            }
        }
    }

    pub fn render_window(&self, limit: usize) -> Vec<&Entry> {
        let skip = self.order.len().saturating_sub(limit);
        self.order
            .iter()
            .skip(skip)
            .filter_map(|key| self.entries.get(key))
            .collect()
    }
}

#[derive(Debug, Default, Clone)]
pub struct Composer {
    pub buffer: String,
    pub cursor: usize,
    pub history: Vec<String>,
    pub history_index: Option<usize>,
}

impl Composer {
    pub fn insert(&mut self, ch: char) {
        let byte = self.byte_at(self.cursor);
        self.buffer.insert(byte, ch);
        self.cursor += 1;
    }

    pub fn insert_str(&mut self, text: &str) {
        let byte = self.byte_at(self.cursor);
        self.buffer.insert_str(byte, text);
        self.cursor += text.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_at(self.cursor);
        let start = self.byte_at(self.cursor - 1);
        self.buffer.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.char_len() {
            return;
        }
        let end = self.byte_at(self.cursor + 1);
        let start = self.byte_at(self.cursor);
        self.buffer.replace_range(start..end, "");
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.char_len() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.char_len();
    }

    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.buffer);
        self.cursor = 0;
        self.history_index = None;
        if !text.trim().is_empty() {
            self.history.push(text.clone());
            if self.history.len() > 50 {
                self.history.remove(0);
            }
        }
        text
    }

    pub fn char_len(&self) -> usize {
        self.buffer.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.trim().is_empty()
    }

    pub fn recall_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_index = Some(index);
        self.buffer = self.history[index].clone();
        self.move_end();
    }

    fn byte_at(&self, chars: usize) -> usize {
        if chars == 0 {
            return 0;
        }
        self.buffer
            .char_indices()
            .nth(chars)
            .map(|(index, _)| index)
            .unwrap_or(self.buffer.len())
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExecPane {
    pub preview: String,
    pub status: String,
    pub finished: bool,
}

#[derive(Debug)]
pub struct AppState {
    pub mode: LinkMode,
    pub session_id: Option<SessionId>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub activity: ActivityState,
    pub phase: Option<TurnPhase>,
    pub timeline: Timeline,
    pub composer: Composer,
    pub sessions: Vec<SessionSummary>,
    pub session_index: usize,
    pub pending: Vec<InteractionView>,
    pub usage: Option<UsageInfo>,
    pub exec: HashMap<ExecSessionId, ExecPane>,
    pub scroll_from_bottom: usize,
    pub status: String,
    pub error: Option<String>,
    pub busy: bool,
    pub quit: bool,
    pub show_sidebar: bool,
    pub show_help: bool,
    pub frame: u64,
}

impl AppState {
    pub fn new(mode: LinkMode) -> Self {
        Self {
            mode,
            session_id: None,
            title: None,
            cwd: None,
            model: None,
            activity: ActivityState::Idle,
            phase: None,
            timeline: Timeline::default(),
            composer: Composer::default(),
            sessions: Vec::new(),
            session_index: 0,
            pending: Vec::new(),
            usage: None,
            exec: HashMap::new(),
            scroll_from_bottom: 0,
            status: String::new(),
            error: None,
            busy: false,
            quit: false,
            show_sidebar: true,
            show_help: false,
            frame: 0,
        }
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        let key = self.timeline.next_notice_key();
        let notice = self.timeline.push(Entry::new_entry(key, EntryKind::Notice));
        notice.text = text.into();
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.error = Some(text.clone());
        self.status = text;
    }

    pub fn active_interaction(&self) -> Option<&InteractionView> {
        self.pending.first()
    }

    pub fn clear_terminal_exec(&mut self) {
        for pane in self.exec.values_mut() {
            if pane.finished {
                pane.preview.clear();
            }
        }
    }

    pub fn record_exec(&mut self, snapshot: &ExecSessionSnapshot) {
        if self.exec.len() >= MAX_EXEC_SESSIONS
            && !self.exec.contains_key(&snapshot.exec_session_id)
            && let Some(oldest) = self
                .exec
                .iter()
                .find(|(_, pane)| pane.finished)
                .map(|(id, _)| id.clone())
        {
            self.exec.remove(&oldest);
        }
        let pane = self.exec.entry(snapshot.exec_session_id.clone()).or_default();
        pane.preview = truncate_bounded(&snapshot.output_preview, MAX_EXEC_PREVIEW);
        pane.status = format!("{:?}", snapshot.state);
        pane.finished = snapshot.finished_at_ms.is_some();
    }

    pub fn output_tails_empty(&self) -> bool {
        self.timeline
            .order()
            .iter()
            .filter_map(|key| self.timeline.get(key))
            .all(|entry| entry.output_tail.is_empty() || !entry.finished)
    }
}