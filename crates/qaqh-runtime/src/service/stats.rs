//! service::stats — dashboard/activity/config/context_stats 查询函数。

use serde_json::Value;

use super::common::err;
use crate::ringing::service_methods::SessionToolActivity;

/// `session.dashboard`:任务卡来自 todo 状态投影,recent_edits 来自
/// SQLite 工具结果的代码变更投影(最近优先)。handler 直出
/// typed 结构,序列化即 wire 形状。
pub(crate) fn dashboard(
    todo: &dyn qaqh_workspace::todo::TodoHost,
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Result<crate::ringing::service_methods::SessionDashboard, String> {
    use crate::ringing::service_methods::{SessionDashboard, SessionDashboardTask};
    let tasks: Vec<SessionDashboardTask> = qaqh_workspace::todo::todo_status_value(todo, session_id)
        .ok()
        .and_then(|v| {
            v.get("items")?.as_array().map(|arr| {
                arr.iter()
                    .map(|item| SessionDashboardTask {
                        id: item["id"].as_str().unwrap_or_default().to_string(),
                        subject: item["title"].as_str().unwrap_or_default().to_string(),
                        description: item["description"].as_str().unwrap_or_default().to_string(),
                        status: item["status"].as_str().unwrap_or_default().to_string(),
                        evidence: item["evidence"].as_str().map(str::to_string),
                    })
                    .collect()
            })
        })
        .unwrap_or_default();
    let owned = session_id.to_string();
    let edits = owners
        .db()
        .read_blocking(move |conn| {
            // v4.10 P5-1:`code_delta_json` 列退役,净变更改存 `code_delta_blob`
            // (postcard `CodeDeltaView`);读面统一走 `tool_calls::recent_tool_calls`,
            // 同文件保留最近一次(新→旧扫描首见)。
            let rows = qaqh_session::db::tool_calls::recent_tool_calls(conn, &owned, 200)?;
            let mut seen = std::collections::HashSet::new();
            let mut files = Vec::new();
            for row in rows {
                if let Some(file) = row.code_delta.and_then(|delta| delta.file)
                    && seen.insert(file.clone())
                {
                    files.push(file);
                    if files.len() >= 10 {
                        break;
                    }
                }
            }
            Ok::<_, qaqh_session::db::DbError>(files)
        })
        .map_err(|error| error.to_string())?;
    Ok(SessionDashboard {
        tasks,
        recent_edits: edits,
    })
}

pub(crate) fn activity(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Result<Vec<SessionToolActivity>, String> {
    // 终态工具调用直查业务表:最近 50 条,新→旧。v4.10 P5-1:tool_calls 改
    // 结构化状态 + V3 视图 postcard,旧 `error_json` 列与 'finished' 状态词
    // 一并退役;摘要取 `failure_postcard` 的脱敏 `summary`。
    let owned = session_id.to_string();
    let rows = owners
        .db()
        .read_blocking(move |conn| {
            qaqh_session::db::tool_calls::recent_tool_calls(conn, &owned, 50)
        })
        .map_err(|error| error.to_string())?;
    let mut result: Vec<SessionToolActivity> = rows
        .into_iter()
        .filter(|row| row.finished_at_ms.is_some())
        .map(|row| {
            let status = match row.status.as_str() {
                "succeeded" => qaqh_types::ToolStatus::Ok,
                "failed" => qaqh_types::ToolStatus::Error,
                "cancelled" => qaqh_types::ToolStatus::Cancelled,
                _ => qaqh_types::ToolStatus::Backgrounded,
            };
            let summary = row.failure.map(|failure| failure.summary).unwrap_or_default();
            SessionToolActivity {
                tool_name: row.tool_name,
                summary,
                status,
                finished_at_ms: row.finished_at_ms.unwrap_or_default(),
                args: row.args_json.unwrap_or_default(),
            }
        })
        .collect();
    result.sort_by_key(|item| std::cmp::Reverse(item.finished_at_ms));
    Ok(result)
}

pub(crate) fn load_config() -> Result<qaqh_profile::ConfigDto, String> {
    let cfg = qaqh_config::Config::load().map_err(err)?;
    // P1-C2：读模型统一走 ConfigDto（camelCase wire + providers 目录内聚到
    // qaqh-config::dto），service 层不再手拼 json。
    Ok(qaqh_config::dto::to_dto(&cfg))
}
