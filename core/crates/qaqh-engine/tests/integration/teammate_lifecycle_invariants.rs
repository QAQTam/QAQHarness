
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qaqh_engine::actors::InternalSessionCommand;
use qaqh_engine::session_input::SessionTurnInput;
use qaqh_engine::QaqhService;
use qaqh_protocol::{ActivityState, InputPurpose, PermissionGrantScope, TurnTerminal};
use qaqh_subagent::{
    InterAgentDelivery, ListedAgentStatus, SendAgentMessageRequest, SpawnSubagentRequest,
    SubagentHost, WaitAgentOutcome, WaitAgentRequest,
};

#[derive(Clone)]
enum Plan {
    Content(&'static str),
    Tool {
        call: &'static str,
        name: &'static str,
        args: &'static str,
    },
    Fail,
    Fatal,
    Delayed(u64, &'static str),
    DelayedFatal(u64),
}

struct Rule {
    needle: &'static str,
    remaining: Option<usize>,
    plan: Plan,
}

fn rule(needle: &'static str, plan: Plan) -> Rule {
    Rule {
        needle,
        remaining: None,
        plan,
    }
}

fn rule_once(needle: &'static str, plan: Plan) -> Rule {
    Rule {
        needle,
        remaining: Some(1),
        plan,
    }
}

fn sse_content(text: &str) -> String {
    let first = serde_json::json!({
        "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]
    });
    let done = serde_json::json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    });
    format!("data: {first}\n\ndata: {done}\n\ndata: [DONE]\n\n")
}

fn sse_tool_call(call_id: &str, tool: &str, args: &str) -> String {
    let delta = serde_json::json!({
        "choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": call_id, "type": "function",
            "function": {"name": tool, "arguments": args}
        }]}, "finish_reason": null}]
    });
    let done = serde_json::json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    });
    format!("data: {delta}\n\ndata: {done}\n\ndata: [DONE]\n\n")
}

fn render(plan: &Plan) -> (u16, String) {
    match plan {
        Plan::Content(text) => (200, sse_content(text)),
        Plan::Tool { call, name, args } => (200, sse_tool_call(call, name, args)),
        Plan::Fail => (500, "upstream unavailable".to_string()),
        Plan::Fatal => (400, "invalid request".to_string()),
        Plan::Delayed(ms, text) => {
            std::thread::sleep(Duration::from_millis(*ms));
            (200, sse_content(text))
        }
        Plan::DelayedFatal(ms) => {
            std::thread::sleep(Duration::from_millis(*ms));
            (400, "invalid request".to_string())
        }
    }
}

fn scripted_server(rules: Vec<Rule>, fallback: Plan) -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("sse bind");
    let url = format!("http://{}", server.server_addr());
    let captured = Arc::new(Mutex::new(Vec::new()));
    let rules = Arc::new(Mutex::new(rules));
    let cap_thread = Arc::clone(&captured);
    std::thread::spawn(move || {
        let header =
            tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                .expect("header");
        for mut request in server.incoming_requests() {
            let mut body = String::new();
            let _ = std::io::Read::read_to_string(request.as_reader(), &mut body);
            cap_thread.lock().expect("capture").push(body.clone());
            let plan = {
                let mut rules = rules.lock().expect("rules");
                rules.iter_mut().find(|candidate| {
                    body.contains(candidate.needle)
                        && candidate.remaining.map(|left| left > 0).unwrap_or(true)
                }).map(|hit| {
                    if let Some(left) = hit.remaining {
                        hit.remaining = Some(left - 1);
                    }
                    hit.plan.clone()
                })
            };
            let plan = plan.unwrap_or_else(|| fallback.clone());
            let header = header.clone();
            std::thread::spawn(move || {
                let (status, payload) = render(&plan);
                let response =
                    tiny_http::Response::from_string(payload).with_status_code(status);
                let _ = request.respond(if status == 200 {
                    response.with_header(header)
                } else {
                    response
                });
            });
        }
    });
    (url, captured)
}

