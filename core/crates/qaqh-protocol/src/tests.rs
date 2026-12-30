//! 全量 DTO 编解码 / Fail-Closed / 发现文件测试（`ADR-0042` 铁律 1–4 的机器可验部分）。
//!
//! 三条判据：
//! 1. **全量 round-trip**：每个 DTO 都在 `Option::None` / `Option::Some` / 空 `Vec` /
//!    多元素 `Vec` 的混合序列上往返一次——`postcard` 是位置编码，`Option` 处一旦
//!    被 serde 的"跳过空值"类属性污染，后面所有字段就会错位，这类 bug 只在特定
//!    数据下出现，必须用混合序列逼出来；
//! 2. **Fail-Closed**：超限帧 / 失配版本 / 失配指纹 / 陈旧 `timeline_epoch` 必须报错，
//!    不许"尽量解一下"；
//! 3. **发现文件**：`DaemonEndpoint` 往返 + 过期守护进程必须被拒。

#![allow(clippy::unwrap_used)]

#[path = "a2ui/tests.rs"]
mod a2ui_tests;

use std::fmt::Debug;

use bytes::Bytes;
use crate::{
    ActivityState, BlockId, ContentHash, ContentRef, CredentialSource, ExecSessionId,
    GitFileStatus, GoalStatus,
    InputId, InteractionId, JsonText, ModelSelection, ModelSelectionOptions, PermissionDecisionKind, PermissionGrantScope,
    SessionId, SettingOverride, ToolCallId, ToolCatalog, ToolMode, TurnId, TurnPhase,
    TurnTerminal, UsageInfo, Wire, WorkspaceId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::account::*;
use crate::acp::*;
use crate::config::*;
use crate::control::*;
use crate::endpoint::*;
use crate::gitx::*;
use crate::frame::{FrameError, decode_frame, encode_frame};
use crate::handshake::*;
use crate::session::*;
use crate::stream::*;
use crate::team::*;
use crate::workspace::*;
use crate::{
    DAEMON_ENDPOINT_FILE, MAX_FRAME_BYTES, PROTOCOL_FINGERPRINT, PROTOCOL_REV, RINGING_V3_ALPN,
};

/// 直连 postcard 往返（不经帧封装，证明 DTO 自身形状稳定）。
fn round_trip<T>(value: T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let bytes = postcard::to_stdvec(&value).expect("encode");
    let back: T = postcard::from_bytes(&bytes).expect("decode");
    assert_eq!(back, value, "postcard 往返失真");
}

/// 经线缆帧往返（证明 `u32_le(len)` 前缀与载荷一致）。
fn frame_round_trip<T>(value: T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let framed = encode_frame(&value).expect("encode frame");
    let back: T = decode_frame(&framed).expect("decode frame");
    assert_eq!(back, value, "帧往返失真");
}

fn session_id() -> SessionId {
    SessionId::new("SES-01M8CJZ6RV4A70EV0V0ABFXV2V").expect("valid")
}

fn content_hash() -> ContentHash {
    ContentHash::from_hex("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        .expect("valid")
}

#[test]
fn protocol_constants_are_machine_generated_and_stable() {
    assert_eq!(PROTOCOL_REV, 30, "protocol_rev.txt 是唯一人工版本位");
    assert_ne!(
        PROTOCOL_FINGERPRINT, [0u8; 32],
        "指纹必须由 build.rs 从类型定义算出，不许是零值占位"
    );
    assert_eq!(
        RINGING_V3_ALPN, b"qaqh-ringing/3",
        "ALPN 改动即协议身份改动，必须 review 可见"
    );

    assert!(
        MAX_FRAME_BYTES as u64 >= 1024 * 1024,
        "帧上限不得小于 1 MiB"
    );
}

#[test]
fn core_vocab_primitives_round_trip() {
    round_trip(MemberBackend::NativeSession);
    round_trip(MemberBackend::Acp {
        agent_id: "agy".into(),
    });
    round_trip(session_id());
    round_trip(TurnId::new("TURN-1").expect("valid"));
    round_trip(BlockId::new("BLK-1").expect("valid"));
    round_trip(ToolCallId::new("CALL-1").expect("valid"));
    round_trip(InputId::new("IN-1").expect("valid"));
    round_trip(InteractionId::new("INT-1").expect("valid"));
    round_trip(ExecSessionId::new("execs_01A").expect("valid"));
    round_trip(WorkspaceId::new("WS-1").expect("valid"));
    round_trip(content_hash());
    round_trip(PermissionGrantScope::Session);
    round_trip(PermissionDecisionKind::ApprovedAlways);
    round_trip(GoalStatus::BudgetLimited);
    round_trip(TurnPhase::WaitingUser);
    round_trip(ModelSelection {
        provider_id: "deepseek".into(),
        model_id: "deepseek-chat".into(),
        options: ModelSelectionOptions {
            max_output_tokens: Some(4096),
            reasoning_effort: None,
            native_web_search: Some(true),
            provider_routing: Some(crate::OpenRouterProviderRouting {
                only: vec!["tencent/fp8".into()],
                allow_fallbacks: Some(false),
                ..Default::default()
            }),
        },
    });
    round_trip(SettingOverride::<u32>::Inherit);
    round_trip(SettingOverride::Use(42u32));
    round_trip(TurnTerminal::Completed);
    round_trip(TurnTerminal::Failed {
        code: "exit_nonzero".into(),
        message: "boom".into(),
    });
    round_trip(UsageInfo {
        input_tokens: 1,
        output_tokens: 2,
        cached_input_tokens: None,
        reasoning_tokens: Some(9),
    });
    round_trip(ContentRef::Inline {
        text: "hello".into(),
    });
    round_trip(ContentRef::Windowed {
        preview: "tail".into(),
        start_offset: 7,
        total_bytes: 4_000,
    });
    round_trip(ContentRef::Blob {
        hash: content_hash(),
        len: 20 * 1024 * 1024,
    });
    round_trip(JsonText::new("{\"a\":1}"));
    round_trip(ActivityState::WaitingUser);
    round_trip(ToolMode::Custom);
    round_trip(ToolMode::Ptc);
    round_trip(Wire::Messages);
    round_trip(CredentialSource::DeepseekAccount);
}

/// `Option` 与 `Vec` 的混合序列：`None → Some → 空 Vec → 多元素 Vec` 必须各自对齐。
///
/// 这是空值跳过属性的专用反证：一旦有人给某个字段加上它，
/// `None` 就不再占位，后面所有字段整体错位——本测试立刻红。
#[test]
fn option_and_vec_positions_never_drift() {
    let none_variant = SessionRequest::TranscriptPage {
        session_id: session_id(),
        before_ord: 0,
        limit: 0,
        timeline_epoch: 0,
    };
    let some_variant = SessionSnapshot {
        session_id: session_id(),
        title: Some("标题".into()),
        workspace_id: None,
        cwd: None,
        archived: false,
        settings_revision: 1,
        model_selection: None,
        activity: ActivityState::Running,
        timeline_epoch: 3,
        seq: 42,
        turns: vec![],
        tail_blocks: vec![],
        tool_calls: vec![],
        pending_interactions: vec![],
        exec_sessions: vec![],
        subagents: vec![],
        goal: None,
        pinned_compaction: None,
        tool_mode: ToolMode::Standard,
        custom_tools: vec![],
        handoff_from: None,
        created_at_ms: 1,
        surfaces: vec![],
        backend: MemberBackend::NativeSession,
        acp_options: None,
    };
    let multi_variant = SessionSnapshot {
        session_id: session_id(),
        title: None,
        workspace_id: Some(WorkspaceId::new("WS-1").expect("valid")),
        cwd: Some("/work".into()),
        archived: true,
        settings_revision: 9,
        model_selection: Some(ModelSelection {
            provider_id: "openai".into(),
            model_id: "gpt-5".into(),
            options: ModelSelectionOptions::default(),
        }),
        activity: ActivityState::Idle,
        timeline_epoch: 4,
        seq: 43,
        turns: vec![
            TurnSummary {
                turn_id: TurnId::new("T1").expect("valid"),
                input_id: None,
                ordinal: 1,
                phase: Some(TurnPhase::Running),
                terminal: None,
                usage: None,
                started_at_ms: 10,
            },
            TurnSummary {
                turn_id: TurnId::new("T2").expect("valid"),
                input_id: Some(InputId::new("IN-2").expect("valid")),
                ordinal: 2,
                phase: None,
                terminal: Some(TurnTerminal::Cancelled { code: "y".into() }),
                usage: Some(UsageInfo {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_input_tokens: Some(4),
                    reasoning_tokens: None,
                }),
                started_at_ms: 20,
            },
        ],
        tail_blocks: vec![BlockView {
            block_id: BlockId::new("BLK-9").expect("valid"),
            turn_id: Some(TurnId::new("T2").expect("valid")),
            ord: 5,
            kind: BlockKind::Answer,
            content: ContentRef::Inline { text: "x".into() },
            tool_call_id: Some(ToolCallId::new("CALL-9").expect("valid")),
            created_at_ms: 30,
            actor: Some(BlockActor::User),
            purpose: Some(InputPurpose::TriggerTurn),
            model: Some("gpt-5".into()),
            usage: Some(UsageInfo::default()),
            generated_ms: Some(120),
            images: vec![ImageRefView {
                hash: content_hash(),
                len: 4,
                mime_type: "image/png".into(),
            }],
            attachments: vec![ContentRef::Blob {
                hash: content_hash(),
                len: 10,
            }],
            inter_agent: Some(InterAgentView {
                message_id: "m1".into(),
                root_session_id: session_id(),
                author: "/root".into(),
                recipient: "/root/a".into(),
                other_recipients: vec![],
                task_id: Some("t1".into()),
                reply_to: None,
                created_at_ms: 30,
            }),
            subagent_terminal: Some(SubagentTerminalView {
                child_session_id: session_id(),
                parent_call_id: ToolCallId::new("CALL-9").expect("valid"),
                terminal: SubagentTerminalKind::Completed,
            }),
        }],
        tool_calls: vec![ToolCallView {
            tool_call_id: ToolCallId::new("CALL-9").expect("valid"),
            turn_id: Some(TurnId::new("T2").expect("valid")),
            tool_name: "read".into(),
            description: Some("读取核心文件".into()),
            target_summary: Some("a.rs".into()),
            status: ToolCallStatus::AwaitingInteraction,
            started_at_ms: 30,
            finished_at_ms: None,
            args: Some(ContentRef::Inline {
                text: "{\"path\":\"a.rs\"}".into(),
            }),
            output: None,
            output_truncated: false,
            diff: Some(ContentRef::Inline {
                text: "--- a\n+++ b\n".into(),
            }),
            code_delta: Some(CodeDeltaView {
                lines_added: 1,
                lines_removed: 0,
                files_created: 0,
                files_deleted: 0,
                file: Some("a.rs".into()),
            }),
            metrics: Some(ToolMetricsView {
                started_at_ms: 30,
                finished_at_ms: 35,
                retry_count: 0,
                output_bytes: 12,
                progress_bytes_total: 12,
            }),
            exec_session_id: None,
            interaction_id: Some(InteractionId::new("INT-9").expect("valid")),
            effects: vec![ToolEffectView::SubagentSpawned {
                child_session_id: session_id(),
                name: "sub".into(),
                task_text: "go".into(),
            }],

            view: None,
            failure: None,
        }],
        pending_interactions: vec![InteractionView {
            interaction_id: InteractionId::new("INT-9").expect("valid"),
            turn_id: Some(TurnId::new("T2").expect("valid")),
            kind: InteractionKind::Ask,
            tool_call_id: None,
            title: "选择".into(),
            body: "确认？".into(),
            options: vec!["A".into(), "B".into()],
            choices: vec![InteractionChoiceView {
                decision: PermissionDecisionKind::Answered,
                label: "提交".into(),
                description: None,
                tone: ChoiceTone::Primary,
            }],
            questions: vec![AskQuestionView {
                id: "q1".into(),
                prompt: "继续吗？".into(),
                options: vec!["A".into(), "B".into()],
                allow_free_text: true,
                multiple: false,
            }],
            permission: None,
            auth: None,
            expires_at_ms: Some(99),
        }],
        exec_sessions: vec![ExecSessionSnapshot {
            exec_session_id: ExecSessionId::new("execs_09").expect("valid"),
            command: "echo hi".into(),
            tty: false,
            finished: true,
            exit_code: Some(0),
            next_offset: 3,
            output: Some(ContentRef::Inline { text: "hi\n".into() }),
            state: ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code: 0 },
            },
            owner_session_id: session_id(),
            origin_turn_id: Some(TurnId::new("T2").expect("valid")),
            origin_call_id: Some(ToolCallId::new("CALL-9").expect("valid")),
            cwd: Some("/work".into()),
            started_at_ms: 10,
            finished_at_ms: Some(20),
            output_preview: "hi\n".into(),
            preview_start_offset: 0,
            output_complete: true,
            capture_omitted_bytes: 0,
            stream_dropped_bytes: 0,
        }],
        subagents: vec![SubagentSummary {
            session_id: session_id(),
            nickname: Some("研究员".into()),
            status: TeamAgentStatus::Running,
            residency: TeamAgentResidency::Loaded,
        }],
        goal: Some(GoalView {
            goal_id: "g1".into(),
            session_id: session_id(),
            objective: "完成验证".into(),
            status: GoalStatus::Active,
            token_budget: Some(100_000),
            tokens_used: 1200,
            time_used_ms: 5000,
            created_at_ms: 1,
            updated_at_ms: 2,
        }),
        pinned_compaction: Some(CompactionSummary {
            pinned_at_ms: 1,
            blocks_compacted: 2,
            summary: "sum".into(),
        }),
        tool_mode: ToolMode::Core,
        custom_tools: vec!["read".into()],
        handoff_from: Some(session_id()),
        created_at_ms: 2,
        surfaces: vec![],
        backend: MemberBackend::Acp {
            agent_id: "agy".into(),
        },
        acp_options: Some(AcpSessionOptionsView {
            modes: Some(AcpModeStateView {
                current_mode_id: "code".into(),
                available_modes: vec![AcpModeOptionView {
                    id: "code".into(),
                    name: "Code".into(),
                    description: Some("write code".into()),
                }],
            }),
            config_options: vec![AcpConfigOptionView {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: AcpOptionCategory::Model,
                kind: AcpOptionKindView::Select {
                    current_value: "m1".into(),
                    options: vec![AcpSelectChoiceView {
                        value: "m1".into(),
                        name: "Model 1".into(),
                        description: None,
                        group: Some("fast".into()),
                    }],
                },
            }],
        }),
    };

    for _ in 0..3 {
        round_trip(none_variant.clone());
        frame_round_trip(some_variant.clone());
        round_trip(multi_variant.clone());
    }
}

