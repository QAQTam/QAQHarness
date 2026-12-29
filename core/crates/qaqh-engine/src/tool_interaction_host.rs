#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use qaqh_protocol::{
    AuthInteractionView, InteractionId, InteractionKind, InteractionResolution, InteractionView,
    ToolCallId,
};
use qaqh_session::owner::SessionOwner;
use qaqh_tool_core::tool_api::{
    ActiveAuthInteraction, BoxInteractionFuture, CancellationToken, ToolInteractionHost,
};

pub(crate) struct SessionToolInteractionHost {
    owner: Arc<SessionOwner>,
    cancels: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl SessionToolInteractionHost {
    pub(crate) fn new(owner: Arc<SessionOwner>) -> Self {
        Self {
            owner,
            cancels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn cancel_auth(&self, interaction_id: &str) -> bool {
        let token = self
            .cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(interaction_id);
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }
}

impl ToolInteractionHost for SessionToolInteractionHost {
    fn raise_auth_interaction(
        &self,
        call_id: String,
        title: String,
        body: String,
        auth: AuthInteractionView,
        expires_at_ms: Option<u64>,
    ) -> BoxInteractionFuture<'_, Result<ActiveAuthInteraction, String>> {
        Box::pin(async move {
            let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
                .map_err(|err| format!("interaction id: {err}"))?;
            let id_str = interaction_id.as_str().to_owned();
            let cancel = CancellationToken::new();
            self.cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(id_str.clone(), cancel.clone());

            let view = InteractionView {
                interaction_id,
                turn_id: None,
                kind: InteractionKind::Auth,
                tool_call_id: ToolCallId::new(call_id).ok(),
                title,
                body,
                options: Vec::new(),
                choices: Vec::new(),
                questions: Vec::new(),
                permission: None,
                auth: Some(auth),
                expires_at_ms,
            };

            if let Err(err) = self.owner.interaction_requested(view).await {
                self.cancels
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id_str);
                return Err(format!("raise auth interaction failed: {err}"));
            }

            let owner = Arc::clone(&self.owner);
            let cancels = Arc::clone(&self.cancels);
            let finish_id = id_str.clone();
            let finish_fn = Box::new(move |resolution: Option<InteractionResolution>| {
                Box::pin(async move {
                    cancels
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&finish_id);
                    if let Err(err) = owner.interaction_resolved(&finish_id, resolution).await {
                        log::error!(
                            "[tool-interaction] interaction_resolved {finish_id} failed: {err}"
                        );
                    }
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            });

            Ok(ActiveAuthInteraction::new(id_str, cancel, finish_fn))
        })
    }
}