async fn seed_provider(service: &QaqhService, url: &str) {
    let revision = |service: &QaqhService| {
        service.provider_catalog().expect("catalog")["revision"]
            .as_u64()
            .expect("revision")
    };
    service
        .provider_upsert(
            "team-invariant-provider",
            &qaqh_engine::service::providers::types::ProviderUpsertDto {
                name: "Team Invariant Provider".to_string(),
                base_url: url.to_string(),
                wire: qaqh_config_schema::provider::Wire::Chat,
                credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                headers: Default::default(),
                compat: None,
                api_key: qaqh_engine::service::providers::types::SecretWrite::Set(
                    "sk-team-invariant".to_string(),
                ),
            },
            Some(revision(service)),
        )
        .await
        .expect("provider upsert");
    service
        .provider_model_upsert(
            "team-invariant-provider",
            "team-invariant-model",
            Some(revision(service)),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model upsert");
    service
        .set_default_model_selection(
            Some(revision(service)),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "team-invariant-provider".into(),
                model_id: "team-invariant-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");
}

struct Harness {
    dir: tempfile::TempDir,
    service: QaqhService,
    captured: Arc<Mutex<Vec<String>>>,
}

async fn boot(rules: Vec<Rule>, fallback: Plan) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    unsafe { std::env::set_var("QAQH_DATA_DIR", &data) };
    let (url, captured) = scripted_server(rules, fallback);
    let service = QaqhService::init(data);
    seed_provider(&service, &url).await;
    Harness {
        dir,
        service,
        captured,
    }
}

impl Harness {
    async fn create_session(&self, title: &str) -> String {
        self.service
            .create_session_command(None, Some(title.to_string()), None, None, None, None)
            .await
            .expect("create session")
            .as_str()
            .to_string()
    }

    async fn spawn_teammate(&self, lead: &str, name: &str) -> qaqh_subagent::SpawnedSubagent {
        self.service
            .spawn_subagent(SpawnSubagentRequest {
                parent_session_id: lead,
                requested_name: name,
                tools: &[],
                selection: None,
                workspace: None,
                fork: false,
                interaction_policy: qaqh_protocol::InteractionPolicy::Interactive,
            })
            .await
            .expect("spawn teammate")
    }

    async fn trigger_teammate(&self, caller: &str, target: &str, text: &str) -> String {
        let sent = self
            .service
            .send_agent_message(SendAgentMessageRequest {
                caller_session_id: caller,
                target,
                text,
                delivery: InterAgentDelivery::Trigger,
            })
            .await
            .expect("trigger teammate");
        sent.message_id
    }

    async fn user_prompt(&self, session: &str, text: &str) {
        self.service
            .dispatch_session_command(
                session,
                InternalSessionCommand::SendInput(SessionTurnInput {
                    text: text.to_string(),
                    message_id: Some(format!("user-{text}")),
                    input_purpose: InputPurpose::TriggerTurn,
                    ..Default::default()
                }),
            )
            .await
            .expect("user prompt");
    }

    fn state(&self, session: &str) -> Option<ActivityState> {
        self.service
            .activity_snapshot()
            .1
            .into_iter()
            .find(|activity| activity.session_id == session)
            .map(|activity| activity.state)
    }

    fn handed_off(&self, session: &str) -> bool {
        let owned = session.to_string();
        self.service
            .owners()
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::handoff::session_handed_off(conn, &owned)
            })
            .unwrap_or(false)
    }

    fn last_terminal(&self, session: &str) -> Option<(String, TurnTerminal)> {
        let owned = session.to_string();
        self.service
            .owners()
            .db()
            .read_blocking(move |conn| qaqh_session::db::turns::last_turn_terminal(conn, &owned))
            .ok()
            .flatten()
    }

    fn answer(&self, session: &str, turn_id: &str) -> String {
        let session = session.to_string();
        let turn = turn_id.to_string();
        self.service
            .owners()
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::view::turn_answer_text(conn, &session, &turn)
            })
            .unwrap_or_default()
    }

    fn member_row(
        &self,
        team_id: &str,
        member_id: &str,
    ) -> Option<qaqh_session::db::team::TeamMemberRow> {
        let team = team_id.to_string();
        let member = member_id.to_string();
        self.service
            .owners()
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::team::member_get(conn, &team, &member)
                    .map_err(qaqh_session::db::DbError::Sql)
            })
            .ok()
            .flatten()
    }

    fn trigger_view(
        &self,
        session: &str,
        turn_id: &str,
    ) -> Option<qaqh_protocol::InterAgentView> {
        let session = session.to_string();
        let turn = turn_id.to_string();
        self.service
            .owners()
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::view::turn_inter_agent_view(conn, &session, &turn)
            })
            .ok()
            .flatten()
    }

    fn force_fork_ready(&self, sealed: &str) {
        let sealed = sealed.to_string();
        self.service
            .owners()
            .db()
            .write_blocking(move |conn| {
                conn.execute(
                    "UPDATE sessions SET handoff_sealed_at_ms = 1 WHERE session_id = ?1",
                    rusqlite::params![sealed],
                )
                .map(|_| ())
                .map_err(qaqh_session::db::DbError::Sql)
            })
            .expect("advance fork clock");
    }

    fn captured_has(&self, needles: &[&str]) -> bool {
        let bodies = self.captured.lock().expect("capture");
        bodies.iter().any(|body| {
            needles.iter().all(|needle| body.contains(needle))
        })
    }

    fn captured_count(&self, needles: &[&str]) -> usize {
        let bodies = self.captured.lock().expect("capture");
        bodies
            .iter()
            .filter(|body| needles.iter().all(|needle| body.contains(needle)))
            .count()
    }
}

