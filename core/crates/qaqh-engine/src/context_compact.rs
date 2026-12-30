#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_tool_core::model::Message;

use crate::context_manager::{assistant_text, pressure_threshold_pct};
use crate::context_usage::ContextUsage;
use crate::session_loop::SessionLoop;

pub(crate) fn over_threshold(usage: &ContextUsage, auto_compact_threshold: f64) -> bool {
    let Some(threshold_pct) = pressure_threshold_pct(auto_compact_threshold) else {
        return false;
    };
    u16::from(usage.used_pct()) >= threshold_pct
}

/// Summarize every message before the latest user turn and advance the watermark.
/// An empty or failed summary does not move the watermark.
pub(crate) async fn write_watermark(loop_: &SessionLoop) -> Result<bool, String> {
    let Some(prefix) = loop_
        .owner
        .compaction_prefix()
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(false);
    };
    let summary = summarize(loop_, &prefix.messages).await?;
    loop_
        .owner
        .append_compaction(qaqh_session::db::context_entries::CompactionEntry {
            covers_through_seq: prefix.covers_through_seq,
            blocks_compacted: prefix.blocks_compacted,
            summary,
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok(true)
}

async fn summarize(loop_: &SessionLoop, prefix: &[Message]) -> Result<String, String> {
    let mut spec = loop_.current_spec();
    spec.tools = None;
    spec.deferred_tools = None;
    let mut messages = Vec::with_capacity(prefix.len() + 1);
    messages.push(Message::system(
        "Write a continuation summary of the conversation prefix. Preserve goals, decisions, file paths, commands, and pending work. Reply with the summary only.",
    ));
    messages.extend(prefix.iter().cloned());
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let outcome = crate::provider_job::run_round(
        spec,
        messages,
        loop_.session_id().to_string(),
        cancel,
        None,
        None,
    )
    .await;
    if outcome.cancelled {
        return Err("compaction summary cancelled".to_string());
    }
    if let Some(error) = outcome.error.as_deref().filter(|error| !error.is_empty()) {
        return Err(error.to_string());
    }
    let text = outcome
        .message
        .as_ref()
        .map(assistant_text)
        .unwrap_or_default();
    let summary = text.trim().to_string();
    if summary.is_empty() {
        return Err("compaction summary was empty".to_string());
    }
    Ok(summary)
}
