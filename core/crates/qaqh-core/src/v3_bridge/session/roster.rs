use std::collections::{HashMap, HashSet};

use qaqh_protocol::{SessionId, SessionRoster, SessionRosterRole};
use qaqh_session::db::team::{MEMBER_ROLE_LEAD, TeamMemberRow};

pub(super) struct HandoffSeed {
    pub session_id: String,
    pub handoff_from: Option<String>,
}

pub(super) fn index(
    sessions: &[HandoffSeed],
    members: &[TeamMemberRow],
) -> HashMap<String, SessionRoster> {
    let handoff_from: HashMap<&str, &str> = sessions
        .iter()
        .filter_map(|session| {
            session
                .handoff_from
                .as_deref()
                .map(|from| (session.session_id.as_str(), from))
        })
        .collect();
    let lead_head: HashMap<&str, &str> = members
        .iter()
        .filter(|member| member.role == MEMBER_ROLE_LEAD)
        .map(|member| (member.team_id.as_str(), member.head_session_id.as_str()))
        .collect();
    let mut out = HashMap::new();
    for member in members {
        let Some(head) = SessionId::new(member.head_session_id.clone()).ok() else {
            continue;
        };
        let lead_raw = lead_head
            .get(member.team_id.as_str())
            .copied()
            .unwrap_or(member.head_session_id.as_str());
        let Some(lead) = SessionId::new(lead_raw.to_string()).ok() else {
            continue;
        };
        let roster = SessionRoster {
            role: if member.role == MEMBER_ROLE_LEAD {
                SessionRosterRole::Lead
            } else {
                SessionRosterRole::Teammate
            },
            name: member.name.clone(),
            head_session_id: head,
            lead_head_session_id: lead,
        };
        let mut cursor = Some(member.head_session_id.as_str());
        let mut seen = HashSet::new();
        while let Some(session_id) = cursor {
            if !seen.insert(session_id) {
                break;
            }
            out.entry(session_id.to_string())
                .or_insert_with(|| roster.clone());
            cursor = handoff_from.get(session_id).copied();
        }
        out.entry(member.member_id.clone())
            .or_insert_with(|| roster.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, team: &str, name: &str, role: &str, head: &str) -> TeamMemberRow {
        TeamMemberRow {
            member_id: id.to_string(),
            team_id: team.to_string(),
            name: name.to_string(),
            role: role.to_string(),
            interaction_policy: "interactive".to_string(),
            head_session_id: head.to_string(),
            reply_to_member_id: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn teammate_handoff_chain_shares_the_current_head() {
        let sessions = vec![
            HandoffSeed {
                session_id: "lead".into(),
                handoff_from: None,
            },
            HandoffSeed {
                session_id: "old".into(),
                handoff_from: None,
            },
            HandoffSeed {
                session_id: "new".into(),
                handoff_from: Some("old".into()),
            },
        ];
        let members = vec![
            member("lead", "t", "lead", MEMBER_ROLE_LEAD, "lead"),
            member("old", "t", "read_a", "teammate", "new"),
        ];
        let index = index(&sessions, &members);
        let old = index.get("old").expect("sealed teammate");
        let new = index.get("new").expect("successor");
        assert_eq!(old.role, SessionRosterRole::Teammate);
        assert_eq!(old.name, "read_a");
        assert_eq!(old.head_session_id.as_str(), "new");
        assert_eq!(old.lead_head_session_id.as_str(), "lead");
        assert_eq!(new.head_session_id, old.head_session_id);
        assert_eq!(
            index.get("lead").expect("lead").role,
            SessionRosterRole::Lead
        );
    }
}
