use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest, ControlRequest, ControlResponse, InputId,
    InteractionKind, InteractionView, ModelSelection, ModelSelectionOptions, PermissionGrantScope,
    SessionEvent, SessionId, SessionRequest, SessionResponse, SessionSummary, ToolMode, TurnId,
    TurnTerminal, UsageInfo,
};

use crate::link::{CoreLink, InProcessCoreLink, IpcCoreLink};
use crate::runtime::probe::{self, ProbeOutcome};
use crate::runtime::{BootOptions, CoreRuntime};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_BLOCKED: i32 = 3;
pub const EXIT_TIMEOUT: i32 = 124;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
    Jsonl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPolicy {
    ReadOnly,
    WorkspaceWrite,
    FullAuto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    pub prompt: String,
    pub cwd: Option<String>,
    pub session: Option<String>,
    pub handoff_from: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub tool_mode: Option<ToolMode>,
    pub custom_tools: Option<Vec<String>>,
    pub permission: PermissionPolicy,
    pub format: OutputFormat,
    pub output_file: Option<PathBuf>,
    pub timeout_secs: Option<u64>,
    pub ephemeral: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ParseOutcome {
    Run(RunOptions),
    Help,
}

#[derive(Debug, PartialEq, Eq)]
enum InteractionDecision {
    Approve {
        scope: PermissionGrantScope,
        reason: String,
    },
    Reject {
        reason: String,
    },
}

pub fn run(args: &[String]) -> i32 {
    let stdin_is_tty = std::io::stdin().is_terminal();
    let parsed = parse_args(args, stdin_is_tty, || {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map(|_| buf)
            .map_err(|error| format!("read stdin: {error}"))
    });
    let options = match parsed {
        Ok(ParseOutcome::Help) => {
            print_usage();
            return EXIT_OK;
        }
        Ok(ParseOutcome::Run(options)) => options,
        Err(error) => {
            if !error.is_empty() {
                eprintln!("qaqh run: {error}");
            }
            print_usage();
            return EXIT_USAGE;
        }
    };
    match execute(&options) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("qaqh run: {error}");
            EXIT_FAILURE
        }
    }
}