#[test]
fn every_session_dto_round_trips() {
    let summary = SessionSummary {
        session_id: session_id(),
        title: Some("新会话".into()),
        workspace_id: None,
        cwd: Some("/tmp".into()),
        archived: false,
        model_selection: None,
        tool_mode: ToolMode::Standard,
        custom_tools: vec![],
        settings_revision: 3,
        handoff_from: None,
        backend: MemberBackend::Acp {
            agent_id: "agy".into(),
        },
        activity: ActivityState::Idle,
        created_at_ms: 5,
        updated_at_ms: 8,
        roster: None,
    };
    round_trip(SessionRequest::Create {
        title: Some("新会话".into()),
        cwd: None,
        tool_mode: Some(ToolMode::Custom),
        model_selection: Some(ModelSelection::default()),
        custom_tools: Some(vec!["read_file".into()]),
        handoff_from: Some(session_id()),
        backend: Some(MemberBackend::Acp {
            agent_id: "agy".into(),
        }),
    });
    round_trip(SessionRequest::GetSessionSnapshot {
        session_id: session_id(),
        tail_blocks: 200,
        tail_turns: 32,
    });
    round_trip(SessionRequest::List {
        include_archived: true,
    });
    round_trip(SessionRequest::Rename {
        session_id: session_id(),
        title: "新标题".into(),
    });
    round_trip(SessionRequest::Archive {
        session_id: session_id(),
    });
    round_trip(SessionRequest::Unarchive {
        session_id: session_id(),
    });
    round_trip(SessionRequest::PatchSettings {
        session_id: session_id(),
        patch: SessionSettingsPatch {
            model_selection: Some(SettingOverride::Inherit),
            tools: Some(ToolsSettingPatch::Custom {
                tools: vec!["bash".into()],
            }),
        },
        expected_revision: 3,
    });
    round_trip(SessionRequest::Truncate {
        session_id: session_id(),
        turn_id: TurnId::new("T1").expect("valid"),
    });
    round_trip(SessionRequest::SetGoal {
        session_id: session_id(),
        objective: "目标".into(),
        status: Some(GoalStatus::Active),
        token_budget: None,
    });
    round_trip(SessionRequest::ClearGoal {
        session_id: session_id(),
    });
    round_trip(SessionRequest::GetTodos {
        session_id: session_id(),
    });
    round_trip(SessionRequest::GetTeam {
        session_id: session_id(),
    });
    round_trip(SessionRequest::GetSkillsCatalog {
        cwd: Some("/tmp".into()),
    });
    round_trip(SessionRequest::Delete {
        session_id: session_id(),
    });
    round_trip(SessionRequest::PatchSettings {
        session_id: session_id(),
        patch: SessionSettingsPatch {
            model_selection: None,
            tools: Some(ToolsSettingPatch::Ptc),
        },
        expected_revision: 4,
    });
    round_trip(SessionRequest::Attach {
        session_id: session_id(),
        since_seq: 99,
    });
    round_trip(SessionResponse::Created(summary.clone()));
    round_trip(SessionResponse::Summary(summary));
    round_trip(SessionResponse::Sessions(vec![SessionSummary {
        session_id: session_id(),
        title: None,
        workspace_id: Some(WorkspaceId::new("WS-1").expect("valid")),
        cwd: None,
        archived: true,
        model_selection: None,
        tool_mode: ToolMode::Core,
        custom_tools: vec!["bash".into()],
        settings_revision: 0,
        handoff_from: Some(session_id()),
        backend: MemberBackend::NativeSession,
        activity: ActivityState::Idle,
        created_at_ms: 3,
        updated_at_ms: 7,
        roster: None,
    }]));
    round_trip(SessionResponse::Todos(TodoListSnapshot {
        items: vec![TodoItemView {
            id: "t1".into(),
            title: "do".into(),
            description: "desc".into(),
            status: crate::TodoStatus::Pending,
            evidence: None,
            owner: None,
        }],
        current_id: Some("t1".into()),
        counts: TodoCountsView {
            pending: 1,
            in_progress: 0,
            completed: 0,
            cancelled: 0,
            total: 1,
        },
    }));
    round_trip(SessionResponse::Team(Box::new(TeamOverview {
        session_id: session_id(),
        team: TeamSnapshot {
            team_id: Some("team-1".into()),
            members: vec![TeammateView {
                team_id: "team-1".into(),
                member_id: "m-1".into(),
                name: "worker".into(),
                role: "teammate".into(),
                interaction_policy: InteractionPolicy::Interactive,
                backend: MemberBackend::NativeSession,
                head_session_id: session_id(),
                reply_to_member_id: Some("m-lead".into()),
                status: TeamAgentStatus::Running,
                residency: TeamAgentResidency::Loaded,
            }],
            unread_messages: vec![],
            revision: 1,
            last_fact_seq: 2,
        },
        tasks: TaskBoardSnapshot {
            team_id: Some("team-1".into()),
            revision: 1,
            last_fact_seq: 2,
            tasks: vec![],
        },
    })));
    round_trip(SessionResponse::Skills(SkillsCatalogView {
        skills: vec![SkillCatalogEntry {
            name: "s1".into(),
            description: "d".into(),
            scope: "project".into(),
            origin: "workspace".into(),
            path: "skills/s1/SKILL.md".into(),
        }],
        diagnostics: vec![],
    }));
    round_trip(SessionResponse::Page(Box::new(TranscriptPage {
        blocks: vec![],
        tool_calls: vec![],
        next_before_ord: None,
        timeline_epoch: 1,
    })));
    round_trip(SessionResponse::Ack);

    round_trip(WorkspaceRequest::List);
    round_trip(WorkspaceRequest::Create {
        path: "/work".into(),
    });
    round_trip(WorkspaceRequest::Rename {
        workspace_id: WorkspaceId::new("WS-1").expect("valid"),
        title: "主项目".into(),
    });
    round_trip(WorkspaceRequest::Delete {
        workspace_id: WorkspaceId::new("WS-1").expect("valid"),
    });
    round_trip(WorkspaceRequest::MoveSession {
        session_id: session_id(),
        workspace_id: WorkspaceId::new("WS-1").expect("valid"),
    });
    round_trip(WorkspaceResponse::Created(WorkspaceEntry {
        id: WorkspaceId::new("WS-1").expect("valid"),
        path: "/work".into(),
        title: "主项目".into(),
        order: 1,
        session_ids: vec![session_id()],
        missing_dir: false,
    }));
    round_trip(WorkspaceRequest::Clone {
        url: "https://github.com/QAQTam/QAQHarness.git".into(),
        target_dir: "/work/QAQHarness".into(),
        branch: Some("main".into()),
        depth: Some(1),
        grant: GitAuthGrantMode::UseExisting,
    });
    round_trip(WorkspaceRequest::CancelClone {
        clone_id: "clone-1".into(),
    });
    round_trip(WorkspaceRequest::ListClones);
    round_trip(WorkspaceResponse::AuthGrantRequired(GitAuthGrantChallenge {
        provider: "GitHub".into(),
        host: "github.com".into(),
        repo_slug: Some("QAQTam/QAQHarness".into()),
        login: Some("QAQTam".into()),
        action_label: "克隆仓库".into(),
        scopes: vec!["repo".into()],
        is_ssh_remote: false,
        denied_remembered: false,
    }));
    round_trip(WorkspaceResponse::CloneStarted {
        clone_id: "clone-1".into(),
        target_dir: "/work/QAQHarness".into(),
    });
    let clone_view = WorkspaceCloneView {
        clone_id: "clone-1".into(),
        url: "https://github.com/QAQTam/QAQHarness.git".into(),
        target_dir: "/work/QAQHarness".into(),
        state: WorkspaceCloneState::Receiving {
            percent: Some(42),
            stage: "Receiving objects".into(),
        },
        updated_at_ms: 1_700_000_000_000,
    };
    round_trip(WorkspaceResponse::Clones(vec![clone_view.clone()]));
    round_trip(WorkspaceResponse::CloneCancelAck { cancelled: true });
    round_trip(DaemonEvent::WorkspaceCloneUpdated(clone_view));
    round_trip(WorkspaceCloneState::Starting);
    round_trip(WorkspaceCloneState::Registering);
    round_trip(WorkspaceCloneState::Succeeded {
        workspace: WorkspaceEntry {
            id: WorkspaceId::new("WS-2").expect("valid"),
            path: "/work/QAQHarness".into(),
            title: "QAQHarness".into(),
            order: 2,
            session_ids: vec![],
            missing_dir: false,
        },
    });
    round_trip(WorkspaceCloneState::Failed {
        message: "network error".into(),
        retryable: true,
    });
    round_trip(WorkspaceCloneState::Cancelled);
}

