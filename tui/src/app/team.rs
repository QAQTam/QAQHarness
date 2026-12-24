//! Team projection state for the TUI roster and inbox.
//!
//! `TeamSnapshot`（`SessionRequest::GetTeam` → `TeamOverview.team`）是 roster/inbox
//! 的唯一权威来源（`ADR-0053` 平等队友模型：roster 以 `member_id` 为主键，
//! `head_session_id` 是可变链头指针）；RingingV3 的会话流上没有 Team 增量帧，队友
//! live 状态只由队友会话的 `ActivityChanged` 提示（`apply_child_activity_hint`）补齐，
//! 链头推进由 `MemberSessionAdvanced` 事件驱动重新拉取。
//! The TUI deliberately does not derive teammate identity from `spawn_teammate`
//! tool cards or transcript text.

use std::collections::BTreeMap;

use super::*;
use crate::protocol::{
    TeamAgentResidency as Residency, TeamAgentStatus as Status, TeamInboxSummary as InboxMessage,
    TeammateView as Agent,
};

/// Per-queried-session view of the backend Team projection.
///
/// `hydrated == false` means no snapshot has been accepted yet. Deltas received
/// in that window are intentionally ignored: they are ephemeral and not replayed,
/// so applying them to an empty map would create a permanently partial roster.
#[derive(Debug, Clone, Default)]
pub struct TeamState {
    hydrated: bool,
    revision: u64,
    last_fact_seq: u64,
    lead_head: Option<String>,
    /// Primary key is the stable `member_id` (survives handoff head advances).
    agents: BTreeMap<String, Agent>,
    /// Ephemeral deltas can arrive before the durable roster entry.
    /// Keep them keyed by head session id and fold them in when the roster
    /// materializes; dropping them would leave a live teammate stuck at unloaded.
    pending_status: BTreeMap<String, Status>,
    pending_residency: BTreeMap<String, Residency>,
    inbox: Vec<InboxMessage>,
}