fn parse_args<F>(
    args: &[String],
    stdin_is_tty: bool,
    read_stdin: F,
) -> Result<ParseOutcome, String>
where
    F: FnOnce() -> Result<String, String>,
{
    let mut positional_prompt: Option<String> = None;
    let mut read_prompt_from_stdin = false;
    let mut cwd = None;
    let mut session = None;
    let mut handoff_from = None;
    let mut title = None;
    let mut model = None;
    let mut tool_mode: Option<ToolMode> = None;
    let mut custom_tools: Option<Vec<String>> = None;
    let mut permission = PermissionPolicy::ReadOnly;
    let mut format = OutputFormat::Text;
    let mut output_file = None;
    let mut timeout_secs = None;
    let mut ephemeral = false;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => return Ok(ParseOutcome::Help),
            "--json" => format = OutputFormat::Json,
            "--ephemeral" => ephemeral = true,
            "--format" => {
                let value = require_value(args, &mut index, "--format")?;
                format = match value.as_str() {
                    "text" => OutputFormat::Text,
                    "json" => OutputFormat::Json,
                    "jsonl" => OutputFormat::Jsonl,
                    other => {
                        return Err(format!(
                            "invalid --format {other:?}: expected text, json, or jsonl"
                        ));
                    }
                };
            }
            "--permission" => {
                let value = require_value(args, &mut index, "--permission")?;
                permission = match value.as_str() {
                    "read-only" => PermissionPolicy::ReadOnly,
                    "workspace-write" => PermissionPolicy::WorkspaceWrite,
                    "full-auto" => PermissionPolicy::FullAuto,
                    other => {
                        return Err(format!(
                            "invalid --permission {other:?}: expected read-only, workspace-write, or full-auto"
                        ));
                    }
                };
            }
            "--tool-mode" => {
                let value = require_value(args, &mut index, "--tool-mode")?;
                tool_mode = Some(match value.as_str() {
                    "core" => ToolMode::Core,
                    "standard" => ToolMode::Standard,
                    "custom" => ToolMode::Custom,
                    "ptc" => ToolMode::Ptc,
                    other => {
                        return Err(format!(
                            "invalid --tool-mode {other:?}: expected core, standard, custom, or ptc"
                        ));
                    }
                });
            }
            "--tools" => {
                let value = require_value(args, &mut index, "--tools")?;
                let list: Vec<String> = value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                if list.is_empty() {
                    return Err("--tools requires at least one tool name".to_string());
                }
                custom_tools = Some(list);
            }
            "--timeout" => {
                let value = require_value(args, &mut index, "--timeout")?;
                let secs: u64 = value
                    .parse()
                    .map_err(|_| format!("invalid --timeout {value:?}: expected positive integer seconds"))?;
                if secs == 0 {
                    return Err("--timeout must be greater than 0".to_string());
                }
                timeout_secs = Some(secs);
            }
            "-o" | "--output" => {
                let flag = args[index].as_str();
                let value = require_value(args, &mut index, flag)?;
                output_file = Some(PathBuf::from(value));
            }
            "--cwd" => cwd = Some(require_value(args, &mut index, "--cwd")?),
            "--session" => session = Some(require_value(args, &mut index, "--session")?),
            "--handoff-from" => {
                handoff_from = Some(require_value(args, &mut index, "--handoff-from")?);
            }
            "--title" => title = Some(require_value(args, &mut index, "--title")?),
            "--model" => model = Some(require_value(args, &mut index, "--model")?),
            "-" => {
                if positional_prompt.is_some() || read_prompt_from_stdin {
                    return Err("unexpected extra argument -".to_string());
                }
                read_prompt_from_stdin = true;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            other => {
                if positional_prompt.is_some() || read_prompt_from_stdin {
                    return Err(format!("unexpected extra argument {other}"));
                }
                positional_prompt = Some(other.to_string());
            }
        }
        index += 1;
    }

    if session.is_some() && handoff_from.is_some() {
        return Err("--session and --handoff-from cannot be combined".to_string());
    }
    if session.is_some() && ephemeral {
        return Err("--ephemeral cannot be used with an existing --session".to_string());
    }
    if custom_tools.is_some() {
        match tool_mode {
            None | Some(ToolMode::Custom) => tool_mode = Some(ToolMode::Custom),
            Some(other) => {
                return Err(format!(
                    "--tools cannot be combined with --tool-mode {other:?}"
                ));
            }
        }
    }

    let prompt = resolve_prompt(
        positional_prompt,
        read_prompt_from_stdin,
        stdin_is_tty,
        read_stdin,
    )?;

    Ok(ParseOutcome::Run(RunOptions {
        prompt,
        cwd,
        session,
        handoff_from,
        title,
        model,
        tool_mode,
        custom_tools,
        permission,
        format,
        output_file,
        timeout_secs,
        ephemeral,
    }))
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    let Some(value) = args.get(*index + 1) else {
        return Err(format!("{flag} requires a value"));
    };
    *index += 1;
    Ok(value.clone())
}

fn resolve_prompt<F>(
    positional: Option<String>,
    explicit_stdin: bool,
    stdin_is_tty: bool,
    read_stdin: F,
) -> Result<String, String>
where
    F: FnOnce() -> Result<String, String>,
{
    if explicit_stdin {
        let content = read_stdin()?;
        if content.trim().is_empty() {
            return Err("stdin prompt is empty".to_string());
        }
        return Ok(content);
    }
    match (positional, stdin_is_tty) {
        (Some(text), true) => Ok(text),
        (Some(text), false) => {
            let stdin_text = read_stdin()?;
            if stdin_text.trim().is_empty() {
                Ok(text)
            } else {
                Ok(format!("{}\n\n{text}", stdin_text.trim_end()))
            }
        }
        (None, false) => {
            let stdin_text = read_stdin()?;
            if stdin_text.trim().is_empty() {
                Err(String::new())
            } else {
                Ok(stdin_text)
            }
        }
        (None, true) => Err(String::new()),
    }
}