#[test]
fn system_and_command_domains_round_trip() {
    for request in [
        SystemRequest::Health,
        SystemRequest::Activity,
        SystemRequest::Version,
        SystemRequest::Stop { graceful: true },
        SystemRequest::StopIfIdle,
    ] {
        round_trip(request);
    }
    round_trip(SystemResponse::Version {
        build_id: "b1".into(),
        protocol_rev: PROTOCOL_REV,
    });
    round_trip(SystemResponse::StopAck {
        accepted: false,
        reason: Some("busy".into()),
    });
    round_trip(CommandRequest::SendPrompt {
        session_id: session_id(),
        input_id: InputId::new("IN-1").expect("valid"),
        text: "hi".into(),
        attachments: vec![],
        images: vec![ImageRefView {
            hash: content_hash(),
            len: 8,
            mime_type: "image/png".into(),
        }],
    });
    round_trip(CommandRequest::RespondInteraction {
        session_id: session_id(),
        interaction_id: InteractionId::new("INT-0").expect("valid"),
        resolution: CommandInteractionResolution::Approve {
            scope: PermissionGrantScope::Persistent,
        },
    });
    round_trip(CommandRequest::RespondInteraction {
        session_id: session_id(),
        interaction_id: InteractionId::new("INT-1").expect("valid"),
        resolution: CommandInteractionResolution::Reject {
            text: "no".into(),
        },
    });
    round_trip(CommandRequest::RespondInteraction {
        session_id: session_id(),
        interaction_id: InteractionId::new("INT-2").expect("valid"),
        resolution: CommandInteractionResolution::Answer {
            answers: vec![AskAnswer {
                question_id: "q1".into(),
                answers: vec!["选 B".into()],
            }],
        },
    });
    round_trip(CommandRequest::RespondInteraction {
        session_id: session_id(),
        interaction_id: InteractionId::new("INT-3").expect("valid"),
        resolution: CommandInteractionResolution::Dismiss,
    });
    round_trip(CommandRequest::ExecInterrupt {
        exec_session_id: ExecSessionId::new("execs_01").expect("valid"),
    });
    round_trip(CommandRequest::ExecTerminate {
        exec_session_id: ExecSessionId::new("execs_01").expect("valid"),
    });
    round_trip(CommandRequest::StopTeam {
        team_id: "team-1".into(),
    });
    round_trip(CommandRequest::DeleteTeam {
        team_id: "team-1".into(),
    });
    round_trip(SessionEvent::MemberSessionAdvanced {
        team_id: "team-1".into(),
        member_id: "m-1".into(),
        name: "worker".into(),
        previous_session_id: session_id(),
        new_session_id: SessionId::new("SES-01M8CJZ6RV4A70EV0V0ABFXV2W").expect("valid"),
        interaction_policy: InteractionPolicy::AutonomousSandbox,
    });
    round_trip(CommandResponse::Accepted {
        input_id: InputId::new("IN-1").expect("valid"),
    });
    round_trip(CommandResponse::CancelAccepted);
    round_trip(CommandResponse::InteractionAccepted);
    round_trip(CommandRequest::SetAcpMode {
        session_id: session_id(),
        mode_id: "code".into(),
    });
    round_trip(CommandRequest::SetAcpConfigOption {
        session_id: session_id(),
        config_id: "model".into(),
        value: AcpConfigValue::Select("m1".into()),
    });
    round_trip(CommandRequest::SetAcpConfigOption {
        session_id: session_id(),
        config_id: "auto".into(),
        value: AcpConfigValue::Boolean(true),
    });
    round_trip(CommandResponse::AcpOptionsUpdated(AcpSessionOptionsView {
        modes: Some(AcpModeStateView {
            current_mode_id: "code".into(),
            available_modes: vec![],
        }),
        config_options: vec![],
    }));
    round_trip(SessionEvent::AcpOptionsUpdated {
        session_id: session_id(),
        options: AcpSessionOptionsView::default(),
    });
}

