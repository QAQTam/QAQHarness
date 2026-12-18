use std::sync::Arc;

use crate::hard_standard::{EnvGuard, MockProvider, ScriptedReply};
use crate::link::{CoreLink, InProcessCoreLink, IpcCoreLink, LinkMode};
use crate::runtime::local::LocalClient;
use crate::runtime::{BootOptions, CoreRuntime};
use crate::sdk::{NewSession, QaqhCore};
use qaqh_protocol::{
    CommandRequest, ControlRequest, ControlResponse, InputId, SessionEvent, SessionRequest,
    SessionResponse,
};

pub(crate) fn text_turn(text: &str) -> Vec<ScriptedReply> {
    (0..6)
        .map(|_| {
            ScriptedReply::sse(
                vec![
                    ScriptedReply::text(text),
                    ScriptedReply::text(""),
                    ScriptedReply::chat_stop()[0].clone(),
                    ScriptedReply::chat_stop()[1].clone(),
                ],
                std::time::Duration::from_millis(1),
            )
        })
        .collect()
}

const TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

async fn with_timeout<F, T>(what: &str, future: F) -> T
where
    F: std::future::Future<Output = T>,
{
    match tokio::time::timeout(TEST_TIMEOUT, future).await {
        Ok(value) => value,
        Err(_) => panic!("{what} timed out after {}s", TEST_TIMEOUT.as_secs()),
    }
}

#[tokio::test]
async fn sdk_embed_run_turn_and_stream_turn_contract() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::acquire_test_root(dir.path());
    let provider = MockProvider::start(text_turn("你好，SDK")).await;
    let core = QaqhCore::open(dir.path()).await.expect("open sdk core");
    crate::hard_standard::seed_chat_provider(core.service(), &provider.url).await;
    let summary = core
        .create_session(NewSession {
            title: Some("sdk".to_string()),
            cwd: None,
            model: None,
        })
        .await
        .expect("create session");
    let outcome = with_timeout("sdk run_turn", core.run_turn(&summary.session_id, "ping"))
        .await
        .expect("run turn");
    assert!(outcome.terminal.is_success(), "turn must complete");
    assert!(
        outcome.answer.contains("你好，SDK"),
        "answer must carry the streamed text: {:?}",
        outcome.answer
    );
    assert_eq!(outcome.usage.output_tokens, 7);

    let mut stream = core
        .send_prompt(&summary.session_id, "second")
        .await
        .expect("stream turn");
    let (frames, finished) = with_timeout("sdk stream_turn", async {
        let mut frames = 0u32;
        let mut finished = false;
        while let Some(frame) = stream.next().await.expect("frame") {
            frames += 1;
            if matches!(frame.event, SessionEvent::TurnFinished { .. }) {
                finished = true;
            }
        }
        (frames, finished)
    })
    .await;
    assert!(frames > 0, "stream_turn must yield frames");
    assert!(finished, "stream_turn must observe TurnFinished");
    core.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn in_process_core_link_runs_turn_without_ipc_endpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::acquire_test_root(dir.path());
    let provider = MockProvider::start(text_turn("进程内直连")).await;
    let runtime = CoreRuntime::boot(BootOptions::embedded())
        .await
        .expect("boot core");
    crate::hard_standard::seed_chat_provider(runtime.service(), &provider.url).await;
    let link = Arc::new(InProcessCoreLink::new(Arc::clone(&runtime)));
    assert_eq!(CoreLink::mode(link.as_ref()), LinkMode::InProcess);

    let session = create_session_over_link(link.clone(), None).await;
    let since = link
        .current_seq(session.clone())
        .await
        .expect("current seq");
    let subscription = link
        .subscribe(session.clone(), since)
        .await
        .expect("subscribe");
    send_prompt(link.clone(), &session, "hello").await;
    let mut live = subscription.live;
    let (saw_finish, answer) = with_timeout("in-process turn", async {
        let mut saw_finish = false;
        let mut answer = String::new();
        while let Some(frame) = live.recv().await {
            match &frame.event {
                SessionEvent::AnswerDelta { text, .. } => answer.push_str(text),
                SessionEvent::TurnFinished { .. } => {
                    saw_finish = true;
                    break;
                }
                _ => {}
            }
        }
        (saw_finish, answer)
    })
    .await;
    assert!(saw_finish, "in-process link must deliver TurnFinished");
    assert!(answer.contains("进程内直连"), "answer was {answer:?}");
    let endpoint = qaqh_protocol::DAEMON_ENDPOINT_FILE;
    assert!(
        !dir.path().join(endpoint).exists(),
        "in-process mode must not publish an IPC endpoint"
    );
    assert!(
        !dir.path().join("daemon.sock").exists(),
        "in-process mode must not bind a local IPC socket"
    );
    link.shutdown().await;
}