fn print_usage() {
    println!(
        "usage: qaqh run [<prompt> | -] [--cwd <dir>] [--session <id> | --handoff-from <id>]\n\
         \x20              [--title <text>] [--model <p/m>] [--tool-mode <core|standard|ptc>]\n\
         \x20              [--tools <t1,t2,...>] [--permission <read-only|workspace-write|full-auto>]\n\
         \x20              [--format <text|json|jsonl> | --json] [-o <file>] [--timeout <secs>] [--ephemeral]"
    );
}

fn decide_interaction(
    policy: PermissionPolicy,
    interaction: &InteractionView,
) -> InteractionDecision {
    if interaction.kind == InteractionKind::Ask {
        return InteractionDecision::Reject {
            reason: "non-interactive run mode cannot answer Ask prompts".to_string(),
        };
    }
    match policy {
        PermissionPolicy::ReadOnly => InteractionDecision::Reject {
            reason: "one-shot read-only mode rejects permission approval".to_string(),
        },
        PermissionPolicy::WorkspaceWrite => match interaction.permission.as_ref() {
            Some(perm)
                if matches!(perm.category.as_str(), "read" | "write")
                    && perm.justification.is_none() =>
            {
                InteractionDecision::Approve {
                    scope: PermissionGrantScope::Once,
                    reason: format!("auto-approved {} ({})", perm.tool_name, perm.category),
                }
            }
            Some(perm) => InteractionDecision::Reject {
                reason: format!(
                    "workspace-write mode rejects {} (category={}, escalated={})",
                    perm.tool_name,
                    perm.category,
                    perm.justification.is_some()
                ),
            },
            None => InteractionDecision::Reject {
                reason: "workspace-write mode rejects permission without structured metadata"
                    .to_string(),
            },
        },
        PermissionPolicy::FullAuto => InteractionDecision::Approve {
            scope: PermissionGrantScope::Once,
            reason: "auto-approved by full-auto policy".to_string(),
        },
    }
}

fn execute(options: &RunOptions) -> Result<i32, String> {
    let data_root =
        qaqh_config_schema::platform::ensure_data_root().map_err(|error| error.to_string())?;
    let channel = crate::runtime::daemon_channel();
    let runtime = crate::cli::build_daemon_runtime().map_err(|error| error.to_string())?;
    match runtime.block_on(probe::probe(&data_root, &channel, "oneshot-probe")) {
        ProbeOutcome::Attached(client) => {
            let link: Arc<dyn CoreLink> = Arc::new(IpcCoreLink::new(client));
            runtime.block_on(run_turn(link, options))
        }
        ProbeOutcome::NoCore(detail) => {
            log::info!("[oneshot] no running core ({detail}); booting in-process");
            let core = runtime
                .block_on(CoreRuntime::boot(BootOptions::embedded()))
                .map_err(|error| format!("boot in-process core: {error}"))?;
            let link: Arc<dyn CoreLink> = Arc::new(InProcessCoreLink::new(Arc::clone(&core)));
            let result = runtime.block_on(run_turn(link, options));
            runtime.block_on(async {
                core.shutdown().await;
                qaqh_mcp::shutdown_global().await;
            });
            result
        }
    }
}

async fn run_turn(link: Arc<dyn CoreLink>, options: &RunOptions) -> Result<i32, String> {
    let (session_id, created_session) = match &options.session {
        Some(raw) => (
            SessionId::new(raw).map_err(|error| error.to_string())?,
            false,
        ),
        None => {
            let summary = create_session(&link, options).await?;
            (summary.session_id, true)
        }
    };

    let outcome = run_turn_on_session(&link, &session_id, options).await;

    if options.ephemeral && created_session {
        let _ = link
            .call(ControlRequest::Session(SessionRequest::Delete {
                session_id: session_id.clone(),
            }))
            .await;
    }

    outcome
}