impl TeamState {
    pub fn hydrated(&self) -> bool {
        self.hydrated
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn last_fact_seq(&self) -> u64 {
        self.last_fact_seq
    }

    pub fn lead_head_session_id(&self) -> Option<&str> {
        self.lead_head.as_deref()
    }

    /// Atomically replace the local projection with an authoritative snapshot.
    pub fn replace_from_snapshot(&mut self, snapshot: crate::protocol::TeamSnapshot) {
        self.revision = snapshot.revision;
        self.last_fact_seq = snapshot.last_fact_seq;
        self.lead_head = snapshot
            .members
            .iter()
            .find(|member| member.role == "lead")
            .map(|member| member.head_session_id.as_str().to_owned());
        self.agents = snapshot
            .members
            .into_iter()
            .map(|member| (member.member_id.clone(), member))
            .collect();
        // 折叠行物化前缓冲的 live 提示（成员这次物化了才折；仍缺席的条目随
        // 权威快照丢弃——快照没它就是不存在，不得让幽灵提示跨代存活）。
        for (head, status) in std::mem::take(&mut self.pending_status) {
            if let Some(agent) = self.agent_mut_by_head(&head)
                && !status_is_terminal(agent.status)
                && agent.status != status
            {
                agent.status = status;
            }
        }
        for (head, residency) in std::mem::take(&mut self.pending_residency) {
            if let Some(agent) = self.agent_mut_by_head(&head)
                && agent.residency != residency
            {
                agent.residency = residency;
            }
        }
        self.inbox = snapshot.unread_messages;
        self.hydrated = true;
    }

    fn agent_mut_by_head(&mut self, head_session_id: &str) -> Option<&mut Agent> {
        self.agents
            .values_mut()
            .find(|agent| agent.head_session_id.as_str() == head_session_id)
    }

    pub fn agent_by_head(&self, head_session_id: &str) -> Option<&Agent> {
        self.agents
            .values()
            .find(|agent| agent.head_session_id.as_str() == head_session_id)
    }

    /// Backfill a live status missed before the teammate timeline attach.
    ///
    /// Team projection remains the roster identity source. This only consumes
    /// the child bootstrap's canonical control activity so a `running` delta
    /// published before attach is not permanently lost. Terminal Team states
    /// are never overwritten by a late/stale control hint.
    pub fn apply_status_hint(&mut self, head_session_id: &str, status: Status) -> bool {
        if status_is_terminal(status) {
            return false;
        }
        let Some(agent) = self.agent_mut_by_head(head_session_id) else {
            self.pending_status
                .insert(head_session_id.to_owned(), status);
            return true;
        };
        if status_is_terminal(agent.status) || agent.status == status {
            return false;
        }
        agent.status = status;
        true
    }

    /// Apply a live residency hint from the teammate's `SubagentUpdated` frame.
    ///
    /// 与 [`Self::apply_status_hint`] 同律：Identity 仍以 GetTeam 快照为唯一
    /// 权威，这里只修 live 显示；成员行缺席时缓冲，随下一张快照物化时折叠。
    pub fn apply_residency_hint(&mut self, head_session_id: &str, residency: Residency) -> bool {
        let Some(agent) = self.agent_mut_by_head(head_session_id) else {
            self.pending_residency
                .insert(head_session_id.to_owned(), residency);
            return true;
        };
        if agent.residency == residency {
            return false;
        }
        agent.residency = residency;
        true
    }

    /// Roster in stable `member_id` order, optionally narrowed by a display query
    /// (case-insensitive substring over name / member id / head session id).
    pub fn roster(&self, query: Option<&str>) -> Vec<&Agent> {
        let mut roster: Vec<&Agent> = self.agents.values().collect();
        roster.sort_by_key(|agent| agent.member_id.as_str());
        match query {
            None | Some("") => roster,
            Some(query) => {
                let needle = query.to_ascii_lowercase();
                roster
                    .into_iter()
                    .filter(|agent| {
                        agent.name.to_ascii_lowercase().contains(&needle)
                            || agent.member_id.to_ascii_lowercase().contains(&needle)
                            || agent
                                .head_session_id
                                .as_str()
                                .to_ascii_lowercase()
                                .contains(&needle)
                    })
                    .collect()
            }
        }
    }

    pub fn inbox(&self) -> &[InboxMessage] {
        &self.inbox
    }

    /// The head session id of the teammate this member reports back to
    /// (`reply_to_member_id`); `None` for the lead.
    pub fn parent_head_of(&self, head_session_id: &str) -> Option<String> {
        let reply_to = self.agent_by_head(head_session_id)?.reply_to_member_id.as_deref()?;
        self.agents
            .get(reply_to)
            .map(|parent| parent.head_session_id.as_str().to_owned())
    }

    /// Heads of teammates that report back to the member owning `head_session_id`.
    pub fn child_heads_of(&self, head_session_id: &str) -> Vec<String> {
        let Some(member_id) = self
            .agent_by_head(head_session_id)
            .map(|agent| agent.member_id.clone())
        else {
            return Vec::new();
        };
        self.agents
            .values()
            .filter(|agent| agent.reply_to_member_id.as_deref() == Some(member_id.as_str()))
            .map(|agent| agent.head_session_id.as_str().to_owned())
            .collect()
    }

    /// Non-lead teammates that should have a live timeline subscription.
    pub fn trackable_agent_ids(&self) -> Vec<String> {
        self.agents
            .values()
            .filter(|agent| {
                Some(agent.head_session_id.as_str()) != self.lead_head.as_deref()
                    && agent.residency == Residency::Loaded
                    && !status_is_terminal(agent.status)
            })
            .map(|agent| agent.head_session_id.as_str().to_owned())
            .collect()
    }

    /// Candidates for `@` completion. The lead is omitted because mentions
    /// address collaborators, not the session itself.
    pub fn mention_candidates(&self) -> Vec<&Agent> {
        self.agents
            .values()
            .filter(|agent| Some(agent.head_session_id.as_str()) != self.lead_head.as_deref())
            .collect()
    }
}

pub fn status_is_terminal(status: Status) -> bool {
    matches!(
        status,
        Status::Completed | Status::Errored | Status::Shutdown | Status::NotFound
    )
}

pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::PendingInit => "pending",
        Status::Running => "running",
        // ADR-0033：投影说真话，无活动回合不再被洗成 running，Idle 是独立终态外的真状态。
        Status::Idle => "idle",
        Status::WaitingUser => "waiting_user",
        Status::Interrupted => "interrupted",
        Status::Completed => "completed",
        Status::Errored => "errored",
        Status::Shutdown => "shutdown",
        Status::NotFound => "not_found",
    }
}

