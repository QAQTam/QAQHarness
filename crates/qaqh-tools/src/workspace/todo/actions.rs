
use serde_json::Value;

use super::host::TodoHost;

pub fn todo_set_for(host: &dyn TodoHost, session_id: &str, args: &Value) -> Result<String, String> {
    serde_json::to_string(&todo_set_value_for(host, session_id, args)?)
        .map_err(|error| format!("todo: {error}"))
}

pub fn todo_set_value_for(
    host: &dyn TodoHost,
    session_id: &str,
    args: &Value,
) -> Result<Value, String> {
    super::typed::todo_update_for_typed(host, session_id, args)?.to_envelope_value()
}

pub fn todo_list_for(host: &dyn TodoHost, session_id: &str, args: &Value) -> Result<String, String> {
    super::typed::todo_list_for_typed(host, session_id, args)?.to_envelope_string()
}