async fn run_turn_on_session(
    link: &Arc<dyn CoreLink>,
    session_id: &SessionId,
    options: &RunOptions,
) -> Result<i32, String> {
    if options.format == OutputFormat::Jsonl {
        emit_jsonl(&serde_json::json!({
            "type": "session",
            "session_id": session_id.to_string(),
        }));
    }

    let since = current_seq(link, session_id).await?;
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
    let mut blocked_reason: Option<String> = None;

    let drive = async {
        while let Some(frame) = live.recv().await {
            match &frame.event {
                SessionEvent::TurnStarted { turn_id, .. } => {
                    if options.format == OutputFormat::Jsonl {
                        emit_jsonl(&serde_json::json!({
                            "type": "turn_started",
                            "session_id": session_id.to_string(),
                            "turn_id": turn_id.to_string(),
                        }));
                    }
                }
                SessionEvent::ToolCallUpdated { call, .. } => {
                    if options.format == OutputFormat::Jsonl {
                        emit_jsonl(&serde_json::json!({
                            "type": "tool_call",
                            "tool_call_id": call.tool_call_id.to_string(),
                            "tool_name": call.tool_name,
                            "status": call.status,
                            "description": call.description,
                            "failure": call.failure,
                        }));
                    }
                }
                SessionEvent::AnswerDelta { block_id, text, .. } => {
                    answers.entry(block_id.clone()).or_default().push_str(text);
                    if options.format == OutputFormat::Jsonl {
                        emit_jsonl(&serde_json::json!({
                            "type": "answer_delta",
                            "block_id": block_id.to_string(),
                            "text": text,
                        }));
                    }
                }
                SessionEvent::ReasoningDelta { block_id, text, .. } => {
                    reasonings
                        .entry(block_id.clone())
                        .or_default()
                        .push_str(text);
                }
                SessionEvent::TimelineAppended { block, .. } => match block.kind {
                    qaqh_protocol::BlockKind::Answer => {
                        answers.insert(
                            block.block_id.clone(),
                            crate::sdk::inline_text(&block.content),
                        );
                    }
                    qaqh_protocol::BlockKind::Reasoning => {
                        reasonings.insert(
                            block.block_id.clone(),
                            crate::sdk::inline_text(&block.content),
                        );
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
                    let decision = decide_interaction(options.permission, interaction);
                    let (resolution, label, reason) = match decision {
                        InteractionDecision::Approve { scope, reason } => (
                            CommandInteractionResolution::Approve { scope },
                            "approved",
                            reason,
                        ),
                        InteractionDecision::Reject { reason } => (
                            CommandInteractionResolution::Reject {
                                text: reason.clone(),
                            },
                            "rejected",
                            reason,
                        ),
                    };
                    if options.format == OutputFormat::Jsonl {
                        emit_jsonl(&serde_json::json!({
                            "type": "interaction",
                            "interaction_id": interaction.interaction_id.to_string(),
                            "kind": format!("{:?}", interaction.kind),
                            "decision": label,
                            "reason": reason,
                        }));
                    }
                    let _ = link
                        .call(ControlRequest::Command(
                            CommandRequest::RespondInteraction {
                                session_id: session_id.clone(),
                                interaction_id: interaction.interaction_id.clone(),
                                resolution,
                            },
                        ))
                        .await;
                }
                SessionEvent::PromptBlocked { reason, .. } => {
                    blocked_reason = Some(reason.clone());
                    break;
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
    };

    if let Some(secs) = options.timeout_secs {
        if tokio::time::timeout(Duration::from_secs(secs), drive)
            .await
            .is_err()
        {
            let _ = link
                .call(ControlRequest::Command(CommandRequest::CancelTurn {
                    session_id: session_id.clone(),
                }))
                .await;
            if options.format == OutputFormat::Jsonl {
                emit_jsonl(&serde_json::json!({
                    "type": "timeout",
                    "session_id": session_id.to_string(),
                    "timeout_secs": secs,
                }));
            }
            eprintln!("qaqh run: timed out after {secs}s");
            return Ok(EXIT_TIMEOUT);
        }
    } else {
        drive.await;
    }

    if let Some(reason) = blocked_reason {
        if options.format == OutputFormat::Jsonl {
            emit_jsonl(&serde_json::json!({
                "type": "prompt_blocked",
                "session_id": session_id.to_string(),
                "reason": reason,
            }));
        }
        eprintln!("qaqh run: prompt blocked: {reason}");
        return Ok(EXIT_BLOCKED);
    }

    let Some((turn_id, finished, usage)) = terminal else {
        return Err("event stream closed before TurnFinished".to_string());
    };
    let answer = answers.into_values().collect::<Vec<_>>().join("\n\n");
    let reasoning = reasonings.into_values().collect::<Vec<_>>().join("\n\n");

    if let Some(path) = &options.output_file {
        std::fs::write(path, &answer)
            .map_err(|error| format!("write output file {}: {error}", path.display()))?;
    }

    match options.format {
        OutputFormat::Json => {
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
        }
        OutputFormat::Jsonl => {
            emit_jsonl(&serde_json::json!({
                "type": "turn_finished",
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
            }));
        }
        OutputFormat::Text => {
            print!("{answer}");
            if !answer.ends_with('\n') {
                println!();
            }
        }
    }

    Ok(match finished {
        TurnTerminal::Completed => EXIT_OK,
        TurnTerminal::Failed { code, message } => {
            eprintln!("qaqh run: turn failed ({code}): {message}");
            EXIT_FAILURE
        }
        TurnTerminal::Cancelled { code } => {
            eprintln!("qaqh run: turn cancelled ({code})");
            EXIT_FAILURE
        }
        TurnTerminal::Interrupted { code } => {
            eprintln!("qaqh run: turn interrupted ({code})");
            EXIT_FAILURE
        }
    })
}

fn emit_jsonl(value: &serde_json::Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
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
    let handoff_from = match options.handoff_from.as_deref() {
        Some(raw) => Some(SessionId::new(raw).map_err(|error| error.to_string())?),
        None => None,
    };
    let request = ControlRequest::Session(SessionRequest::Create {
        title: options.title.clone(),
        cwd: options.cwd.clone(),
        tool_mode: options.tool_mode,
        model_selection: model,
        custom_tools: options.custom_tools.clone(),
        handoff_from,
        backend: None,
    });
    match link.call(request).await {
        Ok(ControlResponse::Session(SessionResponse::Created(summary))) => Ok(summary),
        Ok(other) => Err(format!("unexpected create reply: {other:?}")),
        Err(error) => Err(error.to_string()),
    }
}

async fn current_seq(link: &Arc<dyn CoreLink>, session_id: &SessionId) -> Result<u64, String> {
    link.current_seq(session_id.clone())
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use qaqh_protocol::{InteractionId, PermissionRequestView};

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn permission_interaction(
        tool_name: &str,
        category: &str,
        justification: Option<&str>,
    ) -> InteractionView {
        InteractionView {
            interaction_id: InteractionId::new("INT-1").unwrap(),
            turn_id: None,
            kind: InteractionKind::Permission,
            tool_call_id: None,
            title: "approve".to_string(),
            body: "body".to_string(),
            options: Vec::new(),
            choices: Vec::new(),
            questions: Vec::new(),
            permission: Some(PermissionRequestView {
                tool_name: tool_name.to_string(),
                action_summary: None,
                justification: justification.map(ToOwned::to_owned),
                reason: "test".to_string(),
                paths: Vec::new(),
                category: category.to_string(),
                level: 2,
                risk: "medium".to_string(),
                consequence: "test".to_string(),
            }),
            auth: None,
            expires_at_ms: None,
        }
    }

    #[test]
    fn parse_supports_all_subagent_flags_and_piped_stdin() {
        let parsed = parse_args(
            &strings(&[
                "review this diff",
                "--cwd",
                "/repo",
                "--handoff-from",
                "SES-1",
                "--title",
                "subagent",
                "--model",
                "openai/gpt-5",
                "--tool-mode",
                "ptc",
                "--permission",
                "workspace-write",
                "--format",
                "jsonl",
                "-o",
                "/tmp/out.md",
                "--timeout",
                "90",
                "--ephemeral",
            ]),
            false,
            || Ok("diff --git a/foo b/foo\n".to_string()),
        )
        .unwrap();
        let ParseOutcome::Run(opts) = parsed else {
            panic!("expected Run");
        };
        assert_eq!(opts.prompt, "diff --git a/foo b/foo\n\nreview this diff");
        assert_eq!(opts.cwd.as_deref(), Some("/repo"));
        assert_eq!(opts.handoff_from.as_deref(), Some("SES-1"));
        assert_eq!(opts.title.as_deref(), Some("subagent"));
        assert_eq!(opts.tool_mode, Some(ToolMode::Ptc));
        assert_eq!(opts.permission, PermissionPolicy::WorkspaceWrite);
        assert_eq!(opts.format, OutputFormat::Jsonl);
        assert_eq!(opts.output_file, Some(PathBuf::from("/tmp/out.md")));
        assert_eq!(opts.timeout_secs, Some(90));
        assert!(opts.ephemeral);
    }

    #[test]
    fn parse_reads_explicit_stdin_dash_and_tools_implies_custom_mode() {
        let parsed = parse_args(
            &strings(&["-", "--tools", "read, grep , glob"]),
            true,
            || Ok("hello from pipe".to_string()),
        )
        .unwrap();
        let ParseOutcome::Run(opts) = parsed else {
            panic!("expected Run");
        };
        assert_eq!(opts.prompt, "hello from pipe");
        assert_eq!(opts.tool_mode, Some(ToolMode::Custom));
        assert_eq!(
            opts.custom_tools,
            Some(vec!["read".into(), "grep".into(), "glob".into()])
        );
    }

    #[test]
    fn parse_rejects_conflicting_and_invalid_flags_fail_closed() {
        assert!(
            parse_args(
                &strings(&["hi", "--session", "SES-1", "--ephemeral"]),
                true,
                || Ok(String::new())
            )
            .is_err()
        );
        assert!(
            parse_args(
                &strings(&["hi", "--session", "SES-1", "--handoff-from", "SES-2"]),
                true,
                || Ok(String::new())
            )
            .is_err()
        );
        assert!(
            parse_args(
                &strings(&["hi", "--tool-mode", "ptc", "--tools", "read"]),
                true,
                || Ok(String::new())
            )
            .is_err()
        );
        assert!(
            parse_args(&strings(&["hi", "--timeout", "0"]), true, || Ok(String::new())).is_err()
        );
        assert!(
            parse_args(&strings(&["hi", "--permission", "yolo"]), true, || Ok(String::new()))
                .is_err()
        );
        assert!(
            parse_args(&strings(&["-"]), true, || Ok("   \n".to_string())).is_err()
        );
    }

    #[test]
    fn permission_policy_enforces_fail_closed_boundaries() {
        let write_req = permission_interaction("write", "write", None);
        let exec_req = permission_interaction("exec_command", "exec", None);
        let escalated_write = permission_interaction("write", "write", Some("outside root"));
        let mut ask_req = permission_interaction("ask", "read", None);
        ask_req.kind = InteractionKind::Ask;

        assert!(matches!(
            decide_interaction(PermissionPolicy::ReadOnly, &write_req),
            InteractionDecision::Reject { .. }
        ));
        assert!(matches!(
            decide_interaction(PermissionPolicy::WorkspaceWrite, &write_req),
            InteractionDecision::Approve {
                scope: PermissionGrantScope::Once,
                ..
            }
        ));
        assert!(matches!(
            decide_interaction(PermissionPolicy::WorkspaceWrite, &exec_req),
            InteractionDecision::Reject { .. }
        ));
        assert!(matches!(
            decide_interaction(PermissionPolicy::WorkspaceWrite, &escalated_write),
            InteractionDecision::Reject { .. }
        ));
        assert!(matches!(
            decide_interaction(PermissionPolicy::FullAuto, &exec_req),
            InteractionDecision::Approve {
                scope: PermissionGrantScope::Once,
                ..
            }
        ));
        assert!(matches!(
            decide_interaction(PermissionPolicy::FullAuto, &ask_req),
            InteractionDecision::Reject { .. }
        ));
    }
}
