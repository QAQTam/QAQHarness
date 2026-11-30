#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::sync::Mutex;

use qaqh_core_vocab::InteractionId;
use tokio::sync::oneshot;

use crate::ports::{AskReply, PermissionAnswer};

type PermissionKey = (String, String);
type AskKey = (String, String);

#[derive(Default)]
pub(crate) struct InteractionBroker {
    permissions: Mutex<HashMap<PermissionKey, oneshot::Sender<PermissionAnswer>>>,
    asks: Mutex<HashMap<AskKey, oneshot::Sender<AskReply>>>,
    pending: Mutex<HashMap<String, Vec<InteractionId>>>,
}

impl InteractionBroker {
    pub(crate) fn register_permission(
        &self,
        session_id: &str,
        interaction_id: &InteractionId,
        call_id: &str,
        sender: oneshot::Sender<PermissionAnswer>,
    ) {
        self.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((session_id.to_string(), call_id.to_string()), sender);
        self.push_pending(session_id, interaction_id.clone());
    }

    pub(crate) fn take_permission(
        &self,
        session_id: &str,
        call_id: &str,
    ) -> Option<oneshot::Sender<PermissionAnswer>> {
        self.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(session_id.to_string(), call_id.to_string()))
    }

    pub(crate) fn register_ask(
        &self,
        session_id: &str,
        interaction_id: &InteractionId,
        sender: oneshot::Sender<AskReply>,
    ) {
        self.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((session_id.to_string(), interaction_id.as_str().to_string()), sender);
        self.push_pending(session_id, interaction_id.clone());
    }

    pub(crate) fn take_ask(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Option<oneshot::Sender<AskReply>> {
        self.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(session_id.to_string(), interaction_id.to_string()))
    }

    pub(crate) fn drop_interaction(&self, session_id: &str, interaction_id: &InteractionId) {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(session_id.to_string())
            .or_default()
            .retain(|pending| pending != interaction_id);
    }

    pub(crate) fn drain_pending(&self, session_id: &str) -> Vec<InteractionId> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id)
            .unwrap_or_default()
    }

    pub(crate) fn waiting_user(&self, session_id: &str) -> bool {
        self.waiting_permissions(session_id) || self.waiting_asks(session_id)
    }

    pub(crate) fn waiting_permissions(&self, session_id: &str) -> bool {
        self.permission_count(session_id) > 0
    }

    pub(crate) fn waiting_asks(&self, session_id: &str) -> bool {
        self.ask_count(session_id) > 0
    }

    pub(crate) fn permission_count(&self, session_id: &str) -> usize {
        self.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .filter(|(owner, _)| owner == session_id)
            .count()
    }

    pub(crate) fn ask_count(&self, session_id: &str) -> usize {
        self.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .filter(|(owner, _)| owner == session_id)
            .count()
    }

    pub(crate) fn clear_session(&self, session_id: &str) {
        self.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|(owner, _), _| owner != session_id);
        self.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|(owner, _), _| owner != session_id);
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
    }

    #[cfg(test)]
    pub(crate) fn slot_counts(&self, session_id: &str) -> (usize, usize, usize) {
        (
            self.permission_count(session_id),
            self.ask_count(session_id),
            self.pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(session_id)
                .map_or(0, Vec::len),
        )
    }

    fn push_pending(&self, session_id: &str, interaction_id: InteractionId) {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(session_id.to_string())
            .or_default()
            .push(interaction_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(approved: bool) -> PermissionAnswer {
        PermissionAnswer {
            approved,
            trust_folder: false,
            scope: qaqh_core_vocab::PermissionGrantScope::Once,
        }
    }

    #[tokio::test]
    async fn two_sessions_hold_and_answer_permissions_without_cross_talk() {
        let broker = InteractionBroker::default();
        let (root_tx, root_rx) = oneshot::channel();
        let (peer_tx, peer_rx) = oneshot::channel();
        let root_id = InteractionId::new("int-root".to_string()).expect("interaction id");
        let peer_id = InteractionId::new("int-peer".to_string()).expect("interaction id");
        broker.register_permission("SES-ROOT", &root_id, "call-root", root_tx);
        broker.register_permission("SES-PEER", &peer_id, "call-peer", peer_tx);

        assert_eq!(broker.slot_counts("SES-ROOT"), (1, 0, 1));
        assert_eq!(broker.slot_counts("SES-PEER"), (1, 0, 1));

        let peer = broker.take_permission("SES-PEER", "call-peer").expect("peer slot");
        peer.send(answer(true)).expect("peer answer delivered");
        assert!(peer_rx.await.is_ok());
        assert!(broker.waiting_permissions("SES-ROOT"));
        assert!(!broker.waiting_permissions("SES-PEER"));

        let root = broker.take_permission("SES-ROOT", "call-root").expect("root slot");
        root.send(answer(false)).expect("root answer delivered");
        assert!(root_rx.await.is_ok());
        assert!(!broker.waiting_user("SES-ROOT"));
    }

    #[tokio::test]
    async fn asks_of_different_sessions_resolve_independently() {
        let broker = InteractionBroker::default();
        let (root_tx, root_rx) = oneshot::channel();
        let (peer_tx, peer_rx) = oneshot::channel();
        let root_id = InteractionId::new("int-root".to_string()).expect("interaction id");
        let peer_id = InteractionId::new("int-peer".to_string()).expect("interaction id");
        broker.register_ask("SES-ROOT", &root_id, root_tx);
        broker.register_ask("SES-PEER", &peer_id, peer_tx);

        broker
            .take_ask("SES-PEER", peer_id.as_str())
            .expect("peer ask")
            .send(AskReply::Dismissed)
            .expect("peer dismissal delivered");
        assert!(matches!(peer_rx.await, Ok(AskReply::Dismissed)));
        assert!(broker.waiting_asks("SES-ROOT"));

        broker
            .take_ask("SES-ROOT", root_id.as_str())
            .expect("root ask")
            .send(AskReply::Answers(vec![("q".to_string(), vec!["a".to_string()])]))
            .expect("root answer delivered");
        assert!(matches!(root_rx.await, Ok(AskReply::Answers(_))));
        assert!(!broker.waiting_user("SES-ROOT"));
    }

    #[test]
    fn clearing_one_session_leaves_the_other_pending() {
        let broker = InteractionBroker::default();
        let (root_tx, _root_rx) = oneshot::channel();
        let (peer_tx, _peer_rx) = oneshot::channel();
        let root_id = InteractionId::new("int-root".to_string()).expect("interaction id");
        let peer_id = InteractionId::new("int-peer".to_string()).expect("interaction id");
        broker.register_permission("SES-ROOT", &root_id, "call-root", root_tx);
        broker.register_permission("SES-PEER", &peer_id, "call-peer", peer_tx);

        broker.clear_session("SES-ROOT");
        assert!(!broker.waiting_user("SES-ROOT"));
        assert!(broker.waiting_user("SES-PEER"));
        assert_eq!(broker.drain_pending("SES-PEER").len(), 1);
        assert!(broker.drain_pending("SES-PEER").is_empty());
    }
}
