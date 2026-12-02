use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest, ControlRequest, ControlResponse, InputId,
    InteractionId, ModelSelection, ModelSelectionOptions, PermissionGrantScope, SessionEvent,
    SessionEventFrame, SessionId, SessionRequest, SessionResponse, SessionSnapshot, SessionSummary,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::keymap::{self, Action};
use crate::paste_guard;
use crate::port::CoreLink;
use crate::state::AppState;
use crate::theme::Theme;
use crate::widgets;

const FRAME_BUDGET: Duration = Duration::from_millis(33);
const TAIL_BLOCKS: u32 = 200;
const TAIL_TURNS: u32 = 40;

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error("terminal error: {0}")]
    Terminal(#[from] std::io::Error),
}

#[derive(Debug, Clone, Default)]
pub struct TuiOptions {
    pub session: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
}

pub enum UiRequest {
    OpenSession(SessionId),
    CreateSession,
    Prompt(String),
    CancelTurn,
    Interaction(InteractionId, CommandInteractionResolution),
    Shutdown,
}

pub enum UiUpdate {
    Sessions(Vec<SessionSummary>),
    Snapshot(Box<SessionSnapshot>),
    Event(Arc<SessionEventFrame>),
    Error(String),
    Info(String),
    Stopped,
}

pub fn run(
    handle: tokio::runtime::Handle,
    link: Arc<dyn CoreLink>,
    options: TuiOptions,
) -> Result<(), TuiError> {
    let (request_tx, request_rx) = mpsc::unbounded_channel();
    let (update_tx, update_rx) = std::sync::mpsc::channel();
    let mut state = AppState::new(link.mode());
    state.cwd = options.cwd.clone();
    state.model = options.model.clone();
    state.status = "connecting".to_string();

    let bridge_link = Arc::clone(&link);
    let bridge = handle.spawn(async move {
        bridge_loop(bridge_link, request_rx, update_tx, options).await;
    });

    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    let theme = Theme::resolve();
    let mut last_draw = Instant::now();
    let mut result = Ok(());

    loop {
        while let Ok(update) = update_rx.try_recv() {
            apply_update(&mut state, update);
        }
        if state.quit {
            break;
        }
        let timeout = FRAME_BUDGET.saturating_sub(last_draw.elapsed());
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    handle_key(&mut state, key, &request_tx);
                }
                Event::Paste(text) => {
                    let (text, truncated) = paste_guard::sanitize(&text);
                    state.composer.insert_str(&text);
                    if truncated {
                        state.status = "paste truncated to 64 KiB".to_string();
                    }
                }
                _ => {}
            }
        }
        if last_draw.elapsed() >= FRAME_BUDGET || state.quit {
            last_draw = Instant::now();
            if let Err(error) = terminal.draw(|frame| widgets::draw(frame, &state, &theme)) {
                result = Err(TuiError::Terminal(error));
                break;
            }
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    let _ = request_tx.send(UiRequest::Shutdown);
    bridge.abort();
    result
}

fn apply_update(state: &mut AppState, update: UiUpdate) {
    match update {
        UiUpdate::Sessions(sessions) => {
            state.sessions = sessions;
        }
        UiUpdate::Snapshot(snapshot) => {
            crate::reducer::apply_snapshot(state, &snapshot);
            state.status = format!("session {}", snapshot.session_id);
        }
        UiUpdate::Event(frame) => {
            crate::reducer::apply_event(state, &frame);
        }
        UiUpdate::Error(error) => state.fail(error),
        UiUpdate::Info(info) => state.status = info,
        UiUpdate::Stopped => state.busy = false,
    }
}

