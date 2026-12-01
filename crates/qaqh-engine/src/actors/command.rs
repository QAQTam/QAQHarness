
use crate::session_input::SessionTurnInput;
use qaqh_protocol::AskAnswer;

#[derive(Debug, Clone)]
pub enum InternalSessionCommand {

    SendInput(SessionTurnInput),

    CancelTurn { turn_id: Option<String> },

    Truncate { turn_id: String },

    RespondPermission {
        call_id: String,
        approved: bool,
        scope: qaqh_protocol::PermissionGrantScope,
    },

    RespondAsk {
        interaction_id: String,
        answers: Vec<AskAnswer>,
    },

    DismissAsk { interaction_id: String },

    ReloadConfig,
}