#[test]
fn shell_marketplace_config_domains_round_trip() {
    round_trip(ShellRequest::Open {
        session_id: Some(session_id()),
        cols: 120,
        rows: 40,
        cwd: Some("/tmp".into()),
        shell: None,
    });
    round_trip(ShellRequest::Open {
        session_id: None,
        cols: 80,
        rows: 24,
        cwd: None,
        shell: Some("/bin/bash".into()),
    });
    round_trip(ShellRequest::Write {
        shell_id: "sh1".into(),
        bytes: Bytes::from_static(b"\x03"),
    });
    round_trip(ShellRequest::Resize {
        shell_id: "sh1".into(),
        cols: 80,
        rows: 24,
    });
    round_trip(ShellRequest::List { session_id: None });
    round_trip(ShellResponse::Opened(ShellView {
        shell_id: "sh1".into(),
        pid: 4242,
        shell: "bash".into(),
        cwd: "/tmp".into(),
        cols: 120,
        rows: 40,
        output_offset: 1024,
        exited: false,
    }));
    round_trip(ShellResponse::Written { bytes_written: 3 });
    round_trip(ShellResponse::Shells(vec![]));
    round_trip(MarketplaceRequest::Search {
        query: "q".into(),
        limit: 5,
    });
    round_trip(MarketplaceResponse::Items(vec![MarketplaceItem {
        id: "i".into(),
        name: "n".into(),
        version: "1.0.0".into(),
        description: "d".into(),
        installed: true,
    }]));
    round_trip(MarketplaceResponse::Ack);
    round_trip(ConfigRequest::GetHooksConfig);
    round_trip(ConfigRequest::SetHooksConfig {
        value: JsonText::new("{}"),
    });
    round_trip(ConfigRequest::LoadFull);
    round_trip(ConfigRequest::PatchFull {
        patch: JsonText::new("{}"),
    });
    round_trip(ConfigRequest::ListProviders);
    round_trip(ConfigRequest::ListProviderPresets);
    round_trip(ConfigRequest::ProbeProviderModels {
        provider_id: "glm-coding-plan".into(),
    });
    round_trip(ConfigRequest::UpsertProviderModelsBatch {
        provider_id: "glm-coding-plan".into(),
        models: JsonText::new("[]"),
        expected_revision: 5,
    });
    round_trip(ConfigRequest::SetDefaultModel {
        selection: ModelSelection::default(),
        expected_revision: 5,
    });
    round_trip(ConfigRequest::ReloadAgents);
    round_trip(ConfigRequest::ListAcpAgents);
    round_trip(ConfigRequest::ScanAcpAgents);
    round_trip(ConfigRequest::UpsertAcpAgent {
        agent: AcpAgentDraft {
            id: "my-acp".into(),
            display_name: "My ACP".into(),
            command: "/usr/bin/my-acp".into(),
            args: vec!["serve".into()],
            env: vec![("KEY".into(), "VALUE".into())],
            enabled: true,
        },
    });
    round_trip(ConfigRequest::DeleteAcpAgent {
        agent_id: "my-acp".into(),
    });
    round_trip(ConfigRequest::ProbeAcpAgent {
        agent_id: "agy".into(),
    });
    round_trip(ConfigRequest::InspectHooks {
        workspace_root: Some("D:/work/demo".into()),
    });
    round_trip(ConfigRequest::SetProjectHooksTrust {
        workspace_root: "D:/work/demo".into(),
        trusted: true,
        expected_digest: "deadbeef".into(),
    });
    round_trip(ConfigResponse::HooksOverview(HooksOverviewView {
        global_dir: "/home/user/.local/share/qaqh/hooks".into(),
        project_dir: Some("D:/work/demo/.qaqh/hooks".into()),
        entries: vec![HookEntryView {
            name: "PreToolUse#guard.sh#0".into(),
            event: "PreToolUse".into(),
            matcher: Some("exec_command".into()),
            kind: "command".into(),
            target: "bin/guard.sh".into(),
            timeout_secs: Some(10),
            async_run: false,
            block_on_failure: true,
            env_count: 1,
            source: HookSourceView::ProjectFile {
                path: "D:/work/demo/.qaqh/hooks/guard.json".into(),
            },
        }],
        warnings: vec!["skip unknown hook event name `Foo`".into()],
        project_trust: Some(ProjectHooksTrustView {
            workspace_root: "d:/work/demo".into(),
            current_digest: Some("deadbeef".into()),
            trusted: false,
            recorded_digest: None,
            decided_at: None,
            store_corrupt: false,
        }),
    }));
    round_trip(ConfigRequest::StartSandboxPreflight { force: true });
    round_trip(ConfigRequest::SandboxPreflightStatus);
    round_trip(ConfigResponse::SandboxPreflight(SandboxPreflightReportView {
        run_id: "preflight_1_1".into(),
        state: SandboxPreflightStateView::Completed,
        platform: "Windows".into(),
        effective_backend: SandboxBackendView::WindowsProcessContainer,
        filesystem_write_enforced: true,
        network_isolation_enforced: false,
        pty_supported: false,
        elevated: false,
        progress_percent: 100,
        current_step_id: None,
        steps: vec![
            SandboxPreflightStepView {
                id: "mxc_platform".into(),
                label: "MXC ProcessContainer 平台与后端预检（advisory）".into(),
                status: SandboxPreflightStepStatusView::Passed,
                detail: "MXC 平台前置通过（advisory，不是证明）".into(),
                remediation: None,
                required: true,
                duration_ms: Some(3),
            },
            SandboxPreflightStepView {
                id: "mxc_policy_shape".into(),
                label: "MXC 生产同形策略生成与静态前置 probe".into(),
                status: SandboxPreflightStepStatusView::Passed,
                detail: "生产同形策略已生成并经静态 probe 前置；probe 仅作准入，不是证明".into(),
                remediation: None,
                required: true,
                duration_ms: Some(5),
            },
            SandboxPreflightStepView {
                id: "mxc_write_isolation".into(),
                label: "MXC 行为探针：授权写入正对照与越界/受保护路径写入拒绝".into(),
                status: SandboxPreflightStepStatusView::Passed,
                detail: "授权目录写成功；越界写、受保护路径写被拒且宿主未变".into(),
                remediation: None,
                required: true,
                duration_ms: Some(20),
            },
            SandboxPreflightStepView {
                id: "mxc_read_isolation".into(),
                label: "MXC 行为探针：授权读取正对照与越权 canary 读取拒绝".into(),
                status: SandboxPreflightStepStatusView::Passed,
                detail: "授权文件可读；未授权用户目录 canary 不可读".into(),
                remediation: None,
                required: true,
                duration_ms: Some(15),
            },
            SandboxPreflightStepView {
                id: "mxc_network_isolation".into(),
                label: "MXC 行为探针：默认拒绝宿主 loopback 网络".into(),
                status: SandboxPreflightStepStatusView::Warning,
                detail: "网络维度 NotVerified（未实测）".into(),
                remediation: Some("无法建立有效的 loopback 负向测试；网络隔离保持“未实测”。修复环境后请重新自检。".into()),
                required: true,
                duration_ms: Some(10),
            },
        ],
        remediations: vec!["无法建立有效的 loopback 负向测试；网络隔离保持“未实测”。修复环境后请重新自检。".into()],
        started_at_ms: 1_700_000_000_000,
        finished_at_ms: Some(1_700_000_000_050),
    }));
    round_trip(ConfigResponse::AcpProbe(AcpProbeResultView {
        agent_id: "agy".into(),
        protocol_version: "1".into(),
        agent_name: Some("Antigravity".into()),
        agent_version: Some("1.2.3".into()),
        supports_load_session: true,
        auth_methods: vec!["oauth".into()],
    }));
    round_trip(ConfigResponse::HooksConfig(JsonText::new("{}")));
    round_trip(ConfigResponse::Providers {
        raw: JsonText::new("{}"),
        revision: 5,
    });
    round_trip(ConfigResponse::ProbedProviderModels {
        provider_id: "glm-coding-plan".into(),
        models: vec![ProbedModelView {
            id: "glm-5.4".into(),
            display_name: None,
            context_window: Some(1_048_576),
            max_output_tokens: None,
            image_input: Some(true),
            tool_calls: Some(true),
            reasoning: Some(true),
            reasoning_levels: vec!["low".into(), "high".into(), "max".into()],
            default_reasoning_effort: Some("max".into()),
            already_configured: false,
        }],
    });
    round_trip(ConfigResponse::ProviderPresets(vec![ProviderPresetView {
        id: "deepseek".into(),
        name: "DeepSeek".into(),
        base_url: "https://api.deepseek.com".into(),
        wire: Wire::Responses,
        credential: CredentialSource::DeepseekAccount,
    }]));
    round_trip(ConfigResponse::AcpAgents(vec![AcpAgentView {
        id: "agy".into(),
        display_name: "Antigravity CLI (ACP)".into(),
        command: "agy".into(),
        args: vec!["acp".into()],
        env: vec![("KEY".into(), "VALUE".into())],
        enabled: true,
        origin: AcpAgentOrigin::Preset,
        availability: AcpAvailability::Ready {
            resolved_path: "/usr/bin/agy".into(),
        },
        last_probe: Some(AcpProbeResultView {
            agent_id: "agy".into(),
            protocol_version: "1".into(),
            agent_name: Some("Antigravity".into()),
            agent_version: Some("1.2.3".into()),
            supports_load_session: true,
            auth_methods: vec!["oauth".into()],
        }),
    }]));
    round_trip(ConfigResponse::AcpAgents(vec![AcpAgentView {
        id: "custom".into(),
        display_name: "Custom".into(),
        command: "custom".into(),
        args: vec![],
        env: vec![],
        enabled: false,
        origin: AcpAgentOrigin::Custom,
        availability: AcpAvailability::Disabled,
        last_probe: None,
    }]));
    round_trip(AcpAvailability::NotFound);
    round_trip(AcpAvailability::ProbeFailed {
        reason: "exit 1".into(),
    });
    round_trip(ConfigResponse::Reloaded);
}

