//! 会话 → 外壳的低频投影:只有真正发生状态跳变才通知 `DaemonStore`。
//!
//! 流式吐字(`AnswerDelta` / `ReasoningDelta` / `ToolOutputDelta` / `ExecOutputDelta`
//! / `ToolArgumentsDelta`)只改时间线容器,由 `SessionStore` 自己重绘;
//! 外壳只关心会话 id、活动态、最近终态色调与全屏终端浮窗是否展开四个标量。

use qaqh_protocol::{ActivityState, SessionEvent, SessionId};

/// `DaemonStore` 渲染所需的极小投影(标量/枚举,零时间线容器)。
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SessionProjection {
    pub session_id: Option<SessionId>,
    pub activity: ActivityState,
    /// 最近终态回合色调:`Some(true)` 成功 / `Some(false)` 失败或中断 / `None` 无终态。
    pub turn_tone: Option<bool>,
    /// 全屏终端浮窗是否展开。
    pub terminal_expanded: bool,
}

impl SessionProjection {
    /// 从会话实体取当前投影标量(低频路径专用,勿在渲染热路径调用)。
    pub fn of(store: &crate::store::SessionStore) -> Self {
        Self {
            session_id: Some(store.session_id.clone()),
            activity: store.activity,
            turn_tone: store.last_turn_tone(),
            terminal_expanded: store.terminal_panel.is_expanded(),
        }
    }

    /// 吸收新投影;返回是否真的跳变(唯一允许外壳 `cx.notify()` 的条件)。
    pub fn absorb(&mut self, next: &Self) -> bool {
        if *self == *next {
            return false;
        }
        *self = next.clone();
        true
    }
}

/// 事件是否会改变投影标量。流式增量一律 `false`(外壳零连坐重绘)。
pub fn touches_projection(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::ActivityChanged { .. }
            | SessionEvent::TurnStarted { .. }
            | SessionEvent::TurnFinished { .. }
            | SessionEvent::SessionRemoved { .. }
    )
}
#[cfg(test)]
mod tests {
    use super::{SessionProjection, touches_projection};
    use qaqh_protocol::{
        ActivityState, BlockId, SessionEvent, SessionId, TurnId, TurnTerminal, UsageInfo,
    };

    fn session_id() -> SessionId {
        SessionId::new("ses_m3").expect("session id")
    }

    /// 宪法 #12 反证:500 帧流式吐字期间,外壳投影一次都不该被触碰。
    #[test]
    fn streaming_deltas_never_touch_projection() {
        let mut frames: Vec<SessionEvent> = Vec::new();
        for index in 0..250u64 {
            frames.push(SessionEvent::AnswerDelta {
                session_id: session_id(),
                block_id: BlockId::new(format!("blk_ans_{index:04}")).expect("block id"),
                text: "字".repeat(8),
            });
            frames.push(SessionEvent::ReasoningDelta {
                session_id: session_id(),
                block_id: BlockId::new(format!("blk_rzn_{index:04}")).expect("block id"),
                text: "思".repeat(8),
            });
        }
        let touching = frames
            .iter()
            .filter(|event| touches_projection(event))
            .count();
        assert_eq!(
            touching, 0,
            "流式吐字期间仍有 {touching} 帧连坐外壳投影"
        );

        let jumps = [
            SessionEvent::ActivityChanged {
                session_id: session_id(),
                activity: ActivityState::Running,
                current_turn_id: Some(TurnId::new("trn_000001").expect("turn id")),
            },
            SessionEvent::TurnFinished {
                session_id: session_id(),
                turn_id: TurnId::new("trn_000001").expect("turn id"),
                terminal: TurnTerminal::Completed,
                usage: UsageInfo::default(),
            },
            SessionEvent::SessionRemoved {
                session_id: session_id(),
            },
        ];
        for event in &jumps {
            assert!(
                touches_projection(event),
                "低频状态跳变被漏判:{event:?}"
            );
        }
    }

    #[test]
    fn projection_absorb_only_reports_real_jumps() {
        let mut projection = SessionProjection::default();
        let running = SessionProjection {
            session_id: Some(session_id()),
            activity: ActivityState::Running,
            turn_tone: None,
            terminal_expanded: false,
        };
        assert!(projection.absorb(&running), "首次跳变未上报");
        assert!(!projection.absorb(&running), "同值重复上报(连坐重绘源头)");
        let expanded = SessionProjection {
            terminal_expanded: true,
            ..running.clone()
        };
        assert!(projection.absorb(&expanded), "浮窗展开未上报");
        assert!(!projection.absorb(&expanded), "同值重复上报");
    }
}
