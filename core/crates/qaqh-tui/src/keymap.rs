use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use qaqh_protocol::InteractionKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send,
    Newline,
    Quit,
    Cancel,
    NewSession,
    NextSession,
    PrevSession,
    ToggleSidebar,
    ToggleHelp,
    ToggleReasoning,
    ScrollUp,
    ScrollDown,
    ApproveOnce,
    ApproveSession,
    Reject,
    Dismiss,
    AcceptAsk,
    Insert(char),
    Backspace,
    Delete,
    MoveLeft,
    MoveRight,
    MoveHome,
    MoveEnd,
    PreviousPrompt,
    None,
}

pub fn resolve(key: KeyEvent, interaction: Option<InteractionKind>) -> Action {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let is_permission = interaction == Some(InteractionKind::Permission);
    let is_ask = interaction == Some(InteractionKind::Ask);
    match key.code {
        KeyCode::Char('c') if ctrl => Action::Quit,
        KeyCode::Char('n') if ctrl => Action::NewSession,
        KeyCode::Char('t') if ctrl => Action::ToggleSidebar,
        KeyCode::Char('r') if ctrl => Action::ToggleReasoning,
        KeyCode::Char('h') if ctrl => Action::ToggleHelp,
        KeyCode::Tab => Action::NextSession,
        KeyCode::BackTab => Action::PrevSession,
        KeyCode::Char(ch) if alt && ch == '\n' => Action::Newline,
        KeyCode::Enter if alt || shift => Action::Newline,
        KeyCode::Enter => {
            if is_ask {
                Action::AcceptAsk
            } else if is_permission {
                Action::None
            } else {
                Action::Send
            }
        }
        KeyCode::Esc => {
            if interaction.is_some() {
                Action::Dismiss
            } else {
                Action::Cancel
            }
        }
        KeyCode::Char('y') if is_permission => Action::ApproveOnce,
        KeyCode::Char('a') if is_permission => Action::ApproveSession,
        KeyCode::Char('n') if is_permission => Action::Reject,
        KeyCode::Char(ch) if !ctrl => Action::Insert(ch),
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete => Action::Delete,
        KeyCode::Left => Action::MoveLeft,
        KeyCode::Right => Action::MoveRight,
        KeyCode::Home => Action::MoveHome,
        KeyCode::End => Action::MoveEnd,
        KeyCode::Up => Action::PreviousPrompt,
        KeyCode::PageUp => Action::ScrollUp,
        KeyCode::PageDown => Action::ScrollDown,
        _ => Action::None,
    }
}