async fn poll_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..800 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("超时未满足条件: {what}");
}

#[tokio::test]
async fn lead_handoff_preserves_running_teammates_and_routes_result_to_successor() {
    let harness = boot(
        vec![
            rule(
                "qaqh_teammate_result",
                Plan::Content("T1-successor-got-final"),
            ),
            rule_once(
                "T1-SEAL",
                Plan::Tool {
                    call: "t1-call-handoff",
                    name: "handoff",
                    args: "{\"handoff_doc\":\"T1-SUCCESSOR-DOC keep steering coder1\",\"work_summary\":\"T1 half done\"}",
                },
            ),
            rule("T1-SUCCESSOR-DOC", Plan::Content("T1-successor-ready")),
            rule("T1-TASK-FAIL", Plan::Fatal),
            rule("T1-TASK-C", Plan::Delayed(1500, "T1-c-final-answer")),
        ],
        Plan::Content("T1-ok"),
    )
    .await;
    let lead = harness.create_session("T1 lead").await;
    let coder = harness.spawn_teammate(&lead, "coder1").await;
    harness
        .trigger_teammate(&lead, "coder1", "T1-TASK-C start now")
        .await;
    poll_until("coder1 running", || {
        harness.state(&coder.child_session_id) == Some(ActivityState::Running)
    })
    .await;

    harness.user_prompt(&lead, "T1-SEAL handoff please").await;
    poll_until("lead sealed and idle", || {
        harness.handed_off(&lead) && harness.state(&lead) == Some(ActivityState::Idle)
    })
    .await;

    harness.force_fork_ready(&lead);
    let successors = harness.service.sweep_handoff_forks().await;
    assert_eq!(successors.len(), 1, "lead successor must fork: {successors:?}");
    let successor = successors[0].clone();

    let coder_row = harness
        .member_row(&coder.team_id, &coder.member_id)
        .expect("coder member row");
    assert_eq!(
        coder_row.head_session_id, coder.child_session_id,
        "running teammate must not be touched by lead handoff"
    );
    let lead_member = harness
        .member_row(&coder.team_id, &lead)
        .expect("lead member row");
    assert_eq!(lead_member.head_session_id, successor);

    poll_until("coder1 completes", || {
        harness
            .last_terminal(&coder.child_session_id)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness.captured_count(&["qaqh_teammate_result"]),
        0,
        "completed teammate turn must remain silent without explicit send_message"
    );
    let listed = harness
        .service
        .list_agents(&successor)
        .await
        .expect("list agents from successor");
    let coder_seen = listed
        .iter()
        .find(|agent| agent.member_id == coder.member_id)
        .expect("successor sees coder1");
    assert_eq!(coder_seen.head_session_id, coder.child_session_id);
    assert_eq!(coder_seen.status, ListedAgentStatus::Completed);
    assert_eq!(
        coder_seen
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.answer.as_deref()),
        Some("T1-c-final-answer")
    );

    harness
        .trigger_teammate(&successor, "coder1", "T1-TASK-FAIL trigger error")
        .await;
    poll_until("successor routed teammate failure", || {
        harness.captured_has(&["qaqh_teammate_result", "state=\\\"error\\\""])
    })
    .await;
    assert!(
        !harness.captured_has(&["qaqh_teammate_result", "T1-SEAL"]),
        "terminal failure must route to successor, never back to the sealed lead"
    );

    poll_until("successor finished routing turn", || {
        harness.state(&successor) == Some(ActivityState::Idle)
            && harness
                .last_terminal(&successor)
                .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    let (terminal_turn, _) = harness.last_terminal(&successor).expect("successor turn");
    assert_eq!(
        harness.answer(&successor, &terminal_turn),
        "T1-successor-got-final"
    );

    harness.dir.close().expect("cleanup");
}

#[tokio::test]
async fn teammate_handoff_does_not_false_complete_and_keeps_policy_until_real_finish() {
    let harness = boot(
        vec![
            rule(
                "qaqh_teammate_result",
                Plan::Content("T2-lead-got-real-finish"),
            ),
            rule_once(
                "T2-C-SEAL",
                Plan::Tool {
                    call: "t2-call-handoff",
                    name: "handoff",
                    args: "{\"handoff_doc\":\"T2-C2-DOC finish the audit\",\"work_summary\":\"T2 partial\"}",
                },
            ),
            rule("T2-C2-FAIL", Plan::Fatal),
            rule("T2-C2-DOC", Plan::Delayed(700, "T2-c2-real-final")),
        ],
        Plan::Content("T2-ok"),
    )
    .await;
    let lead = harness.create_session("T2 lead").await;
    let coder = harness.spawn_teammate(&lead, "coder2").await;
    let _trigger_message_id = harness
        .trigger_teammate(&lead, "coder2", "T2-C-SEAL go")
        .await;
    poll_until("coder2 sealed and idle", || {
        harness.handed_off(&coder.child_session_id)
            && harness.state(&coder.child_session_id) == Some(ActivityState::Idle)
    })
    .await;
    assert_eq!(
        harness.captured_count(&["qaqh_teammate_result"]),
        0,
        "sealed teammate turn must not push a false completion to the lead"
    );

    let service = harness.service.clone();
    let sealed_child = coder.child_session_id.clone();
    let lead_for_wait = lead.clone();
    let targets = vec!["coder2".to_string()];
    let never = || false;
    let wait_branch = async {
        let started = Instant::now();
        let future = service.wait_agent(WaitAgentRequest {
            caller_session_id: &lead_for_wait,
            timeout: Duration::from_secs(25),
            should_cancel: &never,
            targets: &targets,
        });
        let outcome = tokio::time::timeout(Duration::from_secs(30), future)
            .await
            .expect("wait settles")
            .expect("wait no error");
        (outcome, started.elapsed())
    };
    let fork_branch = async {
        harness.force_fork_ready(&sealed_child);
        harness.service.sweep_handoff_forks().await
    };
    let ((outcome, elapsed), successors) = tokio::join!(wait_branch, fork_branch);
    assert_eq!(outcome, WaitAgentOutcome::Settled);
    assert!(
        elapsed >= Duration::from_millis(400),
        "wait must follow the member chain until the successor truly finishes, not settle on the sealed head (elapsed {elapsed:?})"
    );
    let successor = successors
        .first()
        .cloned()
        .expect("teammate successor forked");

    let member = harness
        .member_row(&coder.team_id, &coder.member_id)
        .expect("coder2 member row survives handoff");
    assert_eq!(member.head_session_id, successor);
    assert_eq!(member.team_id, coder.team_id);
    assert_eq!(member.interaction_policy, "interactive");
    assert_eq!(member.reply_to_member_id.as_deref(), Some(lead.as_str()));

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness.captured_count(&["qaqh_teammate_result"]),
        0,
        "completed successor turn must stay silent without explicit send_message"
    );

    let fail_trigger_id = harness
        .trigger_teammate(&lead, "coder2", "T2-C2-FAIL trigger failure")
        .await;
    poll_until("lead receives successor failure", || {
        harness.captured_has(&["qaqh_teammate_result", "state=\\\"error\\\""])
    })
    .await;
    poll_until("lead routing turn settles", || {
        harness
            .last_terminal(&lead)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    let (lead_turn, _) = harness.last_terminal(&lead).expect("lead routed turn");
    let routed = harness
        .trigger_view(&lead, &lead_turn)
        .expect("lead routed turn carries the inter-agent envelope");
    assert_eq!(
        routed.reply_to.as_deref(),
        Some(fail_trigger_id.as_str()),
        "routed failure must reply to the trigger message id on the successor head"
    );
    assert_eq!(routed.root_session_id.as_str(), coder.team_id.as_str());
    assert_eq!(routed.author, successor);

    harness.dir.close().expect("cleanup");
}

#[tokio::test]
async fn user_can_chat_directly_with_teammate_and_approve_permission() {
    let outside = std::env::temp_dir().join(format!(
        "qaqh-t3-permission-{}.txt",
        ulid::Ulid::generate()
    ));
    let outside_str = outside.to_string_lossy().replace('\\', "/");
    let tool_args: &'static str = Box::leak(
        format!("{{\"path\":\"{outside_str}\",\"content\":\"T3-approved-payload\"}}").into_boxed_str(),
    );
    let harness = boot(
        vec![
            rule_once(
                "T3-WRITE-OUTSIDE",
                Plan::Tool {
                    call: "t3-call-write",
                    name: "write",
                    args: &tool_args,
                },
            ),
            rule(
                "T3-WRITE-OUTSIDE",
                Plan::Content("T3-approval-done"),
            ),
        ],
        Plan::Content("T3-ok"),
    )
    .await;
    let lead = harness.create_session("T3 lead").await;
    let coder = harness.spawn_teammate(&lead, "coder3").await;

    harness
        .user_prompt(&coder.child_session_id, "please T3-WRITE-OUTSIDE for me")
        .await;
    poll_until("teammate raises permission challenge", || {
        harness.state(&coder.child_session_id) == Some(ActivityState::WaitingUser)
    })
    .await;

    harness
        .service
        .dispatch_session_command(
            &coder.child_session_id,
            InternalSessionCommand::RespondPermission {
                call_id: "t3-call-write".to_string(),
                approved: true,
                scope: PermissionGrantScope::Once,
            },
        )
        .await
        .expect("respond permission");

    poll_until("approved write executed", || outside.is_file()).await;
    poll_until("teammate direct turn completed", || {
        harness
            .last_terminal(&coder.child_session_id)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    assert!(harness
        .captured_has(&["T3-approved-payload", "T3-WRITE-OUTSIDE"]));
    let _ = std::fs::remove_file(&outside);
    harness.dir.close().expect("cleanup");
}

#[tokio::test]
async fn cancelling_lead_turn_never_kills_running_teammates_until_explicit_stop_team() {
    let harness = boot(
        vec![
            rule(
                "qaqh_teammate_result",
                Plan::Content("T4-lead-noted"),
            ),
            rule("T4-TASK-ONE", Plan::Delayed(700, "T4-c-done")),
            rule("T4-TASK-TWO", Plan::Delayed(15000, "T4-c2-never-finished")),
            rule("T4-LEAD-BUSY", Plan::Delayed(15000, "T4-lead-never-finished")),
        ],
        Plan::Content("T4-ok"),
    )
    .await;
    let lead = harness.create_session("T4 lead").await;
    harness.user_prompt(&lead, "T4-LEAD-BUSY grinding").await;
    let coder = harness.spawn_teammate(&lead, "coder4").await;
    let coder2 = harness.spawn_teammate(&lead, "coder4b").await;
    harness.trigger_teammate(&lead, "coder4", "T4-TASK-ONE").await;
    harness
        .trigger_teammate(&lead, "coder4b", "T4-TASK-TWO")
        .await;
    poll_until("lead busy", || {
        harness.state(&lead) == Some(ActivityState::Running)
    })
    .await;

    harness
        .service
        .dispatch_session_command(
            &lead,
            InternalSessionCommand::CancelTurn { turn_id: None },
        )
        .await
        .expect("cancel lead turn");
    poll_until("coder1 unaffected and finishes", || {
        harness
            .last_terminal(&coder.child_session_id)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    assert!(
        harness.state(&coder2.child_session_id) == Some(ActivityState::Running),
        "explicit CancelTurn on the lead must not cascade into teammates"
    );

    let cancelled = harness
        .service
        .stop_team(&coder.team_id)
        .await
        .expect("stop team");
    assert!(cancelled >= 1, "stop_team cancels in-flight teammates");
    let outcome = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let Some((_, terminal)) = harness.last_terminal(&coder2.child_session_id) {
                return terminal;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    let terminal = outcome.expect("coder2 terminal within 6s of StopTeam");
    assert!(
        matches!(terminal, TurnTerminal::Cancelled { .. }),
        "StopTeam must end teammate turn as Cancelled, got {terminal:?}"
    );

    harness.dir.close().expect("cleanup");
}

#[tokio::test]
async fn idle_unload_on_idle_lead_never_evicts_busy_teammate() {
    let harness = boot(
        vec![
            rule(
                "qaqh_teammate_result",
                Plan::Content("T5-lead-revived"),
            ),
            rule("T5-TASK-C", Plan::DelayedFatal(1800)),
        ],
        Plan::Content("T5-ok"),
    )
    .await;
    let lead = harness.create_session("T5 lead").await;
    let coder = harness.spawn_teammate(&lead, "coder5").await;
    harness.trigger_teammate(&lead, "coder5", "T5-TASK-C").await;
    harness.user_prompt(&lead, "T5-checkpoint").await;
    poll_until("lead idle", || {
        harness.state(&lead) == Some(ActivityState::Idle)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1300)).await;

    let unloaded = harness.service.unload_idle_sessions(1);
    assert!(
        unloaded.contains(&lead),
        "idle lead must unload: {unloaded:?}"
    );
    assert!(
        !unloaded.contains(&coder.child_session_id),
        "busy teammate must never be evicted by idle unload"
    );
    assert_eq!(
        harness.state(&coder.child_session_id),
        Some(ActivityState::Running),
        "teammate keeps running after the lead left memory"
    );

    poll_until("teammate fails", || {
        harness
            .last_terminal(&coder.child_session_id)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Failed { .. }))
    })
    .await;
    poll_until("lead cold-loaded to receive failure interject", || {
        harness.captured_has(&["qaqh_teammate_result", "state=\\\"error\\\""])
    })
    .await;
    poll_until("revived lead settles routing turn", || {
        harness
            .last_terminal(&lead)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    let (turn_id, _) = harness.last_terminal(&lead).expect("lead turns");
    assert_eq!(harness.answer(&lead, &turn_id), "T5-lead-revived");

    harness.dir.close().expect("cleanup");
}

#[tokio::test]
async fn provider_disconnect_and_client_disconnect_keep_team_alive() {
    let harness = boot(
        vec![
            rule(
                "qaqh_teammate_result",
                Plan::Content("T6-lead-noted"),
            ),
            rule("T6-TASK-C", Plan::Delayed(900, "T6-c-survives")),
            rule("T6-LEAD-5XX", Plan::Fail),
        ],
        Plan::Content("T6-ok"),
    )
    .await;
    let lead = harness.create_session("T6 lead").await;
    let coder = harness.spawn_teammate(&lead, "coder6").await;
    harness.trigger_teammate(&lead, "coder6", "T6-TASK-C").await;

    let subscriber = harness
        .service
        .owners()
        .get_or_create(&lead)
        .subscribe_v3();
    drop(subscriber);

    harness.user_prompt(&lead, "T6-LEAD-5XX please fail").await;
    poll_until("teammate survives and finishes", || {
        harness
            .last_terminal(&coder.child_session_id)
            .is_some_and(|(_, terminal)| matches!(terminal, TurnTerminal::Completed))
    })
    .await;
    assert_ne!(
        harness.state(&lead),
        Some(ActivityState::Idle),
        "lead must still be fighting its provider failure while the teammate finished"
    );

    let listed = harness
        .service
        .list_agents(&lead)
        .await
        .expect("list after lead failure");
    let coder_seen = listed
        .iter()
        .find(|agent| agent.member_id == coder.member_id)
        .expect("coder6 still on the roster");
    assert_eq!(coder_seen.status, ListedAgentStatus::Completed);
    assert_eq!(
        coder_seen
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.answer.as_deref()),
        Some("T6-c-survives")
    );
    let (turn_id, _) = harness
        .last_terminal(&coder.child_session_id)
        .expect("coder6 terminal row");
    assert_eq!(
        harness.answer(&coder.child_session_id, &turn_id),
        "T6-c-survives",
        "full teammate result must be persisted despite lead provider outage"
    );

    harness.dir.close().expect("cleanup");
}
