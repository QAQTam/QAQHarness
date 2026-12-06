use std::sync::Arc;

use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest, ControlRequest, ControlResponse, InputId,
    InteractionId, ModelSelection, ModelSelectionOptions, SessionEvent, SessionRequest,
    SessionResponse, SessionSummary, TurnId, TurnTerminal, UsageInfo,
};
use crate::link::{CoreLink, InProcessCoreLink, IpcCoreLink};
use crate::runtime::probe::{self, ProbeOutcome};
use crate::runtime::{BootOptions, CoreRuntime};

pub struct RunOptions {
    pub prompt: String,
    pub cwd: Option<String>,
    pub session: Option<String>,
    pub model: Option<String>,
    pub json: bool,
}

pub fn run(args: &[String]) -> i32 {
    let mut prompt: Option<String> = None;
    let mut options = RunOptions {
        prompt: String::new(),
        cwd: None,
        session: None,
        model: None,
        json: false,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => options.json = true,
            "--cwd" | "--session" | "--model" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("qaqh run: {} requires a value", args[index]);
                    return 2;
                };
                match args[index].as_str() {
                    "--cwd" => options.cwd = Some(value.clone()),
                    "--session" => options.session = Some(value.clone()),
                    _ => options.model = Some(value.clone()),
                }
                index += 1;
            }
            "--help" | "-h" => {
                print_usage();
                return 0;
            }
            other if other.starts_with("--") => {
                eprintln!("qaqh run: unknown flag {other}");
                return 2;
            }
            other => {
                if prompt.is_some() {
                    eprintln!("qaqh run: unexpected extra argument {other}");
                    return 2;
                }
                prompt = Some(other.to_string());
            }
        }
        index += 1;
    }
    let Some(prompt) = prompt else {
        print_usage();
        return 2;
    };
    options.prompt = prompt;
    match execute(options) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("qaqh run: {error}");
            1
        }
    }
}

fn print_usage() {
    println!("usage: qaqh run \"<prompt>\" [--cwd <dir>] [--session <id>] [--model <p/m>] [--json]");
}

fn execute(options: RunOptions) -> Result<i32, String> {
    let data_root = qaqh_config::platform::ensure_data_root().map_err(|error| error.to_string())?;
    let channel = crate::runtime::daemon_channel();
    let runtime = crate::cli::build_daemon_runtime().map_err(|error| error.to_string())?;
    match runtime.block_on(probe::probe(&data_root, &channel, "oneshot-probe")) {
        ProbeOutcome::Attached(client) => {
            let link: Arc<dyn CoreLink> = Arc::new(IpcCoreLink::new(client));
            runtime.block_on(run_turn(link, &options))
        }
        ProbeOutcome::NoCore(detail) => {
            log::info!("[oneshot] no running core ({detail}); booting in-process");
            let core = runtime
                .block_on(CoreRuntime::boot(BootOptions::embedded()))
                .map_err(|error| format!("boot in-process core: {error}"))?;
            let link: Arc<dyn CoreLink> = Arc::new(InProcessCoreLink::new(Arc::clone(&core)));
            let result = runtime.block_on(run_turn(link, &options));
            runtime.block_on(async {
                core.shutdown().await;
                qaqh_mcp::shutdown_global().await;
            });
            result
        }
    }
}