#[tokio::test]
async fn core_link_parity_in_process_vs_ipc() {
    let ipc_events = {
        let harness = crate::hard_standard::Harness::start().await;
        let provider = MockProvider::start(text_turn("同构")).await;
        harness.seed_chat_provider(&provider.url).await;
        let link = Arc::new(IpcCoreLink::from_shared(Arc::clone(&harness.client)));
        let session = create_session_over_link(link.clone(), None).await;
        let events = run_and_collect(link.clone(), &session).await;
        drop(link);
        harness.shutdown().await;
        events
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::acquire_test_root(dir.path());
    let inproc_provider = MockProvider::start(text_turn("同构")).await;
    let runtime = CoreRuntime::boot(BootOptions::embedded())
        .await
        .expect("boot core");
    crate::hard_standard::seed_chat_provider(runtime.service(), &inproc_provider.url).await;
    let inproc_link = Arc::new(InProcessCoreLink::new(Arc::clone(&runtime)));
    let inproc_session = create_session_over_link(inproc_link.clone(), None).await;
    let inproc_events = run_and_collect(inproc_link.clone(), &inproc_session).await;
    inproc_link.shutdown().await;

    assert!(!ipc_events.is_empty(), "ipc link produced no frames");
    assert!(
        !inproc_events.is_empty(),
        "in-process link produced no frames"
    );
    assert_eq!(
        ipc_events, inproc_events,
        "in-process and IPC links must expose the same SessionEvent sequence"
    );
}

#[tokio::test]
async fn local_client_subscribes_after_watermark_without_replay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::acquire_test_root(dir.path());
    let provider = MockProvider::start(text_turn("订阅")).await;
    let runtime = CoreRuntime::boot(BootOptions::embedded())
        .await
        .expect("boot core");
    crate::hard_standard::seed_chat_provider(runtime.service(), &provider.url).await;
    let client = LocalClient::new(Arc::clone(&runtime), "parity-probe");
    let session =
        create_session_over_link(Arc::new(InProcessCoreLink::new(Arc::clone(&runtime))), None)
            .await;
    let since = client.current_seq(&session).await.expect("current seq");
    let subscription = client.subscribe(&session, since).await.expect("subscribe");
    assert!(
        subscription.replay.is_empty(),
        "attaching at the watermark must not replay history"
    );
    assert!(!subscription.gap);
    runtime.shutdown().await;
}

async fn create_session_over_link(
    link: Arc<dyn CoreLink>,
    model: Option<qaqh_protocol::ModelSelection>,
) -> qaqh_protocol::SessionId {
    let request = ControlRequest::Session(SessionRequest::Create {
        title: None,
        cwd: None,
        tool_mode: None,
        model_selection: model,
        custom_tools: None,
        handoff_from: None,
        backend: None,
    });
    match link.call(request).await.expect("create session") {
        ControlResponse::Session(SessionResponse::Created(summary)) => summary.session_id,
        other => panic!("unexpected create reply: {other:?}"),
    }
}

