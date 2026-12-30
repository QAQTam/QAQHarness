use qaqh_protocol::{BlockView, ImageRefView, SessionEvent};
use qaqh_tool_core::ToolOutputPayload;
use qaqh_tool_core::model::{ContentPart, Message, Role};
use rusqlite::params;

use crate::db::{self as db_store, DbError};

use super::blocks::timeline_block;
use super::lifecycle::SessionOwner;
use super::turns::pump_session_id;
use super::types::TOOL_OUTPUT_INLINE_MAX_BYTES;

impl SessionOwner {
    pub async fn append_user_turn(
        &self,
        block: BlockView,
        message: Message,
        content_refs: Vec<db_store::context_entries::ContentRefLink>,
    ) -> Result<(), DbError> {
        let session_id = self.session_id.clone();
        let row = timeline_block(&session_id, &block)?;
        let turn_id = block.turn_id.as_ref().map(|t| t.as_str().to_string());
        let entry_id = format!("ctx_{}", ulid::Ulid::generate());
        self.submit_request(move |pump| {
            Box::pin(async move {
                let ord = pump
                    .db
                    .write_batchable(move |conn| {
                        let tx = conn.transaction()?;
                        db_store::context_entries::append_message(
                            &tx,
                            &session_id,
                            turn_id.as_deref(),
                            &entry_id,
                            &message,
                            content_refs,
                        )?;
                        let ord = db_store::timeline::append_block(&tx, &row)?;
                        tx.commit()?;
                        Ok::<i64, DbError>(ord)
                    })
                    .await?;
                let mut block = block;
                block.ord = ord.max(0) as u64;
                pump.emit(SessionEvent::TimelineAppended {
                    session_id: pump_session_id(&pump)?,
                    block: Box::new(block),
                });
                Ok(())
            })
        })
        .await
    }

