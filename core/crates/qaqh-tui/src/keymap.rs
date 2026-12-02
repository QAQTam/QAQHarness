use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send,
    Newline,
    Quit,
    Cancel,
    NewSession,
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

pub fn resolve(key: KeyEvent, has_interaction: bool) -> Action {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('c') if ctrl => Action::Quit,
        KeyCode::Char('n') if ctrl => Action::NewSession,
        KeyCode::Char('t') if ctrl => Action::ToggleSidebar,
        KeyCode::Char('r') if ctrl => Action::ToggleReasoning,
        KeyCode::Char('h') if ctrl => Action::ToggleHelp,
        KeyCode::Char(ch) if alt && ch == '\n' => Action::Newline,
        KeyCode::Enter if alt => Action::Newline,
        KeyCode::Enter => {
            if has_interaction {
                Action::AcceptAsk
            } else {
                Action::Send
            }
        }
        KeyCode::Esc => {
            if has_interaction {
                Action::Dismiss
            } else {
                Action::Cancel
            }
        }
        KeyCode::Char('y') if has_interaction => Action::ApproveOnce,
        KeyCode::Char('a') if has_interaction => Action::ApproveSession,
        KeyCode::Char('n') if has_interaction => Action::Reject,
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