pub fn residency_label(residency: Residency) -> &'static str {
    match residency {
        Residency::Loaded => "loaded",
        Residency::Unloaded => "unloaded",
    }
}

/// 投递方式的展示标签。
///
/// RingingV3 的 `TeamInboxSummary.delivery` 已经是**线缆标签字符串**
/// （`queue`/`trigger`/`interrupt`/`steer`/`interject`），本仓不再为它维护第二套
/// 枚举：未知标签原样显示——改写或兜成默认值等于对着屏幕撒谎。
pub fn delivery_label(delivery: &str) -> &str {
    delivery
}

/// 跨代理署名（`TeamInboxSummary.author` / `recipient`）的展示标签。
///
/// RingingV3 直接把署名做成字符串（成员 id / 会话 id 都由后端渲染好），
/// 前端只做薄投影，不做 union 分派。
pub fn actor_label(actor: &str) -> &str {
    actor
}

impl App {
    /// Fetch the authoritative roster/inbox snapshot for a queried session.
    pub fn fetch_team(&mut self, session_id: String) {
        if self.runtime.client_opt().is_none() {
            return;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api.team(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Team { session_id, result }));
        });
    }

    /// Apply live teammate status from a per-session activity hint.
    ///
    /// backend-v3 的会话流上没有 TeamDelta；队友 live 状态只能靠它的
    /// `ActivityChanged` 事件推断（Identity 仍以 GetTeam 快照为唯一权威，
    /// 这里只修复 live 状态显示）。
    pub(super) fn apply_child_activity_hint(
        &mut self,
        child: &str,
        activity: ActivityState,
    ) {
        let status = match activity {
            ActivityState::Running => Status::Running,
            ActivityState::Cancelling => Status::Interrupted,
            ActivityState::WaitingUser => Status::WaitingUser,
            ActivityState::Idle => return,
        };
        let Some(root) = self
            .teams
            .iter()
            .find(|(_, state)| state.agent_by_head(child).is_some())
            .map(|(root, _)| root.clone())
        else {
            self.pending_team_status.insert(child.to_owned(), status);
            return;
        };
        let applied = self
            .teams
            .get_mut(&root)
            .is_some_and(|state| state.apply_status_hint(child, status));
        if applied {
            self.reconcile_team_tracking(&root);
            self.redraw_requested = true;
            self.flush_pending_team_status();
        }
    }

    /// Apply the live residency carried by every `SubagentUpdated` frame.
    ///
    /// V3 每帧都带权威 residency；不吃它的话面板上的 Loaded/Unloaded 只能等
    /// 手动重取快照才翻新。行缺席时进 `TeamState.pending_residency`，随下一张
    /// 快照物化折叠（同 status 提示）。
    pub(super) fn apply_child_residency_hint(&mut self, child: &str, residency: Residency) {
        let Some(root) = self
            .teams
            .iter()
            .find(|(_, state)| state.agent_by_head(child).is_some())
            .map(|(root, _)| root.clone())
        else {
            return;
        };
        let applied = self
            .teams
            .get_mut(&root)
            .is_some_and(|state| state.apply_residency_hint(child, residency));
        if applied {
            self.redraw_requested = true;
        }
    }

    /// Apply live status hints buffered before the owning Team snapshot arrived.
    pub(super) fn flush_pending_team_status(&mut self) {
        let pending: Vec<(String, Status)> = self
            .pending_team_status
            .iter()
            .map(|(agent_id, status)| (agent_id.clone(), *status))
            .collect();
        for (agent_id, status) in pending {
            let Some(root) = self
                .teams
                .iter()
                .find(|(_, state)| state.agent_by_head(&agent_id).is_some())
                .map(|(root, _)| root.clone())
            else {
                continue;
            };
            self.pending_team_status.remove(&agent_id);
            let applied = self
                .teams
                .get_mut(&root)
                .is_some_and(|state| state.apply_status_hint(&agent_id, status));
            if applied {
                self.reconcile_team_tracking(&root);
                self.redraw_requested = true;
            }
        }
    }

    /// Keep teammate timeline subscriptions aligned with the Team projection.
    ///
    /// The roster itself is never pruned here: unloaded and terminal members stay
    /// visible. Only the live timeline attachment is reconciled.
    pub(super) fn reconcile_team_tracking(&mut self, root: &str) {
        let trackable: Vec<String> = self
            .teams
            .get(root)
            .filter(|state| state.hydrated())
            .map(TeamState::trackable_agent_ids)
            .unwrap_or_default();
        for agent_id in &trackable {
            self.ensure_subagent_tracked(root, agent_id);
        }

        let stale: Vec<String> = self
            .subagent_session_ids
            .iter()
            .filter(|agent_id| !trackable.iter().any(|candidate| candidate == *agent_id))
            .cloned()
            .collect();
        for agent_id in stale {
            self.untrack_subagent(&agent_id);
        }
    }

    pub fn team_state(&self, session_id: &str) -> Option<&TeamState> {
        self.teams.get(session_id)
    }

    pub fn active_team_state(&self) -> Option<&TeamState> {
        self.active_session_id()
            .and_then(|session_id| self.team_state(&session_id))
    }

    /// Find the team projection that owns a head session id.
    pub fn team_for_agent(&self, agent_id: &str) -> Option<(&str, &TeamState)> {
        self.teams.iter().find_map(|(session_id, state)| {
            state
                .agent_by_head(agent_id)
                .map(|_| (session_id.as_str(), state))
        })
    }

    pub fn child_agent_ids(&self, parent_id: &str) -> Vec<String> {
        let Some((_root, state)) = self.team_for_agent(parent_id) else {
            return Vec::new();
        };
        state.child_heads_of(parent_id)
    }

    /// Follow a member whose chain head advanced (`MemberSessionAdvanced`).
    ///
    /// Stops observing the sealed head, retargets any open observation, and
    /// re-hydrates the roster so the new head becomes the subscription target.
    pub(super) fn apply_member_head_advanced(&mut self, previous: &str, next: &str) {
        self.untrack_subagent(previous);
        if self.inspect.as_deref() == Some(previous) {
            self.inspect = Some(next.to_owned());
        }
        let mut roots: Vec<String> = self
            .teams
            .iter()
            .filter(|(_, state)| state.agent_by_head(previous).is_some())
            .map(|(root, _)| root.clone())
            .collect();
        if roots.is_empty() {
            if let Some(root) = self.active_session_id() {
                roots.push(root);
            }
        }
        for root in roots {
            self.fetch_team(root);
        }
        self.redraw_requested = true;
    }

    /// Open a teammate transcript from the `/subagents` roster.
    pub fn workspace_open_subagent(&mut self, filtered_index: usize) {
        let Some(root) = self.active_session_id() else {
            return;
        };
        let filter = match self.overlays.last() {
            Some(Overlay::Subagents { filter, .. }) => filter.clone(),
            _ => String::new(),
        };
        let Some(agent_id) = self
            .teams
            .get(&root)
            .and_then(|state| state.roster(Some(&filter)).into_iter().nth(filtered_index))
            .map(|agent| agent.head_session_id.as_str().to_owned())
        else {
            return;
        };
        if self
            .teams
            .get(&root)
            .and_then(|state| state.lead_head_session_id())
            == Some(agent_id.as_str())
        {
            return;
        }
        let trackable = self
            .teams
            .get(&root)
            .is_some_and(|state| state.trackable_agent_ids().contains(&agent_id));
        if trackable && !self.sessions.contains_key(&agent_id) {
            self.ensure_subagent_tracked(&root, &agent_id);
        }
        if let Some(Overlay::Subagents { .. }) = self.overlays.last() {
            self.overlays.pop();
        }
        self.inspect = Some(agent_id);
        self.redraw_requested = true;
    }

    /// Open a direct-chat tab on the teammate's current head session.
    pub fn open_teammate_tab(&mut self, filtered_index: usize) {
        let Some(root) = self.active_session_id() else {
            return;
        };
        let filter = match self.overlays.last() {
            Some(Overlay::Subagents { filter, .. }) => filter.clone(),
            _ => String::new(),
        };
        let Some(head) = self
            .teams
            .get(&root)
            .and_then(|state| state.roster(Some(&filter)).into_iter().nth(filtered_index))
            .map(|agent| agent.head_session_id.as_str().to_owned())
        else {
            return;
        };
        if let Some(Overlay::Subagents { .. }) = self.overlays.last() {
            self.overlays.pop();
        }
        self.open_session_tab(&head);
    }

    /// Complete the `@` token immediately before the composer cursor.
    ///
    /// Mentions address teammates by their in-team name (`ADR-0053` flat roster);
    /// the backend resolves name / member id / head session id alike.
    pub(super) fn autocomplete_mention(&mut self) -> bool {
        let Some(session_id) = self.active_session_id() else {
            return false;
        };
        let Some(team) = self.teams.get(&session_id) else {
            return false;
        };
        let Some(session) = self.sessions.get(&session_id) else {
            return false;
        };
        let cursor = session.composer.cursor.min(session.composer.input.len());
        let before: String = session.composer.input.iter().take(cursor).collect();
        let Some(at) = before.rfind('@') else {
            return false;
        };
        let query = &before[at + 1..];
        if query.contains(char::is_whitespace) {
            return false;
        }
        let query_lower = query.to_ascii_lowercase();
        let Some(agent) = team.mention_candidates().into_iter().find(|agent| {
            agent.name.to_ascii_lowercase().contains(&query_lower)
                || agent
                    .member_id
                    .to_ascii_lowercase()
                    .contains(&query_lower)
        }) else {
            return false;
        };
        let replacement: Vec<char> = format!("@{} ", agent.name).chars().collect();
        let Some(session) = self.active_session_mut() else {
            return false;
        };
        session
            .composer
            .input
            .splice(at..cursor, replacement.iter().copied());
        session.composer.cursor = at + replacement.len();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TeamSnapshot as Snapshot;
    use serde_json::json;

    fn snapshot() -> Snapshot {
        serde_json::from_value(json!({
            "team_id": "team-root",
            "members": [
                {
                    "team_id": "team-root",
                    "member_id": "m-lead",
                    "name": "lead",
                    "role": "lead",
                    "interaction_policy": "interactive",
                    "backend": "native_session",
                    "head_session_id": "root-session_id",
                    "reply_to_member_id": null,
                    "status": "Running",
                    "residency": "Loaded"
                },
                {
                    "team_id": "team-root",
                    "member_id": "child-session_id",
                    "name": "reviewer",
                    "role": "teammate",
                    "interaction_policy": "interactive",
                    "backend": "native_session",
                    "head_session_id": "child-session_id",
                    "reply_to_member_id": "m-lead",
                    "status": "Running",
                    "residency": "Loaded"
                }
            ],
            "unread_messages": [
                {
                    "message_id": "msg-1",
                    // RingingV3：署名与投递方式都是后端渲染好的线缆字符串，
                    // 前端不做 union 分派、不再有 adjacently-tagged 结构。
                    "author": "m-lead",
                    "recipient": "child-session_id",
                    "task_id": "task-1",
                    "delivery": "steer",
                    "created_at_ms": 1
                }
            ],
            "revision": 7,
            "last_fact_seq": 42
        }))
        .expect("team snapshot")
    }

    #[test]
    fn roster_query_and_mentions_exclude_lead() {
        let mut state = TeamState::default();
        state.replace_from_snapshot(snapshot());

        let filtered = state.roster(Some("rev"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "reviewer");
        assert_eq!(state.mention_candidates().len(), 1);
        assert_eq!(
            state.mention_candidates()[0].head_session_id.as_str(),
            "child-session_id"
        );
        assert_eq!(state.lead_head_session_id(), Some("root-session_id"));
        assert_eq!(
            state.parent_head_of("child-session_id"),
            Some("root-session_id".to_string())
        );
        assert_eq!(
            state.child_heads_of("root-session_id"),
            vec!["child-session_id".to_string()]
        );
    }

    #[test]
    fn mention_completion_uses_teammate_name() {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("root-session_id".into());
        app.sessions.insert(
            "root-session_id".into(),
            SessionState::new("root-session_id".into()),
        );
        app.teams
            .entry("root-session_id".into())
            .or_default()
            .replace_from_snapshot(snapshot());
        let session = app.sessions.get_mut("root-session_id").expect("session");
        session.composer.input = "@rev".chars().collect();
        session.composer.cursor = session.composer.input.len();

        assert!(app.autocomplete_mention());
        assert_eq!(app.sessions["root-session_id"].composer.value(), "@reviewer ");
    }

    #[test]
    fn head_advance_retargets_observation_and_refetches() {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("root-session_id".into());
        app.teams
            .entry("root-session_id".into())
            .or_default()
            .replace_from_snapshot(snapshot());
        app.inspect = Some("child-session_id".into());

        app.apply_member_head_advanced("child-session_id", "child-successor");

        assert_eq!(app.inspect.as_deref(), Some("child-successor"));
    }

    /// **迟到提示折叠**：成员行物化前缓冲的 live status 提示，必须在该成员随
    /// 下一张快照物化时折回（`pending_status` 的文档意图），而不是攥到下次
    /// 快照被清掉。反证：去掉 `replace_from_snapshot` 里的折叠，本测试变红。
    #[test]
    fn buffered_status_folds_when_roster_materializes() {
        let mut state = TeamState::default();
        // 成员行还没物化：提示进缓冲。
        assert!(state.apply_status_hint("late-member", Status::Running));
        // 快照物化该行（权威基线 Idle），缓冲提示折回 live Running。
        let mut snap = snapshot();
        snap.members.push(serde_json::from_value(json!({
            "team_id": "team-root",
            "member_id": "m-late",
            "name": "late",
            "role": "teammate",
            "interaction_policy": "interactive",
            "backend": "native_session",
            "head_session_id": "late-member",
            "reply_to_member_id": "m-lead",
            "status": "Idle",
            "residency": "Loaded"
        })).expect("late member"));
        state.replace_from_snapshot(snap);

        let agent = state.agent_by_head("late-member").expect("materialized");
        assert_eq!(agent.status, Status::Running, "缓冲提示必须折回物化行");
        assert!(
            !state.pending_status.contains_key("late-member"),
            "折叠后缓冲必须清空"
        );
    }

    /// **residency 提示接线**：V3 `SubagentUpdated` 每帧都带权威 residency，
    /// 投影层必须消费（成员在场即更新，缺行先缓冲、物化时折回），否则团队
    /// 面板的 Loaded/Unloaded 只能等手动重取快照才翻新。反证：去掉
    /// `apply_residency_hint` 与折叠，本测试变红。
    #[test]
    fn residency_hint_updates_and_folds_like_status() {
        let mut state = TeamState::default();
        // 在场成员：直接更新。
        state.replace_from_snapshot(snapshot());
        assert!(state.apply_residency_hint("child-session_id", Residency::Unloaded));
        assert_eq!(
            state.agent_by_head("child-session_id").expect("agent").residency,
            Residency::Unloaded
        );
        // 缺行成员：缓冲，物化时折回。
        assert!(state.apply_residency_hint("late-member", Residency::Unloaded));
        let mut snap = snapshot();
        snap.members.push(serde_json::from_value(json!({
            "team_id": "team-root",
            "member_id": "m-late",
            "name": "late",
            "role": "teammate",
            "interaction_policy": "interactive",
            "backend": "native_session",
            "head_session_id": "late-member",
            "reply_to_member_id": "m-lead",
            "status": "Idle",
            "residency": "Loaded"
        })).expect("late member"));
        state.replace_from_snapshot(snap);
        assert_eq!(
            state.agent_by_head("late-member").expect("materialized").residency,
            Residency::Unloaded,
            "缓冲的 residency 提示必须折回物化行"
        );
    }
}
