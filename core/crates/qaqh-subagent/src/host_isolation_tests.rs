
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use qaqh_protocol::GoalStatus;
use qaqh_tool_core::tool_api::{SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource};
use qaqh_tools::workspace::tool_api::CancellationToken;
use qaqh_tools::workspace::PermissionLevel;

use crate::goal::{CreateGoalArgs, CreateGoalTool, GoalHost, GoalView};
use crate::host::{
    HostFuture, InterruptAgentRequest, InterruptedAgent, ListedAgent, SentAgentMessage,
    SpawnSubagentRequest, SpawnedSubagent, SubagentHost, TaskBoardHost, TaskBoardTask,
    TaskCreateRequest, TaskListPage,
};
use crate::task_tools::{TaskCreateArgs, TaskCreateTool};
use crate::SpawnSubagentArgs;

fn ctx(session: &str) -> ToolCallContext {
    ToolCallContext {
        call_id: "call-iso".to_string(),
        session_id: session.to_string(),
        workspace_root: PathBuf::from("/tmp/qaqh-host-isolation"),
        permission_level: PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(5),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

struct TaggedSubagentHost {
    tag: &'static str,
    calls: AtomicUsize,
}

impl TaggedSubagentHost {
    fn new(tag: &'static str) -> Arc<Self> {
        Arc::new(Self {
            tag,
            calls: AtomicUsize::new(0),
        })
    }
    fn take(&self) -> usize {
        self.calls.swap(0, Ordering::SeqCst)
    }
}

impl SubagentHost for TaggedSubagentHost {
    fn spawn_subagent<'a>(
        &'a self,
        _request: SpawnSubagentRequest<'a>,
    ) -> HostFuture<'a, Result<SpawnedSubagent, String>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(SpawnedSubagent {
                child_session_id: format!("child-{}", self.tag),
                team_id: "team-1".to_string(),
                member_id: format!("child-{}", self.tag),
                name: format!("worker-{}", self.tag),
            })
        })
    }
    fn list_agents<'a>(
        &'a self,
        _caller: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn send_agent_message<'a>(
        &'a self,
        request: crate::host::SendAgentMessageRequest<'a>,
    ) -> HostFuture<'a, Result<SentAgentMessage, String>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(SentAgentMessage {
                message_id: format!("msg-{}", self.tag),
                recipient: request.target.to_string(),
                delivery: request.delivery,
            })
        })
    }
    fn wait_agent<'a>(
        &'a self,
        _request: crate::host::WaitAgentRequest<'a>,
    ) -> HostFuture<'a, Result<crate::host::WaitAgentOutcome, String>> {
        Box::pin(async move { Ok(crate::host::WaitAgentOutcome::Settled) })
    }
    fn interrupt_agent<'a>(
        &'a self,
        _request: InterruptAgentRequest<'a>,
    ) -> HostFuture<'a, Result<InterruptedAgent, String>> {
        Box::pin(async move {
            Ok(InterruptedAgent {
                recipient: "n/a".to_string(),
                previous_status: "idle".to_string(),
            })
        })
    }
}

struct TaggedTaskHost {
    tag: &'static str,
    calls: AtomicUsize,
}

impl TaggedTaskHost {
    fn new(tag: &'static str) -> Arc<Self> {
        Arc::new(Self {
            tag,
            calls: AtomicUsize::new(0),
        })
    }
    fn take(&self) -> usize {
        self.calls.swap(0, Ordering::SeqCst)
    }
}

impl TaskBoardHost for TaggedTaskHost {
    fn task_create(&self, request: TaskCreateRequest<'_>) -> Result<TaskBoardTask, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(TaskBoardTask {
            task_id: format!("task-{}", self.tag),
            title: request.title.to_string(),
            state: "open".to_string(),
            owner: None,
            created_by: "m-lead".to_string(),
            claim_epoch: 0,
            depends_on: Vec::new(),
            artifacts: Vec::new(),
            acceptance: Vec::new(),
            write_scopes: Vec::new(),
            ready: true,
            write_scope_warnings: Vec::new(),
            result_ref: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        })
    }
    fn task_claim(
        &self,
        _r: crate::host::TaskClaimRequest<'_>,
    ) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_update(
        &self,
        _r: crate::host::TaskUpdateRequest<'_>,
    ) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_close(
        &self,
        _r: crate::host::TaskCloseRequest<'_>,
    ) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_list(&self, _r: crate::host::TaskListRequest<'_>) -> Result<TaskListPage, String> {
        Err("stub".to_string())
    }
}

struct TaggedGoalHost {
    tag: &'static str,
    calls: AtomicUsize,
}

impl TaggedGoalHost {
    fn new(tag: &'static str) -> Arc<Self> {
        Arc::new(Self {
            tag,
            calls: AtomicUsize::new(0),
        })
    }
    fn take(&self) -> usize {
        self.calls.swap(0, Ordering::SeqCst)
    }
}