fn handle_key(
    state: &mut AppState,
    key: crossterm::event::KeyEvent,
    request_tx: &mpsc::UnboundedSender<UiRequest>,
) {
    let interaction = state.active_interaction().cloned();
    match keymap::resolve(key, interaction.is_some()) {
        Action::Quit => state.quit = true,
        Action::Send => {
            if !state.composer.is_empty() && !state.busy {
                let text = state.composer.take();
                let _ = request_tx.send(UiRequest::Prompt(text));
                state.busy = true;
            }
        }
        Action::Newline => state.composer.insert('\n'),
        Action::Cancel => {
            if state.busy {
                let _ = request_tx.send(UiRequest::CancelTurn);
            }
            state.show_help = false;
        }
        Action::NewSession => {
            let _ = request_tx.send(UiRequest::CreateSession);
        }
        Action::ToggleSidebar => state.show_sidebar = !state.show_sidebar,
        Action::ToggleHelp => state.show_help = !state.show_help,
        Action::ToggleReasoning => state.timeline.toggle_reasoning_collapse(),
        Action::ScrollUp => state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(5),
        Action::ScrollDown => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(5);
        }
        Action::ApproveOnce => {
            if let Some(interaction) = interaction {
                let _ = request_tx.send(UiRequest::Interaction(
                    interaction.interaction_id,
                    CommandInteractionResolution::Approve {
                        scope: PermissionGrantScope::Once,
                    },
                ));
            }
        }
        Action::ApproveSession => {
            if let Some(interaction) = interaction {
                let _ = request_tx.send(UiRequest::Interaction(
                    interaction.interaction_id,
                    CommandInteractionResolution::Approve {
                        scope: PermissionGrantScope::Session,
                    },
                ));
            }
        }
        Action::Reject => {
            if let Some(interaction) = interaction {
                let _ = request_tx.send(UiRequest::Interaction(
                    interaction.interaction_id,
                    CommandInteractionResolution::Reject {
                        text: "rejected in terminal UI".to_string(),
                    },
                ));
            }
        }
        Action::Dismiss => {
            if let Some(interaction) = interaction {
                let _ = request_tx.send(UiRequest::Interaction(
                    interaction.interaction_id,
                    CommandInteractionResolution::Dismiss,
                ));
            }
        }
        Action::AcceptAsk => {
            let Some(interaction) = interaction else {
                return;
            };
            if interaction.questions.len() == 1 && !state.composer.is_empty() {
                let answer = state.composer.take();
                let _ = request_tx.send(UiRequest::Interaction(
                    interaction.interaction_id,
                    CommandInteractionResolution::Answer {
                        answers: vec![qaqh_protocol::AskAnswer {
                            question_id: interaction.questions[0].id.clone(),
                            answers: vec![answer],
                        }],
                    },
                ));
            } else {
                state.notice("multi-question Ask must be answered in the desktop app");
            }
        }
        Action::Insert(ch) => state.composer.insert(ch),
        Action::Backspace => state.composer.backspace(),
        Action::Delete => state.composer.delete(),
        Action::MoveLeft => state.composer.move_left(),
        Action::MoveRight => state.composer.move_right(),
        Action::MoveHome => state.composer.move_home(),
        Action::MoveEnd => state.composer.move_end(),
        Action::PreviousPrompt => state.composer.recall_previous(),
        Action::None => {}
    }
}

async fn bridge_loop(
    link: Arc<dyn CoreLink>,
    mut requests: mpsc::UnboundedReceiver<UiRequest>,
    updates: std::sync::mpsc::Sender<UiUpdate>,
    options: TuiOptions,
) {
    let mut session: Option<SessionId> = None;
    let mut pump: Option<tokio::task::JoinHandle<()>> = None;
    if let Err(error) = bootstrap(&link, &updates, &mut session, &mut pump, &options).await {
        let _ = updates.send(UiUpdate::Error(error));
    }
    while let Some(request) = requests.recv().await {
        match request {
            UiRequest::CreateSession => match create_session(&link, &options).await {
                Ok(summary) => {
                    let _ = updates.send(UiUpdate::Info(format!(
                        "created session {}",
                        summary.session_id
                    )));
                    if let Err(error) =
                        open_session(&link, &updates, &mut session, &mut pump, summary.session_id)
                            .await
                    {
                        let _ = updates.send(UiUpdate::Error(error));
                    }
                }
                Err(error) => {
                    let _ = updates.send(UiUpdate::Error(error));
                }
            },
            UiRequest::OpenSession(id) => {
                if let Err(error) = open_session(&link, &updates, &mut session, &mut pump, id).await {
                    let _ = updates.send(UiUpdate::Error(error));
                }
            }
            UiRequest::Prompt(text) => {
                let Some(id) = session.clone() else {
                    let _ = updates.send(UiUpdate::Error("no session selected".to_string()));
                    continue;
                };
                let input_id = match InputId::new(format!("IN-{}", unique_suffix())) {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = updates.send(UiUpdate::Error(error.to_string()));
                        continue;
                    }
                };
                let request = ControlRequest::Command(CommandRequest::SendPrompt {
                    session_id: id,
                    input_id,
                    text,
                    attachments: Vec::new(),
                    images: Vec::new(),
                });
                if let Err(error) = link.call(request).await {
                    let _ = updates.send(UiUpdate::Error(error.to_string()));
                }
            }
            UiRequest::CancelTurn => {
                if let Some(id) = session.clone() {
                    let request =
                        ControlRequest::Command(CommandRequest::CancelTurn { session_id: id });
                    if let Err(error) = link.call(request).await {
                        let _ = updates.send(UiUpdate::Error(error.to_string()));
                    }
                }
            }
            UiRequest::Interaction(interaction_id, resolution) => {
                let Some(id) = session.clone() else {
                    continue;
                };
                let request = ControlRequest::Command(CommandRequest::RespondInteraction {
                    session_id: id,
                    interaction_id,
                    resolution,
                });
                if let Err(error) = link.call(request).await {
                    let _ = updates.send(UiUpdate::Error(error.to_string()));
                }
            }
            UiRequest::Shutdown => break,
        }
    }
    if let Some(pump) = pump {
        pump.abort();
    }
}