#[test]
fn sandbox_backend_view_uses_pascal_case_mxc_vocabulary() {
    use serde::Deserialize;
    use serde::de::value::{Error as ValueError, StrDeserializer};

    let backend = SandboxBackendView::deserialize(StrDeserializer::<ValueError>::new(
        "WindowsProcessContainer",
    ))
    .expect("PascalCase MXC variant must deserialize");
    assert_eq!(backend, SandboxBackendView::WindowsProcessContainer);

    let layered = SandboxBackendView::deserialize(StrDeserializer::<ValueError>::new(
        "WindowsLayeredIsolationPsec",
    ))
    .expect("PascalCase WindowsLayeredIsolationPsec variant must deserialize");
    assert_eq!(layered, SandboxBackendView::WindowsLayeredIsolationPsec);

    for removed in ["WindowsToken", "WindowsRedirect"] {
        assert!(
            SandboxBackendView::deserialize(StrDeserializer::<ValueError>::new(removed)).is_err(),
            "removed Windows backend `{removed}` must fail closed"
        );
    }
}

#[test]
fn account_pairing_gitx_fs_catalog_domains_round_trip() {
    round_trip(AccountRequest::SiwcStatus);
    round_trip(AccountRequest::SiwcSignInPoll {
        flow_id: "f1".into(),
    });
    round_trip(AccountRequest::DsSignInStart { locale: "zh".into() });
    round_trip(AccountRequest::DsAckBonus {
        order_id: "o1".into(),
    });
    round_trip(AccountResponse::SiwcStatus(SiwcStatusView {
        status: SiwcConnectionState::Connected,
        sharing: true,
        profiles: 1,
        usage_url: "https://example.com".into(),
        api_base: "https://api.example.com".into(),
        profile_id: Some("p1".into()),
        label: Some("主号".into()),
        email: None,
        name: None,
        error: None,
    }));
    round_trip(AccountResponse::DsStatus(DsAccountStatusView {
        signed_in: false,
        account: None,
        storage_error: None,
        inference_origin: "https://api.deepseek.com".into(),
        usage_url: "https://platform.deepseek.com/usage".into(),
        top_up_url: "https://platform.deepseek.com/top_up".into(),
        flow: DsAccountFlowView {
            attempt_id: None,
            state: DsFlowState::Idle,
            authorize_url: None,
            expires_at_ms: 0,
            error: None,
        },
        revoke: DsRevokeOutcomeView {
            state: "idle".into(),
            attempts: 0,
            message: None,
        },
    }));
    round_trip(AccountResponse::DsModels(vec![DsAccountModelView {
        id: Some("deepseek-chat".into()),
        raw: JsonText::new("{\"id\":\"deepseek-chat\"}"),
    }]));
    round_trip(PairingRequest::CreateInvite { ttl_ms: 60_000 });
    round_trip(PairingRequest::Redeem {
        code: "ABC".into(),
        client_kind: ClientKind::Mobile,
    });
    round_trip(PairingResponse::Redeemed {
        device_id: "d1".into(),
        token: "t".into(),
    });
    round_trip(PairingResponse::Devices(vec![DeviceView {
        device_id: "d1".into(),
        label: "手机".into(),
        paired_at_ms: 1,
        online: true,
    }]));
    round_trip(GitxRequest::Diff {
        session_id: session_id(),
        path: None,
    });
    round_trip(GitxRequest::BlameLine {
        session_id: session_id(),
        path: "src/lib.rs".into(),
        line: 42,
    });
    round_trip(GitxResponse::BlameLine(Some(GitBlameInfo {
        commit: "0123456789abcdef0123456789abcdef01234567".into(),
        short_commit: "0123456".into(),
        author: "QAQTam".into(),
        committed_at_ms: 1_766_480_000_000,
        summary: "feat: add blame".into(),
    })));
    round_trip(GitxResponse::BlameLine(None));
    round_trip(GitxResponse::Status(GitStatus {
        branch: "main".into(),
        head_sha: Some("0123456789abcdef".into()),
        detached: false,
        upstream: Some("origin/main".into()),
        dirty: true,
        ahead: Some(1),
        behind: Some(0),
        files: vec![GitFileStatus {
            path: "src/lib.rs".into(),
            index: ".".into(),
            worktree: "M".into(),
        }],
        unpushed: vec![GitUnpushedCommit {
            hash: "0123456".into(),
            subject: "feat: wip".into(),
        }],
    }));
    round_trip(GitxResponse::Diff(ContentRef::Blob {
        hash: content_hash(),
        len: 12,
    }));
    round_trip(GitxRequest::Worktrees {
        session_id: Some(session_id()),
    });
    round_trip(GitxRequest::Branches {
        session_id: session_id(),
    });
    round_trip(GitxRequest::CheckoutBranch {
        session_id: session_id(),
        branch: "feature/demo".into(),
    });
    round_trip(GitxRequest::WorktreeCreate {
        session_id: session_id(),
        branch_name: "feature/wt".into(),
        base_ref: Some("main".into()),
        create_branch: true,
        attach: true,
    });
    round_trip(GitxRequest::WorktreeBind {
        session_id: session_id(),
        worktree_id: "wt-1".into(),
    });
    round_trip(GitxRequest::WorktreeUnbind {
        session_id: session_id(),
    });
    round_trip(GitxRequest::WorktreeRemove {
        session_id: session_id(),
        worktree_id: "wt-1".into(),
        force: false,
    });
    round_trip(GitxResponse::Worktrees(vec![WorktreeView {
        id: Some("wt-1".into()),
        path: "/repo/.qaqh/worktree/wt-1".into(),
        branch: "feature/wt".into(),
        session_id: Some(session_id()),
        managed: true,
        missing_dir: false,
    }]));
    round_trip(GitxResponse::Branches(vec![GitBranchView {
        name: "main".into(),
        current: true,
        head_sha: Some("0123456".into()),
        upstream: Some("origin/main".into()),
        worktree_path: None,
    }]));
    round_trip(GitxResponse::BranchCheckedOut {
        branch: "feature/demo".into(),
    });
    round_trip(GitxResponse::WorktreeCreated(WorktreeView {
        id: Some("wt-2".into()),
        path: "/repo/.qaqh/worktree/wt-2".into(),
        branch: "feature/wt".into(),
        session_id: Some(session_id()),
        managed: true,
        missing_dir: false,
    }));
    round_trip(GitxResponse::WorktreeBound(WorktreeView {
        id: Some("wt-2".into()),
        path: "/repo/.qaqh/worktree/wt-2".into(),
        branch: "feature/wt".into(),
        session_id: Some(session_id()),
        managed: true,
        missing_dir: false,
    }));
    round_trip(GitxResponse::WorktreeUnbound { unbound: true });
    round_trip(GitxResponse::WorktreeRemoved);
    round_trip(GitxRequest::Stage {
        session_id: session_id(),
        paths: vec!["src/lib.rs".into()],
    });
    round_trip(GitxRequest::Unstage {
        session_id: session_id(),
        paths: vec!["src/lib.rs".into()],
    });
    round_trip(GitxRequest::CommitStaged {
        session_id: session_id(),
        message: "feat: staged commit".into(),
    });
    round_trip(GitxRequest::Remotes {
        session_id: session_id(),
    });
    round_trip(GitxRequest::Fetch {
        session_id: session_id(),
        remote: Some("origin".into()),
        prune: true,
        grant: GitAuthGrantMode::UseExisting,
    });
    round_trip(GitxRequest::Pull {
        session_id: session_id(),
        remote: None,
        branch: Some("main".into()),
        rebase: false,
        grant: GitAuthGrantMode::AllowOnce,
    });
    round_trip(GitxRequest::Push {
        session_id: session_id(),
        remote: Some("github".into()),
        branch: Some("main".into()),
        set_upstream: true,
        force_with_lease: false,
        grant: GitAuthGrantMode::AllowAndRemember {
            scope: GitAuthGrantScope::Repo {
                host: "github.com".into(),
                slug: "owner/repo".into(),
            },
        },
    });
    round_trip(GitxRequest::AuthGrants);
    round_trip(GitxRequest::SetAuthGrant {
        scope: GitAuthGrantScope::Host {
            host: "github.com".into(),
        },
        provider: "GitHub".into(),
        allow: true,
    });
    round_trip(GitxRequest::RevokeAuthGrant {
        scope: GitAuthGrantScope::Host {
            host: "github.com".into(),
        },
    });
    round_trip(GitxResponse::Staged { count: 1 });
    round_trip(GitxResponse::Unstaged { count: 1 });
    round_trip(GitxResponse::Remotes(vec![GitRemoteView {
        name: "origin".into(),
        fetch_url: "https://github.com/owner/repo.git".into(),
        push_url: "https://github.com/owner/repo.git".into(),
        host: Some("github.com".into()),
        repo_slug: Some("owner/repo".into()),
        transport: GitRemoteTransport::Https,
    }]));
    round_trip(GitxResponse::Fetched {
        remote: "origin".into(),
        updated_refs: 2,
    });
    round_trip(GitxResponse::Pulled {
        remote: "origin".into(),
        branch: "main".into(),
        head_sha: "0123456789abcdef".into(),
        fast_forwarded: true,
    });
    round_trip(GitxResponse::Pushed {
        remote: "origin".into(),
        branch: "main".into(),
        upstream: Some("origin/main".into()),
        summary: "main -> main".into(),
    });
    round_trip(GitxResponse::AuthGrantRequired(GitAuthGrantChallenge {
        provider: "GitHub".into(),
        host: "github.com".into(),
        repo_slug: Some("owner/repo".into()),
        login: Some("octocat".into()),
        action_label: "推送".into(),
        scopes: vec!["repo".into()],
        is_ssh_remote: false,
        denied_remembered: false,
    }));
    round_trip(GitxResponse::AuthGrants(vec![GitAuthGrantView {
        provider: "GitHub".into(),
        host: "github.com".into(),
        scope: GitAuthGrantScope::Repo {
            host: "github.com".into(),
            slug: "owner/repo".into(),
        },
        login: Some("octocat".into()),
        allow: true,
        updated_at_ms: 1_766_480_000_000,
    }]));
    round_trip(GitxResponse::AuthGrantUpdated(GitAuthGrantView {
        provider: "GitHub".into(),
        host: "github.com".into(),
        scope: GitAuthGrantScope::Host {
            host: "github.com".into(),
        },
        login: None,
        allow: false,
        updated_at_ms: 1_766_480_000_000,
    }));
    round_trip(GitxResponse::AuthGrantRevoked { removed: true });
    round_trip(ChoiceTone::Primary);
    round_trip(ChoiceTone::Tonal);
    round_trip(ChoiceTone::Subtle);
    round_trip(ChoiceTone::Danger);
    assert!(!GitxRequest::Remotes {
        session_id: session_id()
    }
    .is_mutating());
    assert!(!GitxRequest::AuthGrants.is_mutating());
    assert!(GitxRequest::Stage {
        session_id: session_id(),
        paths: vec!["a.rs".into()]
    }
    .is_mutating());
    assert!(GitxRequest::Unstage {
        session_id: session_id(),
        paths: vec!["a.rs".into()]
    }
    .is_mutating());
    assert!(GitxRequest::CommitStaged {
        session_id: session_id(),
        message: "m".into()
    }
    .is_mutating());
    assert!(GitxRequest::Fetch {
        session_id: session_id(),
        remote: None,
        prune: false,
        grant: GitAuthGrantMode::Anonymous
    }
    .is_mutating());
    assert!(GitxRequest::Pull {
        session_id: session_id(),
        remote: None,
        branch: None,
        rebase: false,
        grant: GitAuthGrantMode::UseExisting
    }
    .is_mutating());
    assert!(GitxRequest::Push {
        session_id: session_id(),
        remote: None,
        branch: None,
        set_upstream: false,
        force_with_lease: false,
        grant: GitAuthGrantMode::AllowOnce
    }
    .is_mutating());
    assert!(GitxRequest::SetAuthGrant {
        scope: GitAuthGrantScope::Host {
            host: "github.com".into()
        },
        provider: "GitHub".into(),
        allow: true
    }
    .is_mutating());
    assert!(GitxRequest::RevokeAuthGrant {
        scope: GitAuthGrantScope::Host {
            host: "github.com".into()
        }
    }
    .is_mutating());
    round_trip(FsRequest::ReadRange {
        session_id: session_id(),
        path: "a.txt".into(),
        offset: 8,
        len: 4096,
    });
    round_trip(FsRequest::Write {
        session_id: session_id(),
        path: "a.txt".into(),
        bytes: Bytes::from_static(b"x"),
    });
    round_trip(FsResponse::Entries(vec![FsEntry {
        path: "a.txt".into(),
        kind: FsKind::File,
        len: 1,
        modified_at_ms: 2,
    }]));
    round_trip(FsResponse::Bytes {
        offset: 0,
        bytes: Bytes::new(),
    });
    round_trip(FsResponse::Written { bytes_written: 1 });
    round_trip(ToolCatalogRequest::Get {
        session_id: session_id(),
    });
    round_trip(ToolCatalogResponse::Catalog(Box::new(ToolCatalog::new(
        ToolMode::Standard,
        vec![],
    ))));
}

