//! ADR-0016 切片 1：封箱 → 内核 fork 的延时调度（service 层挂钩）。
//!
//! 终态路由闭包（RootDirectory 建树时注入）在每个回合终态都会进
//! [`schedule_after_terminal`]：会话已封箱且仍是链头时，起一个 tokio 任务在
//! `FORK_DELAY_MS` 阅读窗后执行 fork。fork 本体在
//! [`crate::actors::RootDirectory::fork_handoff_successor`]（目录编排形态），
//! 幂等闸在建行闭包里——本模块只负责「什么时候去试」，不是「要不要 fork」
//! 的权威；调度与 sweep 撞车也不会开出两条后继。

use std::sync::Arc;
use std::time::Duration;

use crate::actors::directory::RootDirectory;
use qaqh_agent_runtime::handoff::FORK_DELAY_MS;

pub(crate) fn schedule_after_terminal(directory: &Arc<RootDirectory>, session_id: &str) {
    let _ = schedule_after_terminal_with_delay(
        directory,
        session_id,
        Duration::from_millis(FORK_DELAY_MS),
    );
}

pub(crate) fn schedule_after_terminal_with_delay(
    directory: &Arc<RootDirectory>,
    session_id: &str,
    delay: Duration,
) -> Option<tokio::task::JoinHandle<()>> {
    let eligible = directory
        .owners()
        .db()
        .read_blocking({
            let session_id = session_id.to_string();
            move |conn| {
                let sealed = qaqh_session::db::handoff::session_handed_off(conn, &session_id)?;
                let root = qaqh_session::db::handoff::handoff_chain_root(conn, &session_id)?;
                let head = qaqh_session::db::handoff::handoff_chain_head(conn, &root)?;
                Ok::<_, qaqh_session::db::DbError>(sealed && head == session_id)
            }
        })
        .unwrap_or_else(|error| {
            log::warn!("[handoff-fork] eligibility check for {session_id} failed: {error}");
            false
        });
    if !eligible {
        return None;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        // 没有 runtime 上下文就起不了延时任务：兜底扫描（切片 3）会补上。
        log::warn!("[handoff-fork] no tokio runtime; fork for {session_id} deferred to sweep");
        return None;
    }
    let directory = Arc::clone(directory);
    let sealed = session_id.to_string();
    Some(tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        // `fork_handoff_successor` 内部 `ensure_loaded` / `send_ringing` 走
        // `RootHandle::request` → `block_on_host` 同步桥，必须切入阻塞池；
        // 直接在 Tokio worker 上调用会当场 panic，留下无交接文档的空后继行。
        let sealed_for_task = sealed.clone();
        match tokio::task::spawn_blocking(move || {
            directory.fork_handoff_successor(&sealed_for_task)
        })
        .await
        {
            Ok(Ok(Some(successor))) => log::info!("[handoff-fork] {sealed} → {successor}"),
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                log::warn!("[handoff-fork] fork for {sealed} failed (sweep will retry): {error}")
            }
            Err(error) => {
                log::error!("[handoff-fork] fork task for {sealed} aborted: {error}")
            }
        }
    }))
}
