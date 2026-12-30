
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::actors::command::InternalSessionCommand;
use crate::actors::TreeRegistryLock;
use crate::error::{QaqhError, QaqhResult};
use crate::registry::{AgentRegistry, SpawnedSubagentInfo, SubagentSpawnOptions};

const ROOT_MSG_CAPACITY: usize = 256;

#[derive(Clone)]
pub struct RootHandle {
    pub(crate) root_id: qaqh_protocol::SessionId,
    pub(crate) tx: tokio::sync::mpsc::Sender<RootMsg>,

    pub(crate) activity: Arc<RwLock<RootActivitySnapshot>>,

    pub(crate) cells: ActivityCells,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionActivityCell {
    pub(crate) state: qaqh_protocol::ActivityState,
    pub(crate) turn_id: Option<String>,
    pub(crate) seq: u64,
    pub(crate) updated_at_ms: u64,
}

pub(crate) type ActivityCells = Arc<RwLock<HashMap<String, SessionActivityCell>>>;

fn map_activity_state(state: qaqh_protocol::ActivityState) -> qaqh_protocol::ActivityState {
    match state {
        qaqh_protocol::ActivityState::Idle => qaqh_protocol::ActivityState::Idle,
        qaqh_protocol::ActivityState::Running => qaqh_protocol::ActivityState::Running,
        qaqh_protocol::ActivityState::WaitingUser => {
            qaqh_protocol::ActivityState::WaitingUser
        }
        qaqh_protocol::ActivityState::Cancelling => {
            qaqh_protocol::ActivityState::Cancelling
        }
    }
}

pub enum RootMsg {
    EnsureLoaded {
        session_id: String,
        seed_approvals: Option<crate::tool_job::SessionApprovalStore>,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    SnapshotSessionApprovals {
        session_id: String,
        reply: tokio::sync::oneshot::Sender<Option<crate::tool_job::SessionApprovalStore>>,
    },
    Dispatch { session_id: String, command: InternalSessionCommand, reply: tokio::sync::oneshot::Sender<QaqhResult<()>> },
    SpawnSubagent { opts: SubagentSpawnRequest, reply: tokio::sync::oneshot::Sender<QaqhResult<SpawnedSubagentInfo>> },
    OnTurnTerminal(crate::session_loop::TurnTerminalNotice),
    UnloadSessionTree { reply: tokio::sync::oneshot::Sender<()> },
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct SubagentSpawnRequest {
    pub parent_session_id: String,
    pub requested_name: String,
    pub tools: Vec<String>,

    pub selection: Option<qaqh_config_schema::provider::ModelSelection>,

    pub workspace: Option<String>,
    pub ephemeral: bool,

    pub fork: bool,
}

#[derive(Clone)]
pub struct SessionActivityEntry {
    pub(crate) loop_: Arc<crate::session_loop::SessionLoop>,
}

#[derive(Clone)]
pub struct RootActivitySnapshot {
    pub(crate) sessions: HashMap<String, SessionActivityEntry>,
    pub(crate) tree: Arc<TreeRegistryLock>,
}

impl RootHandle {
    pub(crate) fn new(
        root_id: qaqh_protocol::SessionId,
        registry: Arc<TreeRegistryLock>,
    ) -> (Self, tokio::sync::mpsc::Receiver<RootMsg>) {
        let (tx, rx) = tokio::sync::mpsc::channel(ROOT_MSG_CAPACITY);
        let handle = Self {
            root_id,
            tx,
            activity: Arc::new(RwLock::new(RootActivitySnapshot {
                sessions: HashMap::new(),
                tree: registry,
            })),
            cells: Arc::new(RwLock::new(HashMap::new())),
        };
        (handle, rx)
    }

    pub fn root_id(&self) -> &str {
        self.root_id.as_str()
    }

    pub(crate) fn note_activity(
        &self,
        session_id: &str,
        state: qaqh_protocol::ActivityState,
        turn_id: Option<&qaqh_protocol::TurnId>,
    ) {
        let mut cells = self.cells.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        let cell = cells.entry(session_id.to_string()).or_insert(SessionActivityCell {
            state: qaqh_protocol::ActivityState::Idle,
            turn_id: None,
            seq: 0,
            updated_at_ms: 0,
        });
        cell.seq += 1;
        cell.state = map_activity_state(state);
        cell.turn_id = turn_id.map(|turn| turn.as_str().to_string());
        cell.updated_at_ms = crate::registry::unix_ms().max(0) as u64;
    }

    pub(crate) fn loaded_sessions(&self) -> Vec<String> {
        self.activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .keys()
            .cloned()
            .collect()
    }

    async fn request<T>(
        &self,
        build: impl FnOnce(tokio::sync::oneshot::Sender<T>) -> RootMsg,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| "root actor channel closed".to_string())?;
        reply_rx
            .await
            .map_err(|_| "root actor dropped the reply".to_string())
    }

    pub(crate) async fn ensure_loaded_with_approvals(
        &self,
        session_id: &str,
        seed_approvals: Option<crate::tool_job::SessionApprovalStore>,
    ) -> Result<(), String> {
        self.request(|reply| RootMsg::EnsureLoaded {
            session_id: session_id.to_string(),
            seed_approvals,
            reply,
        })
        .await
        .and_then(|outcome| outcome)
    }

    pub(crate) async fn snapshot_session_approvals(
        &self,
        session_id: &str,
    ) -> Option<crate::tool_job::SessionApprovalStore> {
        self.request(|reply| RootMsg::SnapshotSessionApprovals {
            session_id: session_id.to_string(),
            reply,
        })
        .await
        .ok()
        .flatten()
    }

    pub(crate) async fn dispatch(
        &self,
        session_id: &str,
        command: InternalSessionCommand,
    ) -> QaqhResult<()> {
        match self.request(|reply| RootMsg::Dispatch {
            session_id: session_id.to_string(),
            command,
            reply,
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    pub(crate) async fn spawn_subagent(
        &self,
        opts: SubagentSpawnRequest,
    ) -> QaqhResult<SpawnedSubagentInfo> {
        match self.request(|reply| RootMsg::SpawnSubagent { opts, reply }).await {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    pub(crate) async fn unload_tree(&self) {
        let _ = self.request(|reply| RootMsg::UnloadSessionTree { reply }).await;
    }

    pub(crate) fn notify_terminal(
        &self,
        notice: crate::session_loop::TurnTerminalNotice,
    ) {
        match self.tx.try_send(RootMsg::OnTurnTerminal(notice)) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(notice)) => {
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let _ = tx.try_send(notice);
                });
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                log::warn!(
                    "[root-actor] terminal notice dropped: tree {} actor channel closed",
                    self.root_id
                );
            }
        }
    }
}

pub(crate) async fn run(
    handle: RootHandle,
    registry: Arc<TreeRegistryLock>,
    mut rx: tokio::sync::mpsc::Receiver<RootMsg>,
) {
    while let Some(msg) = rx.recv().await {
        let shutdown = matches!(msg, RootMsg::Shutdown);
        match msg {

            RootMsg::Dispatch {
                session_id,
                command: InternalSessionCommand::Truncate { turn_id },
                reply,
            } => {
                let reg = Arc::clone(&registry);
                let prepared = tokio::task::spawn_blocking(move || {
                    let mut guard = reg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.dispatch(&session_id, &InternalSessionCommand::Truncate { turn_id })
                })
                .await;
                let outcome = match prepared {
                    Ok(Ok(Some(write))) => write
                        .loop_
                        .truncate_turn(&write.turn_id)
                        .await
                        .map_err(crate::registry::map_truncate_error),
                    Ok(Ok(None)) => Err(QaqhError::message(
                        "truncate completed inside the tree lock",
                    )),
                    Ok(Err(error)) => Err(error),
                    Err(error) => Err(QaqhError::context("conversation.truncate", error)),
                };
                let _ = reply.send(outcome);
            }
            other => {
                let reg = Arc::clone(&registry);
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut guard = reg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    process_root_msg(&mut guard, other);
                })
                .await;
                if let Err(error) = outcome {
                    log::warn!(
                        "[root-actor] tree {} message handler failed: {error}",
                        handle.root_id
                    );
                }
            }
        }
        refresh_activity(&handle, &registry);
        if shutdown {
            break;
        }
    }
}

fn process_root_msg(registry: &mut AgentRegistry, msg: RootMsg) {
    match msg {
        RootMsg::EnsureLoaded { session_id, seed_approvals, reply } => {
            let outcome = registry
                .get_or_spawn_with_approvals(&session_id, seed_approvals)
                .map_err(|error| error.to_string());
            let _ = reply.send(outcome);
        }
        RootMsg::SnapshotSessionApprovals { session_id, reply } => {
            let _ = reply.send(registry.snapshot_session_approvals(&session_id));
        }
        RootMsg::Dispatch { session_id, command, reply } => {
            let _ = reply.send(match registry.dispatch(&session_id, &command) {
                Ok(None) => Ok(()),

                Ok(Some(_)) => Err(QaqhError::message(
                    "truncate must be awaited outside the tree lock",
                )),
                Err(error) => Err(error),
            });
        }
        RootMsg::SpawnSubagent { opts, reply } => {
            let _ = reply.send(spawn_subagent_from_request(registry, &opts));
        }
        RootMsg::OnTurnTerminal(notice) => {
            registry.route_turn_terminal(notice);
        }
        RootMsg::UnloadSessionTree { reply } => {
            registry.unload_own_tree();
            let _ = reply.send(());
        }
        RootMsg::Shutdown => {
            registry.shutdown_tree();
        }
    }
}

fn spawn_subagent_from_request(
    registry: &mut AgentRegistry,
    opts: &SubagentSpawnRequest,
) -> QaqhResult<SpawnedSubagentInfo> {

    let session_id = registry.owners.allocate_session();
    if let Some(workspace) = opts.workspace.as_deref().filter(|w| !w.is_empty() && *w != ".") {
        log::info!("[root-actor] inherited workspace for seed={session_id}: {workspace}");
    }
    let spawned = registry.spawn_teammate(
        &session_id,
        &opts.parent_session_id,
        &opts.requested_name,
        SubagentSpawnOptions {
            tools: &opts.tools,
            selection: opts.selection.as_ref(),
            workspace: opts.workspace.as_deref(),
            ephemeral: opts.ephemeral,
            fork: opts.fork,
        },
    )?;
    log::info!(
        "[root-actor] spawned teammate seed={session_id} name={} tools={}",
        spawned.name,
        opts.tools.len()
    );
    Ok(spawned)
}

pub(crate) fn refresh_activity(handle: &RootHandle, registry: &Arc<TreeRegistryLock>) {
    let sessions = {
        let guard = registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut sessions = HashMap::with_capacity(guard.instances.len());
        for (session_id, instance) in &guard.instances {
            sessions.insert(
                session_id.clone(),
                SessionActivityEntry {
                    loop_: Arc::clone(&instance.loop_),
                },
            );
        }
        sessions
    };
    {

        let mut cells = handle.cells.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        cells.retain(|session_id, _| sessions.contains_key(session_id));
    }
    let snapshot = RootActivitySnapshot {
        sessions,
        tree: Arc::clone(registry),
    };
    *handle
        .activity
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
}