#[test]
fn stream_frames_and_events_round_trip() {
    round_trip(StreamKind::Control);
    round_trip(StreamKind::SessionEvents {
        session_id: session_id(),
        since_seq: 0,
    });
    round_trip(StreamKind::ShellPty {
        shell_id: "sh".into(),
        from_offset: 4,
    });
    round_trip(StreamKind::BlobTransfer {
        role: BlobTransferRole::ServerPush,
    });
    round_trip(StreamKind::BlobTransfer {
        role: BlobTransferRole::ClientFetch {
            hash: content_hash(),
        },
    });
    round_trip(StreamKind::BlobTransfer {
        role: BlobTransferRole::ClientUpload {
            session_id: session_id(),
            hash: content_hash(),
            len: 512,
        },
    });
    round_trip(ShellOutputFrame {
        meta: FrameMeta {
            seq: 1,
            server_ts_ms: 2,
            delivery: DeliveryClass::Reliable,
        },
        start_offset: 0,
        end_offset: 4,
        bytes: Bytes::from_static(b"\x1b[31m"),
    });
    round_trip(BlobChunkFrame {
        meta: FrameMeta {
            seq: 2,
            server_ts_ms: 3,
            delivery: DeliveryClass::Replaceable,
        },
        hash: content_hash(),
        offset: 0,
        bytes: Bytes::from_static(b"ab"),
        last: true,
    });
    let events = vec![
        SessionEvent::ActivityChanged {
            session_id: session_id(),
            activity: ActivityState::Cancelling,
            current_turn_id: None,
        },
        SessionEvent::TurnStarted {
            session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            input_id: Some(InputId::new("IN-1").expect("valid")),
            started_at_ms: 1,
        },
        SessionEvent::TurnPhaseChanged {
            session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            phase: TurnPhase::Running,
        },
        SessionEvent::TurnFinished {
            session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            terminal: TurnTerminal::Completed,
            usage: UsageInfo::default(),
        },
        SessionEvent::ContextUsageObserved {
            session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            model: "deepseek-chat".into(),
            usage: UsageInfo {
                input_tokens: 1200,
                output_tokens: 80,
                cached_input_tokens: Some(900),
                reasoning_tokens: Some(40),
            },
        },
        SessionEvent::ProviderRetrying {
            session_id: session_id(),
            attempt: 2,
            max_attempts: 5,
            delay_ms: 500,
            reason: "rate_limit".into(),
        },
        SessionEvent::AnswerDelta {
            session_id: session_id(),
            block_id: BlockId::new("B1").expect("valid"),
            text: "x".into(),
        },
        SessionEvent::ReasoningDelta {
            session_id: session_id(),
            block_id: BlockId::new("B1").expect("valid"),
            text: "y".into(),
        },
        SessionEvent::BlockFinal {
            session_id: session_id(),
            block_id: BlockId::new("B1").expect("valid"),
            content: ContentRef::Inline { text: "z".into() },
        },
        SessionEvent::TimelineAppended {
            session_id: session_id(),
            block: Box::new(BlockView {
                block_id: BlockId::new("B1").expect("valid"),
                turn_id: Some(TurnId::new("T1").expect("valid")),
                ord: 1,
                kind: BlockKind::Answer,
                content: ContentRef::Inline { text: "z".into() },
                tool_call_id: None,
                created_at_ms: 9,
                actor: None,
                purpose: None,
                model: Some("deepseek-chat".into()),
                usage: None,
                generated_ms: Some(45),
                images: vec![],
                attachments: vec![],
                inter_agent: None,
                subagent_terminal: None,
            }),
        },
        SessionEvent::TimelineTruncated {
            session_id: session_id(),
            from_turn_id: TurnId::new("T1").expect("valid"),
            removed_turn_ids: vec![TurnId::new("T1").expect("valid")],
            timeline_epoch: 5,
        },
        SessionEvent::ToolCallUpdated {
            session_id: session_id(),
            call: Box::new(ToolCallView {
                tool_call_id: ToolCallId::new("C1").expect("valid"),
                turn_id: Some(TurnId::new("T1").expect("valid")),
                tool_name: "read".into(),
                description: None,
                target_summary: None,
                status: ToolCallStatus::Succeeded,
                started_at_ms: 1,
                finished_at_ms: Some(2),
                args: None,
                output: None,
                output_truncated: false,
                diff: None,
                code_delta: None,
                metrics: None,
                exec_session_id: None,
                interaction_id: None,
                effects: vec![],

                view: None,
                failure: None,
            }),
        },
        SessionEvent::ToolArgumentsDelta {
            session_id: session_id(),
            tool_call_id: ToolCallId::new("C1").expect("valid"),
            tool_name: "edit".into(),
            delta: "{\"path\":".into(),
            lines_added: Some(3),
            lines_removed: Some(1),
            target_files: vec!["a.rs".into()],
            preview: Some(Box::new(ToolArgumentsPreview {
                description: Some("更新结构".into()),
                target_summary: Some("a.rs".into()),
            })),
            args_complete: false,
        },
        SessionEvent::ToolOutputDelta {
            session_id: session_id(),
            tool_call_id: ToolCallId::new("C1").expect("valid"),
            text: "ok\n".into(),
        },
        SessionEvent::InteractionRequested {
            session_id: session_id(),
            interaction: Box::new(InteractionView {
                interaction_id: InteractionId::new("I1").expect("valid"),
                turn_id: Some(TurnId::new("T1").expect("valid")),
                kind: InteractionKind::Permission,
                tool_call_id: Some(ToolCallId::new("C1").expect("valid")),
                title: "t".into(),
                body: "b".into(),
                options: vec!["允许".into(), "拒绝".into()],
                choices: vec![InteractionChoiceView {
                    decision: PermissionDecisionKind::Approved,
                    label: "允许".into(),
                    description: None,
                    tone: ChoiceTone::Primary,
                }],
                questions: vec![],
                permission: Some(PermissionRequestView {
                    tool_name: "write".into(),
                    action_summary: None,
                    justification: None,
                    reason: "write file".into(),
                    paths: vec!["a.rs".into()],
                    category: "write".into(),
                    level: 2,
                    risk: "medium".into(),
                    consequence: "modifies file".into(),
                }),
                auth: None,
                expires_at_ms: None,
            }),
        },
        SessionEvent::InteractionRequested {
            session_id: session_id(),
            interaction: Box::new(InteractionView {
                interaction_id: InteractionId::new("I2").expect("valid"),
                turn_id: Some(TurnId::new("T1").expect("valid")),
                kind: InteractionKind::Auth,
                tool_call_id: Some(ToolCallId::new("C2").expect("valid")),
                title: "GitHub 授权登录".into(),
                body: "在浏览器输入验证码完成授权".into(),
                options: vec![],
                choices: vec![],
                questions: vec![],
                permission: None,
                auth: Some(AuthInteractionView {
                    provider: "github".into(),
                    user_code: "ABCD-1234".into(),
                    verification_uri: "https://github.com/login/device".into(),
                    scopes: vec!["repo".into(), "workflow".into()],
                }),
                expires_at_ms: Some(1_900_000_000_000),
            }),
        },
        SessionEvent::InteractionResolved {
            session_id: session_id(),
            interaction_id: InteractionId::new("I2").expect("valid"),
            resolution: InteractionResolution::AuthCompleted {
                account: Some("QAQTam".into()),
            },
        },
        SessionEvent::InteractionResolved {
            session_id: session_id(),
            interaction_id: InteractionId::new("I1").expect("valid"),
            resolution: InteractionResolution::Approved {
                scope: PermissionGrantScope::Once,
            },
        },
        SessionEvent::ExecSessionUpdated {
            session_id: session_id(),
            exec: Box::new(ExecSessionSnapshot {
                exec_session_id: ExecSessionId::new("execs_01A").expect("valid"),
                command: "yes".into(),
                tty: false,
                finished: false,
                exit_code: None,
                next_offset: 10,
                output: None,
                state: ExecSessionStateView::Running,
                owner_session_id: session_id(),
                origin_turn_id: Some(TurnId::new("T1").expect("valid")),
                origin_call_id: Some(ToolCallId::new("C1").expect("valid")),
                cwd: None,
                started_at_ms: 1,
                finished_at_ms: None,
                output_preview: String::new(),
                preview_start_offset: 0,
                output_complete: false,
                capture_omitted_bytes: 0,
                stream_dropped_bytes: 0,
            }),
        },
        SessionEvent::ExecOutputDelta {
            session_id: session_id(),
            exec_session_id: ExecSessionId::new("execs_01A").expect("valid"),
            start_offset: 0,
            end_offset: 10,
            text: "0123456789".into(),
            spilled: true,
        },
        SessionEvent::PinnedCompactionChanged {
            session_id: session_id(),
            summary: None,
        },
        SessionEvent::CatalogChanged {
            session_id: session_id(),
        },
        SessionEvent::SessionMetaChanged {
            session_id: session_id(),
            title: Some("新标题".into()),
        },
        SessionEvent::SubagentUpdated {
            session_id: session_id(),
            subagent: SubagentSummary {
                session_id: session_id(),
                nickname: Some("同事".into()),
                status: TeamAgentStatus::Idle,
                residency: TeamAgentResidency::Loaded,
            },
        },
        SessionEvent::GoalUpdated {
            session_id: session_id(),
            goal: None,
        },
        SessionEvent::HandoffSealed {
            session_id: session_id(),
            sealed_session_id: session_id(),
            successor_session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            summary: ContentRef::Inline {
                text: "交接".into(),
            },
            at_ms: 123,
        },
        SessionEvent::PromptBlocked {
            session_id: session_id(),
            reason: "busy".into(),
        },
        SessionEvent::SessionRemoved {
            session_id: session_id(),
        },
        SessionEvent::ResyncRequired {
            session_id: session_id(),
            reason: ResyncReason::CursorGap,
            timeline_epoch: 9,
        },
    ];
    for event in &events {
        round_trip(event.clone());
        frame_round_trip(SessionEventFrame {
            meta: FrameMeta {
                seq: 1,
                server_ts_ms: 1,
                delivery: event.delivery(),
            },
            event: event.clone(),
        });
        assert_eq!(event.session_id(), &session_id());
    }

    assert_eq!(
        SessionEvent::AnswerDelta {
            session_id: session_id(),
            block_id: BlockId::new("B1").expect("valid"),
            text: String::new(),
        }
        .delivery(),
        DeliveryClass::Replaceable
    );
    assert_eq!(
        SessionEvent::TurnFinished {
            session_id: session_id(),
            turn_id: TurnId::new("T1").expect("valid"),
            terminal: TurnTerminal::Completed,
            usage: UsageInfo::default(),
        }
        .delivery(),
        DeliveryClass::Reliable,
        "终态事件绝不许被合帧丢掉"
    );
}

