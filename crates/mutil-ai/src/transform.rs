use crate::error::Result;
use crate::types::ChatRequest;

pub trait RequestTransform: Send + Sync {

    fn transform(&self, request: &ChatRequest) -> Result<ChatRequest>;
}