    pub async fn append_assistant_message(
        &self,
        turn_id: &str,
        message: Message,
        blocks: Vec<BlockView>,
    ) -> Result<(), DbError> {
        let session_id = self.session_id.clone();
        let turn_id = turn_id.to_string();
        let entry_id = format!("ctx_{}", ulid::Ulid::generate());
        let mut rows = Vec::with_capacity(blocks.len());
        for block in &blocks {
            rows.push(timeline_block(&session_id, block)?);
        }
        self.submit_request(move |pump| {
            Box::pin(async move {
                let ords = pump
                    .db
                    .write_batchable(move |conn| {
                        let tx = conn.transaction()?;
                        db_store::context_entries::append_message(
                            &tx,
                            &session_id,
                            Some(&turn_id),
                            &entry_id,
                            &message,
                            Vec::new(),
                        )?;
                        let mut ords = Vec::with_capacity(rows.len());
                        for row in &rows {
                            ords.push(db_store::timeline::append_block(&tx, row)?);
                        }
                        tx.commit()?;
                        Ok::<Vec<i64>, DbError>(ords)
                    })
                    .await?;
                let sid = pump_session_id(&pump)?;
                for (mut block, ord) in blocks.into_iter().zip(ords) {
                    block.ord = ord.max(0) as u64;
                    pump.emit(SessionEvent::TimelineAppended {
                        session_id: sid.clone(),
                        block: Box::new(block),
                    });
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn append_tool_result_entry(
        &self,
        turn_id: &str,
        call_id: &str,
        ok: bool,
        final_text: String,
        images: Vec<ImageRefView>,
    ) -> Result<(), DbError> {
        let session_id = self.session_id.clone();
        let turn_id = turn_id.to_string();
        let call_id = call_id.to_string();
        let entry_id = format!("ctx_{}", ulid::Ulid::generate());

        let externalized = (final_text.len() > TOOL_OUTPUT_INLINE_MAX_BYTES)
            .then(|| (qaqh_config_schema::sha256_hex(final_text.as_bytes()), final_text.clone()));
        let (stored_text, output_content_id) = match &externalized {
            Some((content_id, _)) => (String::new(), Some(content_id.clone())),
            None => (final_text.clone(), None),
        };

        let mut parts = Vec::with_capacity(1 + images.len());
        let payload = if ok {
            ToolOutputPayload::ok(stored_text)
        } else {
            ToolOutputPayload::error(stored_text)
        };
        parts.push(ContentPart::ToolResult {
            tool_use_id: call_id.clone(),
            name: None,
            result: payload,
        });
        let mut content_refs = Vec::with_capacity(images.len() + usize::from(externalized.is_some()));
        if let Some((content_id, _)) = &externalized {
            content_refs.push(db_store::context_entries::ContentRefLink::tool_result_text(
                0,
                content_id.clone(),
            ));
        }
        for image in &images {
            let hex = image.hash.to_hex();
            content_refs.push(db_store::context_entries::ContentRefLink::general(hex.clone()));
            parts.push(ContentPart::ImageRef {
                sha256: hex,
                mime_type: image.mime_type.clone(),
                bytes_len: image.len as usize,
            });
        }
        let message = Message::new(Role::Tool, parts);
        let db_output_text = externalized.is_none().then_some(final_text);

        self.submit_request(move |pump| {
            Box::pin(async move {
                let sid_for_write = session_id.clone();
                let call_for_write = call_id.clone();
                let updated_view = pump
                    .db
                    .write(move |conn| {
                        let tx = conn.transaction()?;
                        if let Some((content_id, text)) = &externalized {
                            db_store::put_session_content(
                                &tx,
                                &sid_for_write,
                                content_id,
                                "text/plain; charset=utf-8",
                                text.as_bytes(),
                                false,
                            )?;
                        }
                        db_store::context_entries::append_message(
                            &tx,
                            &sid_for_write,
                            Some(&turn_id),
                            &entry_id,
                            &message,
                            content_refs,
                        )?;
                        let changed = tx.execute(
                            "UPDATE tool_calls
                             SET output_text = ?1, output_content_id = ?2
                             WHERE call_id = ?3 AND session_id = ?4",
                            params![
                                db_output_text,
                                output_content_id,
                                call_for_write,
                                sid_for_write
                            ],
                        )?;
                        let updated_view = if changed > 0 {
                            db_store::tool_calls::tool_call_by_id(&tx, &call_for_write)?
                                .map(|tc| db_store::projection::tool_call_view(&tx, &tc))
                                .transpose()?
                        } else {
                            None
                        };
                        tx.commit()?;
                        Ok::<Option<qaqh_protocol::ToolCallView>, DbError>(updated_view)
                    })
                    .await?;
                if let Some(view) = updated_view {
                    pump.emit(SessionEvent::ToolCallUpdated {
                        session_id: pump_session_id(&pump)?,
                        call: Box::new(view),
                    });
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn append_compaction(
        &self,
        entry: db_store::context_entries::CompactionEntry,
    ) -> Result<i64, DbError> {
        let session_id = self.session_id.clone();
        let entry_id = format!("ctx_{}", ulid::Ulid::generate());
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_request(move |pump| {
            Box::pin(async move {
                let session_for_read = session_id.clone();
                let res = pump
                    .db
                    .write(move |conn| {
                        db_store::context_entries::append_compaction(
                            conn,
                            &session_id,
                            &entry_id,
                            &entry,
                        )
                    })
                    .await;
                if res.is_ok()
                    && let Ok(summary) = pump
                        .db
                        .read(move |conn| {
                            db_store::projection::latest_compaction(conn, &session_for_read)
                        })
                        .await
                {
                    pump.emit(SessionEvent::PinnedCompactionChanged {
                        session_id: pump_session_id(&pump)?,
                        summary,
                    });
                }
                let _ = tx.send(res);
                Ok(())
            })
        });
        rx.await.map_err(|_| DbError::ExecutorStopped)?
    }

    pub async fn compaction_prefix(
        &self,
    ) -> Result<Option<db_store::context_entries::CompactionPrefix>, DbError> {
        let session_id = self.session_id.clone();
        self.db
            .read(move |conn| {
                db_store::context_entries::prefix_before_latest_user(conn, &session_id)
            })
            .await
    }

    pub async fn load_active_context(
        &self,
    ) -> Result<db_store::context_entries::ActiveContext, DbError> {
        let session_id = self.session_id.clone();
        self.db
            .read(move |conn| db_store::context_entries::load_active_context(conn, &session_id))
            .await
    }
}
