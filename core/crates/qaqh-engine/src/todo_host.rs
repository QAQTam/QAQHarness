
use serde_json::Value;

use qaqh_session::db::todos::{self, TodoRow, TodoStateRow};
use qaqh_session::db::DbError;
use qaqh_tools::workspace::todo::{TodoHost, TodoItem, TodoMode, TodoStatus, TodoStore};

use crate::service::QaqhService;

fn status_to_str(status: &TodoStatus) -> &'static str {
    match status {
        TodoStatus::Pending => "pending",
        TodoStatus::InProgress => "in_progress",
        TodoStatus::Completed => "completed",
        TodoStatus::Cancelled => "cancelled",
    }
}

fn status_from_str(raw: &str) -> Result<TodoStatus, String> {
    match raw {
        "pending" => Ok(TodoStatus::Pending),
        "in_progress" => Ok(TodoStatus::InProgress),
        "completed" => Ok(TodoStatus::Completed),
        "cancelled" => Ok(TodoStatus::Cancelled),
        other => Err(format!("corrupt todo status {other:?}")),
    }
}

fn mode_to_str(mode: &TodoMode) -> &'static str {
    match mode {
        TodoMode::Manual => "manual",
        TodoMode::Goal => "goal",
    }
}

fn mode_from_str(raw: &str) -> Result<TodoMode, String> {
    match raw {
        "manual" => Ok(TodoMode::Manual),
        "goal" => Ok(TodoMode::Goal),
        other => Err(format!("corrupt todo mode {other:?}")),
    }
}

fn to_store(items: &[TodoRow], state: &TodoStateRow) -> Result<TodoStore, String> {
    Ok(TodoStore {
        items: items
            .iter()
            .map(|row| {
                Ok(TodoItem {
                    id: row.todo_id.clone(),
                    title: row.title.clone(),
                    description: row.description.clone(),
                    status: status_from_str(&row.status)?,
                    evidence: row.evidence.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?,
        mode: mode_from_str(&state.mode)?,
        current_id: state.current_id.clone(),
        auto_turns: u32::try_from(state.auto_turns).map_err(|_| "corrupt auto_turns")?,
        max_auto_turns: u32::try_from(state.max_auto_turns).map_err(|_| "corrupt max_auto_turns")?,
        archived: state.archived,
        cleared_notified: state.cleared_notified,
    })
}

fn from_store(store: &TodoStore) -> (Vec<TodoRow>, TodoStateRow) {
    (
        store
            .items
            .iter()
            .map(|item| TodoRow {
                todo_id: item.id.clone(),
                title: item.title.clone(),
                description: item.description.clone(),
                status: status_to_str(&item.status).to_string(),
                evidence: item.evidence.clone(),
            })
            .collect(),
        TodoStateRow {
            mode: mode_to_str(&store.mode).to_string(),
            current_id: store.current_id.clone(),
            auto_turns: store.auto_turns as i64,
            max_auto_turns: store.max_auto_turns as i64,
            archived: store.archived,
            cleared_notified: store.cleared_notified,
        },
    )
}

fn unwrap_workspace_error(error: DbError) -> String {
    match error {

        DbError::Workspace(message) => message,
        other => other.to_string(),
    }
}

impl TodoHost for QaqhService {
    fn load_todo(&self, session_id: &str) -> Result<Option<TodoStore>, String> {
        let loaded = todos::load_todo(self.owners().db(), session_id)
            .map_err(|error| error.to_string())?;
        match loaded {
            None => Ok(None),
            Some((items, state)) => to_store(&items, &state).map(Some),
        }
    }

    fn mutate_todo(
        &self,
        session_id: &str,
        f: Box<dyn FnOnce(&mut TodoStore) -> Result<Value, String> + Send>,
    ) -> Result<Value, String> {
        let outcome = todos::mutate_todo(self.owners().db(), session_id, move |rows, state| {
            let mut store = to_store(rows, state)?;
            let outcome = f(&mut store)?;
            let (next_rows, next_state) = from_store(&store);
            *rows = next_rows;
            *state = next_state;
            Ok(outcome)
        })
        .map_err(unwrap_workspace_error)?;
        self.publish_todos_updated(session_id);
        Ok(outcome)
    }

    fn save_todo(&self, session_id: &str, store: &TodoStore) -> Result<(), String> {
        let (rows, state) = from_store(store);
        todos::mutate_todo(
            self.owners().db(),
            session_id,
            move |cur_rows, cur_state| {
                *cur_rows = rows;
                *cur_state = state;
                Ok(())
            },
        )
        .map_err(unwrap_workspace_error)?;
        self.publish_todos_updated(session_id);
        Ok(())
    }
}

impl QaqhService {
    /// 待办落库后立刻向会话事件流广播权威快照（前端不再轮询 `GetTodos`）。
    fn publish_todos_updated(&self, session_id: &str) {
        let Some(owner) = self.owners().peek(session_id) else {
            return;
        };
        let Ok(session_id) = qaqh_protocol::SessionId::new(session_id.to_string()) else {
            log::error!("[todo] invalid session id for todos broadcast");
            return;
        };
        match self.list_todos(session_id.as_str()) {
            Ok(snapshot) => owner.publish(qaqh_protocol::SessionEvent::TodosUpdated {
                session_id,
                todos: Box::new(snapshot),
            }),
            Err(error) => {
                log::error!("[todo] failed to snapshot todos for broadcast: {error}");
            }
        }
    }
}