#[test]
fn control_envelopes_round_trip_and_carry_the_idempotency_key() {
    let call = ControlCall {
        command_id: "cmd-1".into(),
        request: ControlRequest::ToolCatalog(ToolCatalogRequest::Get {
            session_id: session_id(),
        }),
    };
    frame_round_trip(call.clone());
    let reply = ControlReply {
        command_id: call.command_id.clone(),
        response: ControlResponse::Error(RpcError {
            code: ErrorCode::StaleCursor,
            message: "timeline epoch changed".into(),
            retryable: false,
        }),
    };
    frame_round_trip(reply.clone());
    assert_eq!(reply.command_id, call.command_id, "回执必须带同一个幂等键");
}

#[test]
fn stale_timeline_epoch_and_version_mismatch_fail_closed() {

    let stale = ControlReply {
        command_id: "c".into(),
        response: ControlResponse::Error(RpcError {
            code: ErrorCode::StaleCursor,
            message: "epoch 3 != 4".into(),
            retryable: false,
        }),
    };
    let bytes = postcard::to_stdvec(&stale).expect("encode");
    let back: ControlReply = postcard::from_bytes(&bytes).expect("decode");
    assert_eq!(back, stale);

    let mut hello = ClientHello::new(
        "client-1",
        ClientKind::Desktop,
        ClientCredential::LocalOsUser {
            user: "qaqtam".into(),
        },
    );
    assert!(matches!(
        verify_handshake(&hello, "server-1", "build-1"),
        ServerHello::Accepted { .. }
    ));
    hello.protocol_rev = PROTOCOL_REV + 1;
    match verify_handshake(&hello, "server-1", "build-1") {
        ServerHello::Rejected(reject) => assert_eq!(
            reject.reason,
            HandshakeRejectReason::RevMismatch {
                client: PROTOCOL_REV + 1,
                server: PROTOCOL_REV
            }
        ),
        other => panic!("版本失配必须拒绝，实得 {other:?}"),
    }
    hello.protocol_rev = PROTOCOL_REV;
    hello.protocol_fingerprint = [0xAB; 32];
    match verify_handshake(&hello, "server-1", "build-1") {
        ServerHello::Rejected(reject) => assert_eq!(
            reject.reason,
            HandshakeRejectReason::FingerprintMismatch {
                client: [0xAB; 32],
                server: PROTOCOL_FINGERPRINT
            }
        ),
        other => panic!("指纹失配必须拒绝，实得 {other:?}"),
    }
}

#[test]
fn oversize_frame_is_rejected_before_allocation() {

    let mut prefix = [0u8; 4];
    prefix.copy_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
    assert_eq!(
        crate::frame::peek_frame_len(&prefix),
        Err(FrameError::TooLarge {
            declared: MAX_FRAME_BYTES + 1
        })
    );
}

fn endpoint() -> DaemonEndpoint {
    DaemonEndpoint {
        build_id: "build-2026-11-27".into(),
        channel: EndpointChannel("dev".into()),
        local_ipc: Some("/run/qaqh/daemon.sock".into()),
        iroh: None,
        protocol_rev: PROTOCOL_REV,
        protocol_fingerprint: PROTOCOL_FINGERPRINT,
        written_at_ms: 1_700_000_000_000,
    }
}

#[test]
fn wire_deserialization_rejects_malformed_session_id() {
    let bad_wire = postcard::to_stdvec(&"../../etc/passwd".to_string()).expect("encode");
    assert!(
        postcard::from_bytes::<SessionId>(&bad_wire).is_err(),
        "线缆上的路径穿越 SessionId 必须 Fail-Closed 拒绝"
    );
}

