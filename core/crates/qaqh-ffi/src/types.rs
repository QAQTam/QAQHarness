use qaqh_protocol::{
    AskAnswer, BlockView, ContentRef, InteractionView, PermissionGrantScope, SessionEvent,
    SessionEventFrame, SessionSnapshot, SessionSummary, ToolCallView,
};
use tokio::sync::watch;

#[derive(uniffi::Record, Debug, Clone)]
pub struct HostHealth {
    pub uptime_ms: u64,
    pub peers: u32,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileSessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub archived: bool,
    pub updated_at_ms: u64,
}

impl From<SessionSummary> for MobileSessionSummary {
    fn from(s: SessionSummary) -> Self {
        Self {
            id: s.session_id.as_str().to_string(),
            title: s.title,
            cwd: s.cwd,
            archived: s.archived,
            updated_at_ms: s.updated_at_ms,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileBlockView {
    pub block_id: String,
    pub turn_id: Option<String>,
    pub ord: u64,
    pub kind: String,
    pub text: String,
    pub truncated: bool,
    pub tool_call_id: Option<String>,
    pub created_at_ms: u64,
    pub image_count: u32,
    pub attachment_count: u32,
}

impl From<BlockView> for MobileBlockView {
    fn from(b: BlockView) -> Self {
        let (text, truncated) = project_content_ref(b.content);
        let image_count = b.images.len().min(u32::MAX as usize) as u32;
        let attachment_count = b.attachments.len().min(u32::MAX as usize) as u32;
        Self {
            block_id: b.block_id.as_str().to_string(),
            turn_id: b.turn_id.map(|id| id.as_str().to_string()),
            ord: b.ord,
            kind: format!("{:?}", b.kind),
            text,
            truncated,
            tool_call_id: b.tool_call_id.map(|id| id.as_str().to_string()),
            created_at_ms: b.created_at_ms,
            image_count,
            attachment_count,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileToolCallView {
    pub tool_call_id: String,
    pub turn_id: Option<String>,
    pub tool_name: String,
    pub description: Option<String>,
    pub status: String,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub args_preview: Option<String>,
}

impl From<ToolCallView> for MobileToolCallView {
    fn from(t: ToolCallView) -> Self {
        Self {
            tool_call_id: t.tool_call_id.as_str().to_string(),
            turn_id: t.turn_id.map(|id| id.as_str().to_string()),
            tool_name: t.tool_name,
            description: t.description,
            status: format!("{:?}", t.status),
            started_at_ms: t.started_at_ms,
            finished_at_ms: t.finished_at_ms,
            args_preview: t.args.map(|c| project_content_ref(c).0),
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileInteractionView {
    pub interaction_id: String,
    pub turn_id: Option<String>,
    pub kind: String,
    pub tool_call_id: Option<String>,
    pub title: String,
    pub body: String,
    pub options: Vec<String>,
}

impl From<InteractionView> for MobileInteractionView {
    fn from(i: InteractionView) -> Self {
        Self {
            interaction_id: i.interaction_id.as_str().to_string(),
            turn_id: i.turn_id.map(|id| id.as_str().to_string()),
            kind: format!("{:?}", i.kind),
            tool_call_id: i.tool_call_id.map(|id| id.as_str().to_string()),
            title: i.title,
            body: i.body,
            options: i.options,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileSessionSnapshot {
    pub session_id: String,
    pub title: Option<String>,
    pub archived: bool,
    pub activity: String,
    pub timeline_epoch: u64,
    pub seq: u64,
    pub tail_blocks: Vec<MobileBlockView>,
    pub tool_calls: Vec<MobileToolCallView>,
    pub pending_interactions: Vec<MobileInteractionView>,
}

impl From<SessionSnapshot> for MobileSessionSnapshot {
    fn from(s: SessionSnapshot) -> Self {
        Self {
            session_id: s.session_id.as_str().to_string(),
            title: s.title,
            archived: s.archived,
            activity: format!("{:?}", s.activity),
            timeline_epoch: s.timeline_epoch,
            seq: s.seq,
            tail_blocks: s.tail_blocks.into_iter().map(Into::into).collect(),
            tool_calls: s.tool_calls.into_iter().map(Into::into).collect(),
            pending_interactions: s.pending_interactions.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(uniffi::Enum, Debug, Clone, Copy)]
pub enum MobilePermissionScope {
    Once,
    Session,
    Persistent,
}

impl From<MobilePermissionScope> for PermissionGrantScope {
    fn from(scope: MobilePermissionScope) -> Self {
        match scope {
            MobilePermissionScope::Once => Self::Once,
            MobilePermissionScope::Session => Self::Session,
            MobilePermissionScope::Persistent => Self::Persistent,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileAskAnswer {
    pub question_id: String,
    pub answers: Vec<String>,
}

impl From<MobileAskAnswer> for AskAnswer {
    fn from(a: MobileAskAnswer) -> Self {
        Self {
            question_id: a.question_id,
            answers: a.answers,
        }
    }
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct ProviderCatalogSnapshot {
    pub raw_json: String,
    pub revision: u64,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct SubscriptionAttached {
    pub attach_seq: u64,
    pub timeline_epoch: u64,
    pub gap: bool,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileUploadedBlob {
    pub hash_hex: String,
    pub len: u64,
    pub detected_image_mime: Option<String>,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileImageRef {
    pub hash_hex: String,
    pub len: u64,
    pub mime_type: String,
}

#[derive(uniffi::Enum, Debug, Clone)]
pub enum MobileSessionEvent {
    ActivityChanged {
        seq: u64,
        session_id: String,
        activity: String,
        current_turn_id: Option<String>,
    },
    TurnStarted {
        seq: u64,
        session_id: String,
        turn_id: String,
        input_id: Option<String>,
        started_at_ms: u64,
    },
    TurnFinished {
        seq: u64,
        session_id: String,
        turn_id: String,
        terminal: String,
    },
    AnswerDelta {
        seq: u64,
        session_id: String,
        block_id: String,
        text: String,
    },
    ReasoningDelta {
        seq: u64,
        session_id: String,
        block_id: String,
        text: String,
    },
    BlockFinal {
        seq: u64,
        session_id: String,
        block_id: String,
        text: String,
        truncated: bool,
    },
    TimelineAppended {
        seq: u64,
        session_id: String,
        block: MobileBlockView,
    },
    ToolCallUpdated {
        seq: u64,
        session_id: String,
        call: MobileToolCallView,
    },
    InteractionRequested {
        seq: u64,
        session_id: String,
        interaction: MobileInteractionView,
    },
    InteractionResolved {
        seq: u64,
        session_id: String,
        interaction_id: String,
        resolution: String,
    },
    PromptBlocked {
        seq: u64,
        session_id: String,
        reason: String,
    },
    ResyncRequired {
        seq: u64,
        session_id: String,
        reason: String,
        timeline_epoch: u64,
    },
    Other {
        seq: u64,
        kind: String,
    },
}

pub(crate) fn project_event_frame(frame: &SessionEventFrame) -> MobileSessionEvent {
    let seq = frame.meta.seq;
    match &frame.event {
        SessionEvent::ActivityChanged {
            session_id,
            activity,
            current_turn_id,
        } => MobileSessionEvent::ActivityChanged {
            seq,
            session_id: session_id.as_str().to_string(),
            activity: format!("{activity:?}"),
            current_turn_id: current_turn_id.as_ref().map(|id| id.as_str().to_string()),
        },
        SessionEvent::TurnStarted {
            session_id,
            turn_id,
            input_id,
            started_at_ms,
        } => MobileSessionEvent::TurnStarted {
            seq,
            session_id: session_id.as_str().to_string(),
            turn_id: turn_id.as_str().to_string(),
            input_id: input_id.as_ref().map(|id| id.as_str().to_string()),
            started_at_ms: *started_at_ms,
        },
        SessionEvent::TurnFinished {
            session_id,
            turn_id,
            terminal,
            ..
        } => MobileSessionEvent::TurnFinished {
            seq,
            session_id: session_id.as_str().to_string(),
            turn_id: turn_id.as_str().to_string(),
            terminal: format!("{terminal:?}"),
        },
        SessionEvent::AnswerDelta {
            session_id,
            block_id,
            text,
        } => MobileSessionEvent::AnswerDelta {
            seq,
            session_id: session_id.as_str().to_string(),
            block_id: block_id.as_str().to_string(),
            text: text.clone(),
        },
        SessionEvent::ReasoningDelta {
            session_id,
            block_id,
            text,
        } => MobileSessionEvent::ReasoningDelta {
            seq,
            session_id: session_id.as_str().to_string(),
            block_id: block_id.as_str().to_string(),
            text: text.clone(),
        },
        SessionEvent::BlockFinal {
            session_id,
            block_id,
            content,
        } => {
            let (text, truncated) = project_content_ref(content.clone());
            MobileSessionEvent::BlockFinal {
                seq,
                session_id: session_id.as_str().to_string(),
                block_id: block_id.as_str().to_string(),
                text,
                truncated,
            }
        }
        SessionEvent::TimelineAppended { session_id, block } => {
            MobileSessionEvent::TimelineAppended {
                seq,
                session_id: session_id.as_str().to_string(),
                block: (**block).clone().into(),
            }
        }
        SessionEvent::ToolCallUpdated { session_id, call } => MobileSessionEvent::ToolCallUpdated {
            seq,
            session_id: session_id.as_str().to_string(),
            call: (**call).clone().into(),
        },
        SessionEvent::InteractionRequested {
            session_id,
            interaction,
        } => MobileSessionEvent::InteractionRequested {
            seq,
            session_id: session_id.as_str().to_string(),
            interaction: (**interaction).clone().into(),
        },
        SessionEvent::InteractionResolved {
            session_id,
            interaction_id,
            resolution,
        } => MobileSessionEvent::InteractionResolved {
            seq,
            session_id: session_id.as_str().to_string(),
            interaction_id: interaction_id.as_str().to_string(),
            resolution: format!("{resolution:?}"),
        },
        SessionEvent::PromptBlocked { session_id, reason } => MobileSessionEvent::PromptBlocked {
            seq,
            session_id: session_id.as_str().to_string(),
            reason: reason.clone(),
        },
        SessionEvent::ResyncRequired {
            session_id,
            reason,
            timeline_epoch,
        } => MobileSessionEvent::ResyncRequired {
            seq,
            session_id: session_id.as_str().to_string(),
            reason: format!("{reason:?}"),
            timeline_epoch: *timeline_epoch,
        },
        other => MobileSessionEvent::Other {
            seq,
            kind: format!("{other:?}"),
        },
    }
}

#[uniffi::export(callback_interface)]
pub trait MobileEventListener: Send + Sync + 'static {
    fn on_attached(&self, info: SubscriptionAttached);
    fn on_event(&self, event: MobileSessionEvent);
    fn on_closed(&self, reason: String);
}

#[derive(uniffi::Object)]
pub struct MobileSubscription {
    cancel: watch::Sender<bool>,
}

impl MobileSubscription {
    pub(crate) fn new(cancel: watch::Sender<bool>) -> Self {
        Self { cancel }
    }
}

#[uniffi::export]
impl MobileSubscription {
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }
}

impl Drop for MobileSubscription {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}

fn project_content_ref(content: ContentRef) -> (String, bool) {
    match content {
        ContentRef::Inline { text } => (text, false),
        ContentRef::Windowed { preview, .. } => (preview, true),
        ContentRef::Blob { hash, .. } => (format!("[blob:{hash}]"), true),
    }
}