async fn run_turn(link: Arc<dyn CoreLink>, options: &RunOptions) -> Result<i32, String> {
    let session_id = match &options.session {
        Some(raw) => qaqh_protocol::SessionId::new(raw).map_err(|error| error.to_string())?,
        None => {
            let summary = create_session(&link, options).await?;
            summary.session_id
        }
    };
    let since = current_seq(&link, &session_id).await?;
    let subscription = link
        .subscribe(session_id.clone(), since)
        .await
        .map_err(|error| error.to_string())?;
    if subscription.gap {
        return Err("event cursor fell out of the replay window".to_string());
    }
    let input_id =
        InputId::new(format!("IN-{}", crate::server::random_hex())).map_err(|e| e.to_string())?;
    let request = ControlRequest::Command(CommandRequest::SendPrompt {
        session_id: session_id.clone(),
        input_id,
        text: options.prompt.clone(),
        attachments: Vec::new(),
        images: Vec::new(),
    });
    match link.call(request).await {
        Ok(ControlResponse::Command(_)) => {}
        Ok(other) => return Err(format!("unexpected prompt reply: {other:?}")),
        Err(error) => return Err(error.to_string()),
    }
    let mut live = subscription.live;
    let mut answers: std::collections::BTreeMap<qaqh_protocol::BlockId, String> =
        std::collections::BTreeMap::new();
    let mut reasonings: std::collections::BTreeMap<qaqh_protocol::BlockId, String> =
        std::collections::BTreeMap::new();
    let mut terminal: Option<(TurnId, TurnTerminal, UsageInfo)> = None;
    while let Some(frame) = live.recv().await {
        match &frame.event {
            SessionEvent::AnswerDelta { block_id, text, .. } => {
                answers.entry(block_id.clone()).or_default().push_str(text);
            }
            SessionEvent::ReasoningDelta { block_id, text, .. } => {
                reasonings.entry(block_id.clone()).or_default().push_str(text);
            }
            SessionEvent::TimelineAppended { block, .. } => match block.kind {
                qaqh_protocol::BlockKind::Answer => {
                    answers.insert(block.block_id.clone(), crate::sdk::inline_text(&block.content));
                }
                qaqh_protocol::BlockKind::Reasoning => {
                    reasonings
                        .insert(block.block_id.clone(), crate::sdk::inline_text(&block.content));
                }
                _ => {}
            },
            SessionEvent::BlockFinal {
                block_id, content, ..
            } => {
                if reasonings.contains_key(block_id) {
                    reasonings.insert(block_id.clone(), crate::sdk::inline_text(content));
                } else if answers.contains_key(block_id) {
                    answers.insert(block_id.clone(), crate::sdk::inline_text(content));
                }
            }
            SessionEvent::InteractionRequested { interaction, .. } => {
                let _ = link
                    .call(ControlRequest::Command(CommandRequest::RespondInteraction {
                        session_id: session_id.clone(),
                        interaction_id: interaction.interaction_id.clone(),
                        resolution: CommandInteractionResolution::Reject {
                            text: "one-shot mode cannot approve interactions".to_string(),
                        },
                    }))
                    .await;
                let _: Option<InteractionId> = None;
            }
            SessionEvent::PromptBlocked { reason, .. } => {
                return Err(format!("prompt blocked: {reason}"));
            }
            SessionEvent::TurnFinished {
                turn_id,
                terminal: finished,
                usage,
                ..
            } => {
                terminal = Some((turn_id.clone(), finished.clone(), usage.clone()));
                break;
            }
            _ => {}
        }
    }
    let Some((turn_id, finished, usage)) = terminal else {
        return Err("event stream closed before TurnFinished".to_string());
    };
    let answer = answers.into_values().collect::<Vec<_>>().join("\n\n");
    let reasoning = reasonings.into_values().collect::<Vec<_>>().join("\n\n");
    if options.json {
        let payload = serde_json::json!({
            "session_id": session_id.to_string(),
            "turn_id": turn_id.to_string(),
            "terminal": finished,
            "usage": {
                "input_tokens": usage.input_tokens,
                "output_tokens": usage.output_tokens,
                "cached_input_tokens": usage.cached_input_tokens,
                "reasoning_tokens": usage.reasoning_tokens,
            },
            "answer": answer,
            "reasoning": reasoning,
        });
        println!("{payload}");
    } else {
        print!("{answer}");
        if !answer.ends_with('\n') {
            println!();
        }
    }
    Ok(match finished {
        TurnTerminal::Completed => 0,
        TurnTerminal::Failed { code, message } => {
            eprintln!("qaqh run: turn failed ({code}): {message}");
            1
        }
        TurnTerminal::Cancelled { code } => {
            eprintln!("qaqh run: turn cancelled ({code})");
            1
        }
        TurnTerminal::Interrupted { code } => {
            eprintln!("qaqh run: turn interrupted ({code})");
            1
        }
    })
}

async fn create_session(
    link: &Arc<dyn CoreLink>,
    options: &RunOptions,
) -> Result<SessionSummary, String> {
    let model = match options.model.as_deref() {
        Some(raw) => {
            let Some((provider, model)) = raw.split_once('/') else {
                return Err(format!("invalid --model {raw:?}: expected provider/model"));
            };
            if provider.trim().is_empty() || model.trim().is_empty() {
                return Err(format!("invalid --model {raw:?}: expected provider/model"));
            }
            Some(ModelSelection {
                provider_id: provider.to_string(),
                model_id: model.to_string(),
                options: ModelSelectionOptions::default(),
            })
        }
        None => None,
    };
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

async fn current_seq(link: &Arc<dyn CoreLink>, session_id: &qaqh_protocol::SessionId) -> Result<u64, String> {
    link.current_seq(session_id.clone())
        .await
        .map_err(|error| error.to_string())
}