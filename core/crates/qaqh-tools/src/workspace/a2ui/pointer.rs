
use qaqh_protocol::a2ui::{A2uiError, JsonPointer};

pub fn validate_pointer(raw: &str) -> Result<JsonPointer, A2uiError> {
    JsonPointer::parse(raw)
}