async fn send_prompt(link: Arc<dyn CoreLink>, session: &qaqh_protocol::SessionId, text: &str) {
    let input_id = InputId::new(format!("IN-{}", uuid_like())).expect("input id");
    let request = ControlRequest::Command(CommandRequest::SendPrompt {
        session_id: session.clone(),
        input_id,
        text: text.to_string(),
        attachments: Vec::new(),
        images: Vec::new(),
    });
    match link.call(request).await.expect("send prompt") {
        ControlResponse::Command(_) => {}
        other => panic!("unexpected prompt reply: {other:?}"),
    }
}

async fn run_and_collect(
    link: Arc<dyn CoreLink>,
    session: &qaqh_protocol::SessionId,
) -> Vec<String> {
    let since = link
        .current_seq(session.clone())
        .await
        .expect("current seq");
    let subscription = link
        .subscribe(session.clone(), since)
        .await
        .expect("subscribe");
    send_prompt(link, session, "parity").await;
    let mut live = subscription.live;
    with_timeout("parity turn", async move {
        let mut out = Vec::new();
        while let Some(frame) = live.recv().await {
            out.push(discriminant(&frame.event));
            if matches!(frame.event, SessionEvent::TurnFinished { .. }) {
                break;
            }
        }
        out
    })
    .await
}

fn discriminant(event: &SessionEvent) -> String {
    let name = match event {
        SessionEvent::ActivityChanged { .. } => "ActivityChanged",
        SessionEvent::TurnStarted { .. } => "TurnStarted",
        SessionEvent::TurnPhaseChanged { .. } => "TurnPhaseChanged",
        SessionEvent::TurnFinished { .. } => "TurnFinished",
        SessionEvent::ContextUsageObserved { .. } => "ContextUsageObserved",
        SessionEvent::ProviderRetrying { .. } => "ProviderRetrying",
        SessionEvent::AnswerDelta { .. } => "AnswerDelta",
        SessionEvent::ReasoningDelta { .. } => "ReasoningDelta",
        SessionEvent::BlockFinal { .. } => "BlockFinal",
        SessionEvent::TimelineAppended { .. } => "TimelineAppended",
        SessionEvent::TimelineTruncated { .. } => "TimelineTruncated",
        SessionEvent::ToolCallUpdated { .. } => "ToolCallUpdated",
        SessionEvent::ToolArgumentsDelta { .. } => "ToolArgumentsDelta",
        SessionEvent::ToolOutputDelta { .. } => "ToolOutputDelta",
        SessionEvent::InteractionRequested { .. } => "InteractionRequested",
        SessionEvent::InteractionResolved { .. } => "InteractionResolved",
        SessionEvent::ExecSessionUpdated { .. } => "ExecSessionUpdated",
        SessionEvent::ExecOutputDelta { .. } => "ExecOutputDelta",
        SessionEvent::PinnedCompactionChanged { .. } => "PinnedCompactionChanged",
        SessionEvent::CatalogChanged { .. } => "CatalogChanged",
        SessionEvent::SessionMetaChanged { .. } => "SessionMetaChanged",
        SessionEvent::SubagentUpdated { .. } => "SubagentUpdated",
        SessionEvent::MemberSessionAdvanced { .. } => "MemberSessionAdvanced",
        SessionEvent::GoalUpdated { .. } => "GoalUpdated",
        SessionEvent::HandoffSealed { .. } => "HandoffSealed",
        SessionEvent::PromptBlocked { .. } => "PromptBlocked",
        SessionEvent::SessionRemoved { .. } => "SessionRemoved",
        SessionEvent::SurfaceUpdated { .. } => "SurfaceUpdated",
        SessionEvent::AcpOptionsUpdated { .. } => "AcpOptionsUpdated",
        SessionEvent::TodosUpdated { .. } => "TodosUpdated",
        SessionEvent::ResyncRequired { .. } => "ResyncRequired",
    };
    name.to_string()
}

fn uuid_like() -> String {
    format!(
        "{}{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    )
}
