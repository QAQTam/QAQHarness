
use std::collections::HashMap;
use std::sync::Mutex;

use super::model::{TodoMode, TodoStore};

pub type TodoMutation =
    Box<dyn FnOnce(&mut TodoStore) -> Result<serde_json::Value, String> + Send>;

pub trait TodoHost: Send + Sync {

    fn load_todo(&self, session_id: &str) -> Result<Option<TodoStore>, String>;

    fn mutate_todo(
        &self,
        session_id: &str,
        f: TodoMutation,
    ) -> Result<serde_json::Value, String>;

    fn save_todo(&self, session_id: &str, store: &TodoStore) -> Result<(), String>;
}

pub(crate) fn empty_store() -> TodoStore {
    TodoStore {
        items: Vec::new(),
        mode: TodoMode::Manual,
        current_id: None,
        auto_turns: 0,
        max_auto_turns: 24,
        archived: false,
        cleared_notified: false,
    }
}

#[derive(Default)]
pub struct MemoryTodoHost {
    stores: Mutex<HashMap<String, TodoStore>>,
}

impl TodoHost for MemoryTodoHost {
    fn load_todo(&self, session_id: &str) -> Result<Option<TodoStore>, String> {
        Ok(self
            .stores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned())
    }

    fn mutate_todo(
        &self,
        session_id: &str,
        f: Box<dyn FnOnce(&mut TodoStore) -> Result<serde_json::Value, String> + Send>,
    ) -> Result<serde_json::Value, String> {
        let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = stores
            .get(session_id)
            .cloned()
            .unwrap_or_else(empty_store);
        let outcome = f(&mut store)?;
        stores.insert(session_id.to_string(), store);
        Ok(outcome)
    }

    fn save_todo(&self, session_id: &str, store: &TodoStore) -> Result<(), String> {
        self.stores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.to_string(), store.clone());
        Ok(())
    }
}
