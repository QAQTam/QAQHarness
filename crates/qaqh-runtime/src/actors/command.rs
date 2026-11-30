
use qaqh_agent_runtime::session_input::SessionTurnInput;
use qaqh_ringing_v3::AskAnswer;

#[derive(Debug, Clone)]
pub enum InternalSessionCommand {

    SendInput(SessionTurnInput),

    CancelTurn { turn_id: Option<String> },

    Truncate { turn_id: String },

    RespondPermission {
        call_id: String,
        approved: bool,
        scope: qaqh_core_vocab::PermissionGrantScope,
    },

    RespondAsk {
        interaction_id: String,
        answers: Vec<AskAnswer>,
    },

    DismissAsk { interaction_id: String },

    ReloadConfig,
}
