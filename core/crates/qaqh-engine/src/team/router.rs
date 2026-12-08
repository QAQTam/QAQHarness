use std::collections::HashMap;

use qaqh_protocol::InteractionPolicy;
use qaqh_session::db::team::TeamMemberRow;

pub(crate) fn policy_to_str(policy: InteractionPolicy) -> &'static str {
    match policy {
        InteractionPolicy::Interactive => qaqh_session::db::team::INTERACTION_POLICY_INTERACTIVE,
        InteractionPolicy::AutonomousSandbox => {
            qaqh_session::db::team::INTERACTION_POLICY_AUTONOMOUS_SANDBOX
        }
    }
}

pub(crate) fn policy_from_str(raw: &str) -> Option<InteractionPolicy> {
    match raw {
        qaqh_session::db::team::INTERACTION_POLICY_INTERACTIVE => {
            Some(InteractionPolicy::Interactive)
        }
        qaqh_session::db::team::INTERACTION_POLICY_AUTONOMOUS_SANDBOX => {
            Some(InteractionPolicy::AutonomousSandbox)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberIdentity {
    pub team_id: String,
    pub member_id: String,
    pub name: String,
    pub role: String,
    pub interaction_policy: InteractionPolicy,
    pub head_session_id: String,
    pub reply_to_member_id: Option<String>,
    pub created_at_ms: i64,
}

impl MemberIdentity {
    pub(crate) fn is_lead(&self) -> bool {
        self.role == qaqh_session::db::team::MEMBER_ROLE_LEAD
    }
}

impl From<TeamMemberRow> for MemberIdentity {
    fn from(row: TeamMemberRow) -> Self {
        let interaction_policy = policy_from_str(&row.interaction_policy)
            .expect("team_members.interaction_policy is a closed vocabulary");
        Self {
            team_id: row.team_id,
            member_id: row.member_id,
            name: row.name,
            role: row.role,
            interaction_policy,
            head_session_id: row.head_session_id,
            reply_to_member_id: row.reply_to_member_id,
            created_at_ms: row.created_at_ms,
        }
    }
}

#[derive(Default)]
pub(crate) struct MemberRouter {
    members: HashMap<String, MemberIdentity>,
    head_of: HashMap<String, String>,
    lead_of: HashMap<String, String>,
}

impl MemberRouter {
    pub(crate) fn register(&mut self, identity: MemberIdentity) {
        if identity.is_lead() {
            self.lead_of
                .insert(identity.team_id.clone(), identity.member_id.clone());
        }
        self.head_of
            .insert(identity.head_session_id.clone(), identity.member_id.clone());
        self.members.insert(identity.member_id.clone(), identity);
    }

    pub(crate) fn advance_head(&mut self, member_id: &str, new_head: &str) -> bool {
        let Some(identity) = self.members.get_mut(member_id) else {
            return false;
        };
        self.head_of.remove(&identity.head_session_id);
        identity.head_session_id = new_head.to_string();
        self.head_of
            .insert(new_head.to_string(), member_id.to_string());
        true
    }

    pub(crate) fn remove_member(&mut self, member_id: &str) {
        if let Some(identity) = self.members.remove(member_id) {
            self.head_of.remove(&identity.head_session_id);
            if self
                .lead_of
                .get(&identity.team_id)
                .is_some_and(|id| id == &identity.member_id)
            {
                self.lead_of.remove(&identity.team_id);
            }
        }
    }

    pub(crate) fn member(&self, member_id: &str) -> Option<&MemberIdentity> {
        self.members.get(member_id)
    }

    pub(crate) fn by_head_session(&self, session_id: &str) -> Option<&MemberIdentity> {
        self.head_of
            .get(session_id)
            .and_then(|member_id| self.members.get(member_id))
    }

    pub(crate) fn by_name(&self, team_id: &str, name: &str) -> Option<&MemberIdentity> {
        self.members
            .values()
            .find(|member| member.team_id == team_id && member.name == name)
    }

    pub(crate) fn team_for_session(&self, session_id: &str) -> Option<&str> {
        self.by_head_session(session_id).map(|m| m.team_id.as_str())
    }

    pub(crate) fn members_of_team(&self, team_id: &str) -> Vec<&MemberIdentity> {
        let mut members: Vec<&MemberIdentity> = self
            .members
            .values()
            .filter(|member| member.team_id == team_id)
            .collect();
        members.sort_by_key(|member| (member.created_at_ms, member.member_id.as_str()));
        members
    }

    pub(crate) fn lead_of_team(&self, team_id: &str) -> Option<&MemberIdentity> {
        self.lead_of
            .get(team_id)
            .and_then(|member_id| self.members.get(member_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_member(member_id: &str, name: &str, role: &str, head: &str) -> MemberIdentity {
        MemberIdentity {
            team_id: "team-1".to_string(),
            member_id: member_id.to_string(),
            name: name.to_string(),
            role: role.to_string(),
            interaction_policy: InteractionPolicy::Interactive,
            head_session_id: head.to_string(),
            reply_to_member_id: None,
            created_at_ms: 1,
        }
    }

    #[test]
    fn removing_non_lead_teammate_preserves_team_lead_index() {
        let mut router = MemberRouter::default();
        router.register(sample_member(
            "m-lead",
            "lead",
            qaqh_session::db::team::MEMBER_ROLE_LEAD,
            "s-lead",
        ));
        router.register(sample_member(
            "m-worker",
            "worker",
            qaqh_session::db::team::MEMBER_ROLE_TEAMMATE,
            "s-worker",
        ));

        router.remove_member("m-worker");
        assert!(router.member("m-worker").is_none());
        assert_eq!(
            router.lead_of_team("team-1").map(|m| m.member_id.as_str()),
            Some("m-lead")
        );

        router.remove_member("m-lead");
        assert!(router.lead_of_team("team-1").is_none());
    }
}