async fn bootstrap(
    link: &Arc<dyn CoreLink>,
    updates: &std::sync::mpsc::Sender<UiUpdate>,
    session: &mut Option<SessionId>,
    pump: &mut Option<tokio::task::JoinHandle<()>>,
    options: &TuiOptions,
) -> Result<(), String> {
    let _ = updates.send(UiUpdate::Info("ready".to_string()));
    if let Some(raw) = options.session.as_deref() {
        let id = SessionId::new(raw).map_err(|error| error.to_string())?;
        return open_session(link, updates, session, pump, id).await;
    }
    let list = list_sessions(link).await?;
    let chosen = list.first().map(|summary| summary.session_id.clone());
    let _ = updates.send(UiUpdate::Sessions(list));
    match chosen {
        Some(id) => open_session(link, updates, session, pump, id).await,
        None => {
            let summary = create_session(link, options).await?;
            let _ = updates.send(UiUpdate::Sessions(vec![summary.clone()]));
            open_session(link, updates, session, pump, summary.session_id).await
        }
    }
}

async fn list_sessions(link: &Arc<dyn CoreLink>) -> Result<Vec<SessionSummary>, String> {
    let request = ControlRequest::Session(SessionRequest::List {
        include_archived: false,
    });
    match link.call(request).await {
        Ok(ControlResponse::Session(SessionResponse::Sessions(list))) => Ok(list),
        Ok(other) => Err(format!("unexpected session list reply: {other:?}")),
        Err(error) => Err(error.to_string()),
    }
}

async fn create_session(
    link: &Arc<dyn CoreLink>,
    options: &TuiOptions,
) -> Result<SessionSummary, String> {
    let model = options.model.as_ref().and_then(|raw| {
        let (provider, model) = raw.split_once('/')?;
        Some(ModelSelection {
            provider_id: provider.to_string(),
            model_id: model.to_string(),
            options: ModelSelectionOptions::default(),
        })
    });
    let request = ControlRequest::Session(SessionRequest::Create {
        title: None,
        cwd: options.cwd.clone(),
        tool_mode: None,
        model_selection: model,
        custom_tools: None,
        handoff_from: None,
    });
    match link.call(request).await {
        Ok(ControlResponse::Session(SessionResponse::Created(summary))) => Ok(summary),
        Ok(other) => Err(format!("unexpected create reply: {other:?}")),
        Err(error) => Err(error.to_string()),
    }
}

async fn open_session(
    link: &Arc<dyn CoreLink>,
    updates: &std::sync::mpsc::Sender<UiUpdate>,
    session: &mut Option<SessionId>,
    pump: &mut Option<tokio::task::JoinHandle<()>>,
    id: SessionId,
) -> Result<(), String> {
    if let Some(previous) = pump.take() {
        previous.abort();
    }
    *session = Some(id.clone());
    let request = ControlRequest::Session(SessionRequest::GetSessionSnapshot {
        session_id: id.clone(),
        tail_blocks: TAIL_BLOCKS,
        tail_turns: TAIL_TURNS,
    });
    let snapshot = match link.call(request).await {
        Ok(ControlResponse::Session(SessionResponse::Snapshot(snapshot))) => *snapshot,
        Ok(other) => return Err(format!("unexpected snapshot reply: {other:?}")),
        Err(error) => return Err(error.to_string()),
    };
    let since = snapshot.seq;
    let _ = updates.send(UiUpdate::Snapshot(Box::new(snapshot)));
    let subscription = match link.subscribe(id, since).await {
        Ok(subscription) => subscription,
        Err(error) => return Err(error.to_string()),
    };
    if subscription.gap {
        let _ = updates.send(UiUpdate::Error(
            "event cursor fell out of the replay window".to_string(),
        ));
    }
    for frame in subscription.replay {
        let _ = updates.send(UiUpdate::Event(frame));
    }
    let mut live = subscription.live;
    let sender = updates.clone();
    *pump = Some(tokio::spawn(async move {
        while let Some(frame) = live.recv().await {
            let terminal = matches!(frame.event, SessionEvent::TurnFinished { .. });
            if sender.send(UiUpdate::Event(frame)).is_err() {
                break;
            }
            if terminal {
                let _ = sender.send(UiUpdate::Stopped);
            }
        }
    }));
    Ok(())
}

fn unique_suffix() -> String {
    format!(
        "{}{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    )
}