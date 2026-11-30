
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

        log::warn!("[handoff-fork] no tokio runtime; fork for {session_id} deferred to sweep");
        return None;
    }
    let directory = Arc::clone(directory);
    let sealed = session_id.to_string();
    Some(tokio::spawn(async move {
        tokio::time::sleep(delay).await;

        match directory.fork_handoff_successor(&sealed).await {
            Ok(Some(successor)) => log::info!("[handoff-fork] {sealed} → {successor}"),
            Ok(None) => {}
            Err(error) => {
                log::warn!("[handoff-fork] fork for {sealed} failed (sweep will retry): {error}")
            }
        }
    }))
}
