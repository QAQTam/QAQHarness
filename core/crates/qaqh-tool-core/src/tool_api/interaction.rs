use std::future::Future;
use std::pin::Pin;

use qaqh_protocol::{AuthInteractionView, InteractionResolution};

use super::context::CancellationToken;

pub type BoxInteractionFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

type FinishFn = Box<
    dyn FnOnce(Option<InteractionResolution>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send,
>;

/// Active trusted interaction card raised by an `AsyncTool` during execution.
/// Dropping without calling [`Self::finish`] leaves cleanup to the host; tools should call `finish`
/// on every completion or cancellation path.
pub struct ActiveAuthInteraction {
    pub interaction_id: String,
    pub cancel: CancellationToken,
    finish_fn: Option<FinishFn>,
}

impl ActiveAuthInteraction {
    pub fn new(
        interaction_id: String,
        cancel: CancellationToken,
        finish_fn: FinishFn,
    ) -> Self {
        Self {
            interaction_id,
            cancel,
            finish_fn: Some(finish_fn),
        }
    }

    pub async fn finish(mut self, resolution: Option<InteractionResolution>) {
        if let Some(done) = self.finish_fn.take() {
            done(resolution).await;
        }
    }
}

/// Session-scoped HITL interaction bridge injected into external capability tools
/// (e.g. GitHub OAuth login card today, file/printer picker cards for future agents).
pub trait ToolInteractionHost: Send + Sync {
    fn raise_auth_interaction(
        &self,
        call_id: String,
        title: String,
        body: String,
        auth: AuthInteractionView,
        expires_at_ms: Option<u64>,
    ) -> BoxInteractionFuture<'_, Result<ActiveAuthInteraction, String>>;
}
