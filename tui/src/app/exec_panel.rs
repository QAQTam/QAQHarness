//! 运行中 exec 尾窗面板（ADR-0087 阶段一）。
//!
//! 只读、跟随尾窗、零终端模拟器：数据源是会话流上的 `ExecSessionUpdated`
//! （快照：command/state/exit_code/≤16 KiB `output_preview`）与
//! `ExecOutputDelta`（offset 增量 + `spilled`）。终态收敛到工具卡的既有
//! 终态渲染，面板只对「未结束」的存在。

use std::collections::BTreeMap;

use crate::protocol::{ExecOutcomeView, ExecSessionSnapshot, ExecSessionStateView};

/// 尾窗字节上限（与协议 `output_preview` 的 16 KiB 量级对齐）。
const TAIL_CAP: usize = 16 * 1024;

/// 一个 exec 会话的尾窗缓冲。
#[derive(Debug, Clone, Default)]
pub struct ExecPanelEntry {
    pub exec_session_id: String,
    pub command: String,
    pub finished: bool,
    pub exit_code: Option<i32>,
    pub tail: String,
    pub truncated: bool,
    pub spilled: bool,
    pub gap: bool,
    /// 本地期望的下一字节偏移（断流检测的基准）。
    expected_offset: u64,
    /// 是否已有本地缓冲（快照播种也算）；首帧增量不做 gap 判定。
    primed: bool,
}

/// 会话级 exec 面板模型。
#[derive(Debug, Clone, Default)]
pub struct ExecPanel {
    entries: BTreeMap<String, ExecPanelEntry>,
    /// 触达序（首见入队、更新挪尾）；`active` 取其中最新的未结束项。
    order: Vec<String>,
}

impl ExecPanel {
    fn touch(&mut self, exec_session_id: &str) -> &mut ExecPanelEntry {
        if !self.entries.contains_key(exec_session_id) {
            self.order.push(exec_session_id.to_owned());
            let entry = self
                .entries
                .entry(exec_session_id.to_owned())
                .or_default();
            entry.exec_session_id = exec_session_id.to_owned();
            return entry;
        }
        if let Some(pos) = self.order.iter().position(|id| id == exec_session_id) {
            let id = self.order.remove(pos);
            self.order.push(id);
        }
        self.entries.get_mut(exec_session_id).expect("entry exists")
    }

