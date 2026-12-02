
use crate::workspace::json_err_string;

use super::host::{TodoHost, empty_store};
use super::model::{TodoItem, TodoStatus, TodoStore};

pub fn load_todo_for(host: &dyn TodoHost, session_id: &str) -> Result<TodoStore, String> {
    if session_id.is_empty() {
        return Err("no active session".into());
    }
    Ok(host
        .load_todo(session_id)?
        .unwrap_or_else(empty_store))
}

pub fn todo_status_value(host: &dyn TodoHost, session_id: &str) -> Result<serde_json::Value, String> {
    if session_id.is_empty() {
        return Ok(serde_json::Value::Null);
    }

    let Some(store) = host.load_todo(session_id)? else {
        return Ok(serde_json::Value::Null);
    };
    let current = store
        .current_id
        .as_ref()
        .and_then(|id| {
            store
                .items
                .iter()
                .find(|item| &item.id == id && item.status == TodoStatus::InProgress)
        })
        .or_else(|| {
            store
                .items
                .iter()
                .find(|item| item.status == TodoStatus::InProgress)
        });
    let pending = count_status(&store, TodoStatus::Pending);
    let in_progress = count_status(&store, TodoStatus::InProgress);
    let completed = count_status(&store, TodoStatus::Completed);
    let cancelled = count_status(&store, TodoStatus::Cancelled);
    let items_summary: Vec<serde_json::Value> = store.items.iter().map(todo_item_json).collect();
    Ok(serde_json::json!({
        "mode": "manual",
        "current_id": current.map(|item| item.id.clone()),
        "current_title": current.map(|i| i.title.clone()),
        "pending": pending,
        "in_progress": in_progress,
        "completed": completed,
        "cancelled": cancelled,
        "total": store.items.len(),
        "items": items_summary,
    }))
}

pub fn todo_status_json(host: &dyn TodoHost, session_id: &str) -> Result<String, String> {
    serde_json::to_string(&todo_status_value(host, session_id)?).map_err(|e| format!("todo: {e}"))
}

pub fn todo_cancel_value(
    host: &dyn TodoHost,
    session_id: &str,
    id: &str,
) -> Result<serde_json::Value, String> {
    if session_id.is_empty() {
        return Err(json_err_string("invalid_input", "no active session", ""));
    }
    if host.load_todo(session_id)?.is_none() {
        return Err(json_err_string(
            "not_found",
            "no todo list for this session",
            "",
        ));
    }

    let id = id.to_string();
    host.mutate_todo(
        session_id,
        Box::new(move |store| {
            let idx = store
                .items
                .iter()
                .position(|item| item.id == id)
                .ok_or_else(|| {
                    json_err_string(
                        "not_found",
                        format!("todo {id} not found"),
                        "Use the todo.list service method to see all IDs.",
                    )
                })?;
            store.items[idx].status = TodoStatus::Cancelled;
            normalize_current_id(store);
            let item_json = todo_item_json(&store.items[idx]);
            Ok(serde_json::json!({
                "timeis": crate::workspace::now_utc8(),
                "status": "ok",
                "item": item_json,
                "message": format!("Todo {id} cancelled.")
            }))
        }),
    )
}

pub fn todo_cancel_json(host: &dyn TodoHost, session_id: &str, id: &str) -> Result<String, String> {
    serde_json::to_string(&todo_cancel_value(host, session_id, id)?).map_err(|e| format!("todo: {e}"))
}

pub(crate) fn status_name(status: &TodoStatus) -> &'static str {
    match status {
        TodoStatus::Pending => "pending",
        TodoStatus::InProgress => "in_progress",
        TodoStatus::Completed => "completed",
        TodoStatus::Cancelled => "cancelled",
    }
}

pub(crate) fn count_status(store: &TodoStore, status: TodoStatus) -> usize {
    store
        .items
        .iter()
        .filter(|item| item.status == status)
        .count()
}

pub(crate) fn todo_item_json(item: &TodoItem) -> serde_json::Value {
    serde_json::json!({
        "id": item.id,
        "title": item.title,
        "description": item.description,
        "status": status_name(&item.status),
        "evidence": item.evidence,
    })
}

pub(crate) fn normalize_current_id(store: &mut TodoStore) {
    if let Some(active) = store
        .items
        .iter()
        .find(|item| item.status == TodoStatus::InProgress)
    {
        store.current_id = Some(active.id.clone());
    } else {
        store.current_id = None;
    }
}

pub(crate) fn refresh_archive_flag(store: &mut TodoStore) {
    store.archived = !store.items.is_empty()
        && store
            .items
            .iter()
            .all(|item| matches!(item.status, TodoStatus::Completed | TodoStatus::Cancelled));
}

pub fn todo_meta_snapshot(host: &dyn TodoHost, session_id: &str) -> Option<String> {
    if session_id.is_empty() {
        return None;
    }

    let mut store = host.load_todo(session_id).ok()??;
    if store.items.is_empty() {
        return None;
    }

    if store.archived {
        if store.cleared_notified {
            return None;
        }
        store.cleared_notified = true;
        let _ = host.save_todo(session_id, &store);
        return Some("[todos] all tasks done — list cleared.".to_string());
    }

    let total = store.items.len();
    let done = store
        .items
        .iter()
        .filter(|item| matches!(item.status, TodoStatus::Completed | TodoStatus::Cancelled))
        .count();
    if done == total {
        store.archived = true;
        let _ = host.save_todo(session_id, &store);
        return Some("[todos] all tasks done — list cleared.".to_string());
    }

    let current = store
        .items
        .iter()
        .find(|item| item.status == TodoStatus::InProgress)
        .or_else(|| {
            store
                .items
                .iter()
                .find(|item| item.status == TodoStatus::Pending)
        })?;
    Some(format!(
        "[todos] {done}/{total} done · now: {} ({})",
        current.title,
        status_name(&current.status)
    ))
}