#[test]
fn daemon_endpoint_round_trips_and_rejects_stale_daemons() {
    let endpoint = endpoint();
    let bytes = endpoint.encode().expect("encode");
    assert_eq!(DaemonEndpoint::decode(&bytes).expect("decode"), endpoint);
    endpoint.validate("dev").expect("同版同渠道可连");

    let mut padded = bytes.clone();
    padded.push(0);
    assert!(DaemonEndpoint::decode(&padded).is_err());

    let mut stale_rev = endpoint.clone();
    stale_rev.protocol_rev = PROTOCOL_REV - 1;
    assert_eq!(
        stale_rev.validate("dev"),
        Err(EndpointReject::RevMismatch {
            found: PROTOCOL_REV - 1,
            expected: PROTOCOL_REV
        })
    );

    let mut stale_fingerprint = endpoint.clone();
    stale_fingerprint.protocol_fingerprint = [9u8; 32];
    assert_eq!(
        stale_fingerprint.validate("dev"),
        Err(EndpointReject::FingerprintMismatch)
    );

    assert_eq!(
        endpoint.validate("stable"),
        Err(EndpointReject::ChannelRejected {
            found: "dev".into()
        })
    );

    let empty_transport = DaemonEndpoint {
        local_ipc: None,
        iroh: None,
        ..endpoint.clone()
    };
    assert_eq!(
        empty_transport.validate("dev"),
        Err(EndpointReject::NoTransport)
    );

    let remote = DaemonEndpoint {
        local_ipc: Some("/run/qaqh/daemon.sock".into()),
        iroh: Some(IrohEndpointInfo {
            endpoint_id: [7u8; 32],
            relay_url: Some("https://relay.example".into()),
        }),
        ..endpoint.clone()
    };
    remote.validate("dev").expect("双端点同时存在合法");
    let bytes = remote.encode().expect("encode");
    assert_eq!(DaemonEndpoint::decode(&bytes).expect("decode"), remote);
}

#[test]
fn daemon_endpoint_file_round_trips_and_validates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_daemon_endpoint(dir.path(), &endpoint()).expect("write");
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some(DAEMON_ENDPOINT_FILE),
        "发现文件名永久无版本前缀"
    );
    assert!(
        !dir.path().join(format!("{DAEMON_ENDPOINT_FILE}.tmp")).exists(),
        "临时文件必须被 rename 掉，不许残留"
    );
    assert_eq!(
        read_daemon_endpoint(dir.path(), "dev").expect("read"),
        endpoint()
    );
    assert!(matches!(
        read_daemon_endpoint(dir.path(), "stable"),
        Err(EndpointReject::ChannelRejected { .. })
    ));

    let empty = tempfile::tempdir().expect("tempdir");
    assert!(matches!(
        read_daemon_endpoint(empty.path(), "dev"),
        Err(EndpointReject::Unreadable(_))
    ));
}

/// 覆盖全部 17 个 `ToolArtifactView` 变体的样例（逐字段真实值，禁止占位）。
fn all_artifact_view_variants() -> Vec<ToolArtifactView> {
    vec![
        ToolArtifactView::FileRead {
            path: "/tmp/a.rs".into(),
            content: ContentRef::Inline {
                text: "fn main() {}".into(),
            },
            line_count: Some(1),
        },
        ToolArtifactView::FileMutation {
            path: "/tmp/a.rs".into(),
            op: ToolFileOp::Patched,
            lines_added: 12,
            lines_removed: 3,
            diff: ContentRef::Blob {
                hash: content_hash(),
                len: 4096,
            },
        },
        ToolArtifactView::ImageArtifact {
            source: "read_image".into(),
            mime: "image/png".into(),
            image: ContentRef::Blob {
                hash: content_hash(),
                len: 8192,
            },
        },
        ToolArtifactView::SearchHits {
            query: "ToolCallView".into(),
            scope_path: Some("src/".into()),
            glob: Some("*.rs".into()),
            context_lines: Some(2),
            files_only: false,
            hits: vec![ToolSearchHitView {
                path: "src/stream.rs".into(),
                line: Some(205),
                excerpt: "pub struct ToolCallView {".into(),
            }],
            total_matches: Some(1),
            file_count: Some(1),
            files_scanned: Some(12),
            files_searched: Some(5),
            truncated: false,
        },
        ToolArtifactView::ExecOutput {
            exit_code: Some(0),
            output: ContentRef::Windowed {
                preview: "ok".into(),
                start_offset: 0,
                total_bytes: 2,
            },
            exec_session_id: Some("execs_01M8DEMO".into()),
            yielded: true,
            line_count: Some(1),
            output_bytes: Some(2),
        },
        ToolArtifactView::SubagentOp {
            op: ToolSubagentOpKind::Spawned,
            session_id: "SES-SUB".into(),
            name: Some("explore_task".into()),
            summary: "spawned".into(),
            task_text: Some("read the spec".into()),
        },
        ToolArtifactView::TaskBoardOp {
            op: ToolTaskBoardOpKind::Claimed,
            task_id: "TASK-1".into(),
            summary: "claimed".into(),
        },
        ToolArtifactView::WorktreeOp {
            op: ToolWorktreeOpKind::Created,
            worktree_id: Some("wt-1".into()),
            branch: Some("refactor/v4.10-kernel-pure-v3".into()),
            summary: "created".into(),
        },
        ToolArtifactView::GoalState {
            status: "active".into(),
            summary: "goal updated".into(),
        },
        ToolArtifactView::TodoSnapshot {
            items: vec![crate::TodoItemView {
                id: "t1".into(),
                title: "P5-0".into(),
                description: String::new(),
                status: crate::TodoStatus::InProgress,
                evidence: None,
                owner: Some("SES-MAIN".into()),
            }],
        },
        ToolArtifactView::AskCard {
            question_count: 2,
            document_preview: "ASK v1 ...".into(),
        },
        ToolArtifactView::WebDocument {
            url: "https://example.com/spec".into(),
            content: ContentRef::Inline {
                text: "<html>…</html>".into(),
            },
        },
        ToolArtifactView::SkillListing {
            names: vec!["qaqh-core".into()],
            resources: vec!["references/host-examples.md".into()],
            entries: vec!["skill_activate".into()],
        },
        ToolArtifactView::SurfaceAck {
            surface_id: "main".into(),
            revision: 1,
        },
        ToolArtifactView::McpCatalog {
            servers: vec![McpServerView {
                server: "ext-codex".into(),
                tools: vec![McpToolView {
                    name: "explore".into(),
                    description: "explore the workspace".into(),
                    params: Some("{query*: string}".into()),
                }],
            }],
        },
        ToolArtifactView::ControlAck {
            tool: "write_stdin".into(),
            message: "accepted".into(),
        },
        ToolArtifactView::ExploreMap {
            root: ".".into(),
            query: Some("ringing".into()),
            files_scanned: 120,
            files_parsed: 80,
            total_bytes: 1_048_576,
            truncated: false,
            languages: vec![crate::stream::ExploreLangCountView {
                label: "Rust".into(),
                count: 80,
            }],
            manifests: vec![crate::stream::ExploreEntryView {
                path: "Cargo.toml".into(),
                lines: 0,
                refs: 0,
                summary: "pkg: demo".into(),
            }],
            hotspots: vec![crate::stream::ExploreEntryView {
                path: "src/lib.rs".into(),
                lines: 120,
                refs: 6,
                summary: "pub fn boot()".into(),
            }],
        },
        ToolArtifactView::External {
            server: "ext".into(),
            tool: "mcp_tool".into(),
            payload: ContentRef::Blob {
                hash: content_hash(),
                len: 128,
            },
            preview: "<blob 128 bytes>".into(),
        },
    ]
}

/// 脱敏错误卡样例（与 [`crate::stream::ToolFailureView`] 字段一一对应）。
fn sanitized_failure_view() -> ToolFailureView {
    ToolFailureView {
        stage: "policy".into(),
        code: "policy_denied".into(),
        retryable: false,
        summary: "tool call denied by permission policy".into(),
        recovery_hint: Some("request approval for the path".into()),
    }
}

/// 用给定 `view` / `failure` 构造一条 `SessionEvent::ToolCallUpdated`。
fn call_with(view: Option<ToolArtifactView>, failure: Option<ToolFailureView>) -> SessionEvent {
    SessionEvent::ToolCallUpdated {
        session_id: session_id(),
        call: Box::new(ToolCallView {
            tool_call_id: ToolCallId::new("C-P5-0").expect("valid"),
            turn_id: Some(TurnId::new("T-P5-0").expect("valid")),
            tool_name: "edit".into(),
            description: None,
            target_summary: None,
            status: ToolCallStatus::Succeeded,
            started_at_ms: 1,
            finished_at_ms: Some(2),
            args: Some(ContentRef::Inline {
                text: "{\"path\":\"/tmp/a.rs\"}".into(),
            }),
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: vec![],
            view,
            failure,
        }),
    }
}

/// `ToolCallView.{view, failure}` 冻结反证：17 个变体 + 脱敏失败卡逐字段
/// postcard 往返完全相等（新增变体必须同步进入本测试，防止漏覆盖）。
#[test]
fn tool_call_view_with_all_artifact_variants_and_failure_roundtrips_through_postcard() {
    let variants = all_artifact_view_variants();
    assert_eq!(variants.len(), 18, "ToolArtifactView 变体必须全覆盖");
    for view in variants {
        round_trip(call_with(Some(view), None));
    }
    round_trip(call_with(None, Some(sanitized_failure_view())));
    round_trip(call_with(None, None));
}