    /// 快照权威落账：命令/状态/退出码整帧刷新；本地无缓冲时播种尾窗预览
    /// （水位取快照 `next_offset`，后续增量从这里续）。终态条目保留在账本
    /// （面板隐藏由 `active()` 的未结束谓词决定），便于联调观测。
    pub fn upsert_snapshot(&mut self, snapshot: &ExecSessionSnapshot) {
        let id = snapshot.exec_session_id.as_str();
        let state = &snapshot.state;
        let finished = matches!(state, ExecSessionStateView::Finished { .. });
        let exit_code = match state {
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code },
            } => Some(*exit_code),
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Cancelled { exit_code, .. },
            } => *exit_code,
            _ => None,
        };
        let entry = self.touch(id);
        entry.command = snapshot.command.clone();
        entry.finished = finished;
        if exit_code.is_some() {
            entry.exit_code = exit_code;
        }
        if !entry.primed && !snapshot.output_preview.is_empty() {
            entry.tail = snapshot.output_preview.clone();
            entry.expected_offset = snapshot.next_offset;
            entry.primed = true;
        }
    }

    /// 增量续写：offset 断流（首帧之后）显式置 `gap`；尾窗按字节上限裁头。
    pub fn append_delta(
        &mut self,
        exec_session_id: &str,
        start_offset: u64,
        end_offset: u64,
        text: &str,
        spilled: bool,
    ) {
        let entry = self.touch(exec_session_id);
        entry.exec_session_id = exec_session_id.to_owned();
        if entry.primed && start_offset != entry.expected_offset {
            entry.gap = true;
        }
        entry.tail.push_str(text);
        if crate::app::timeline_model::retain_utf8_tail(&mut entry.tail, TAIL_CAP) {
            entry.truncated = true;
        }
        entry.expected_offset = end_offset;
        entry.primed = true;
        entry.spilled |= spilled;
    }

    /// 面板聚焦项：触达序里最新的未结束 exec；全部结束时 `None`（面板隐藏）。
    pub fn active(&self) -> Option<&ExecPanelEntry> {
        self.order
            .iter()
            .rev()
            .filter_map(|id| self.entries.get(id))
            .find(|entry| !entry.finished)
    }

    pub fn is_running(&self) -> bool {
        self.active().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ExecOutcomeView, ExecSessionId, ExecSessionStateView, SessionId};

    fn exec_id(raw: &str) -> ExecSessionId {
        ExecSessionId::new(raw).expect("exec session id")
    }

    fn snapshot(raw_id: &str, command: &str, state: ExecSessionStateView) -> ExecSessionSnapshot {
        ExecSessionSnapshot {
            exec_session_id: exec_id(raw_id),
            command: command.to_string(),
            tty: false,
            finished: matches!(state, ExecSessionStateView::Finished { .. }),
            exit_code: None,
            next_offset: 0,
            output: None,
            state,
            owner_session_id: SessionId::new("s1").expect("session id"),
            origin_turn_id: None,
            origin_call_id: None,
            cwd: None,
            started_at_ms: 1,
            finished_at_ms: None,
            output_preview: String::new(),
            preview_start_offset: 0,
            output_complete: true,
            capture_omitted_bytes: 0,
            stream_dropped_bytes: 0,
        }
    }

    /// **快照播种 + 增量续写**：preview 先落尾窗，增量按 offset 顺序续上。
    #[test]
    fn snapshot_seeds_tail_and_delta_appends() {
        let mut panel = ExecPanel::default();
        let mut snap = snapshot(
            "e1",
            "cargo test",
            ExecSessionStateView::Running,
        );
        snap.next_offset = 3;
        snap.output_preview = "abc".into();
        panel.upsert_snapshot(&snap);
        panel.append_delta("e1", 3, 6, "def", false);
        let entry = panel.active().expect("running entry");
        assert_eq!(entry.command, "cargo test");
        assert_eq!(entry.tail, "abcdef");
        assert!(!entry.gap);
    }

    /// **尾窗有界**：超限从头裁剪并置 `truncated`，绝不无界增长。
    #[test]
    fn tail_is_bounded_and_marks_truncation() {
        let mut panel = ExecPanel::default();
        panel.append_delta("e1", 0, u64::try_from(TAIL_CAP + 64).unwrap(), &"x".repeat(TAIL_CAP + 64), false);
        let entry = panel.active().expect("entry");
        assert!(entry.tail.chars().count() <= TAIL_CAP);
        assert!(entry.truncated, "超限必须显式标注");
    }

    /// **断流显式标注**：offset 不连续（首帧之后）置 `gap`，不静默拼接。
    #[test]
    fn offset_gap_is_flagged() {
        let mut panel = ExecPanel::default();
        panel.append_delta("e1", 0, 3, "abc", false);
        panel.append_delta("e1", 9, 12, "def", false);
        assert!(panel.active().expect("entry").gap);
    }

    /// **泄洪显式标注**（ADR-0035）：`spilled` 落到面板，不制造"还在流"的假象。
    #[test]
    fn spilled_is_surfaced() {
        let mut panel = ExecPanel::default();
        panel.append_delta("e1", 0, 3, "abc", true);
        assert!(panel.active().expect("entry").spilled);
    }

    /// **活跃选择**：取触达序最新的未结束项；全部结束 → 面板隐藏。
    #[test]
    fn active_prefers_newest_running_and_hides_when_all_finished() {
        let mut panel = ExecPanel::default();
        panel.upsert_snapshot(&snapshot("e1", "one", ExecSessionStateView::Running));
        panel.upsert_snapshot(&snapshot("e2", "two", ExecSessionStateView::Running));
        assert_eq!(panel.active().expect("newest").command, "two");

        panel.upsert_snapshot(&snapshot(
            "e2",
            "two",
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code: 0 },
            },
        ));
        assert_eq!(panel.active().expect("e1 still running").command, "one");

        panel.upsert_snapshot(&snapshot(
            "e1",
            "one",
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code: 3 },
            },
        ));
        assert!(panel.active().is_none(), "全部结束 → 面板隐藏");
        assert!(!panel.is_running());
    }

    /// **终态退出码进面板**：Finished 快照的 exit_code 必须可见。
    #[test]
    fn finish_sets_exit_code() {
        let mut panel = ExecPanel::default();
        panel.upsert_snapshot(&snapshot("e1", "one", ExecSessionStateView::Running));
        panel.upsert_snapshot(&snapshot(
            "e1",
            "one",
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code: 3 },
            },
        ));
        let entry = &panel.entries["e1"];
        assert!(entry.finished);
        assert_eq!(entry.exit_code, Some(3));
    }
}