impl GoalHost for TaggedGoalHost {
    fn create_goal(
        &self,
        session_id: &str,
        _objective: &str,
        _token_budget: Option<u64>,
    ) -> Result<GoalView, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(GoalView {
            goal_id: format!("goal-{}", self.tag),
            session_id: session_id.to_string(),
            objective: format!("objective-{}", self.tag),
            status: GoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_ms: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
        })
    }
    fn update_goal_status(
        &self,
        _s: &str,
        _status: GoalStatus,
    ) -> Result<GoalView, String> {
        Err("stub".to_string())
    }
    fn get_goal(&self, _s: &str) -> Result<Option<GoalView>, String> {
        Ok(None)
    }
}

fn task_create_args() -> TaskCreateArgs {

    serde_json::from_value(serde_json::json!({ "title": "slice" })).expect("args")
}

fn task_text(out: &crate::task_tools::TaskOutput) -> String {
    serde_json::to_string(out).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_host_sets_route_concurrently_without_cross_contamination() {
    let a = TaggedSubagentHost::new("A");
    let b = TaggedSubagentHost::new("B");

    let stub_task: Arc<dyn TaskBoardHost> = TaggedTaskHost::new("probe") as Arc<dyn TaskBoardHost>;
    let stub_goal: Arc<dyn GoalHost> = TaggedGoalHost::new("probe") as Arc<dyn GoalHost>;
    let tools_a = crate::v2::v2_tools(Arc::clone(&a) as Arc<dyn SubagentHost>, Arc::clone(&stub_task), Arc::clone(&stub_goal));
    let tools_b = crate::v2::v2_tools(Arc::clone(&b) as Arc<dyn SubagentHost>, Arc::clone(&stub_task), Arc::clone(&stub_goal));
    let names = |tools: &[qaqh_tool_core::v2::ErasedAsyncTool]| -> Vec<String> {
        let mut names: Vec<String> = tools
            .iter()
            .map(|tool| tool.spec().name.as_str().to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&tools_a), names(&tools_b), "两套宿主词表必须一致");
    for name in ["spawn_teammate", "list_teammates", "send_message", "wait_teammate", "interrupt_teammate"] {
        assert!(names(&tools_a).iter().any(|n| n == name), "v2 surface missing {name}");
    }

    let mut workers = Vec::new();
    for tag in ["A", "B"] {
        let host: Arc<dyn SubagentHost> = if tag == "A" {
            Arc::clone(&a) as Arc<dyn SubagentHost>
        } else {
            Arc::clone(&b) as Arc<dyn SubagentHost>
        };
        workers.push(tokio::spawn(async move {
            let tool = crate::SpawnSubagentTool { host };
            for i in 0..8 {
                let out = tool
                    .execute(
                        &ctx(&format!("ses-{tag}-{i}")),
                        SpawnSubagentArgs {
                            task_description: "focused task".to_string(),
                            agent_name: None,
                            context: None,
                            mode: None,
                            interaction_policy: None,
                        },
                    )
                    .await
                    .expect("tagged host spawn must succeed");
                assert_eq!(
                    out.session_id,
                    format!("child-{tag}"),
                    "工具实例必须只回自己宿主的数据"
                );
            }
        }));
    }
    for worker in workers {
        worker.await.expect("worker");
    }

    assert_eq!(a.take(), 16, "host A must serve only its own tool instances");
    assert_eq!(b.take(), 16, "host B must serve only its own tool instances");
}

#[test]
fn task_and_goal_tools_carry_their_own_hosts() {
    let task_a = TaggedTaskHost::new("A");
    let task_b = TaggedTaskHost::new("B");
    let goal_a = TaggedGoalHost::new("A");
    let goal_b = TaggedGoalHost::new("B");

    let out_a = TaskCreateTool {
        host: Arc::clone(&task_a) as Arc<dyn TaskBoardHost>,
    }
    .execute(&ctx("ses-a"), task_create_args())
    .expect("task host A");
    assert!(task_text(&out_a).contains("task-A"), "host A tag must ride its own output");
    let out_b = TaskCreateTool {
        host: Arc::clone(&task_b) as Arc<dyn TaskBoardHost>,
    }
    .execute(&ctx("ses-b"), task_create_args())
    .expect("task host B");
    assert!(task_text(&out_b).contains("task-B"), "host B tag must ride its own output");
    assert_eq!(task_a.take(), 1);
    assert_eq!(task_b.take(), 1);

    let goal_out_a = CreateGoalTool {
        host: Arc::clone(&goal_a) as Arc<dyn GoalHost>,
    }
    .execute(
        &ctx("ses-a"),
        CreateGoalArgs {
            objective: "ship p2-1b".to_string(),
            token_budget: None,
        },
    )
    .expect("goal host A");
    assert_eq!(
        goal_out_a.goal.as_ref().expect("goal").objective,
        "objective-A"
    );
    let goal_out_b = CreateGoalTool {
        host: Arc::clone(&goal_b) as Arc<dyn GoalHost>,
    }
    .execute(
        &ctx("ses-b"),
        CreateGoalArgs {
            objective: "ship p2-1b".to_string(),
            token_budget: None,
        },
    )
    .expect("goal host B");
    assert_eq!(
        goal_out_b.goal.as_ref().expect("goal").objective,
        "objective-B"
    );
    assert_eq!(goal_a.take(), 1);
    assert_eq!(goal_b.take(), 1);
}
