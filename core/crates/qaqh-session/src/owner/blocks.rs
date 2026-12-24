
use qaqh_protocol::{AssistantBlockKind, BlockActor, BlockId, ContentRef, InteractionId, ToolCallId, TurnId};
use qaqh_protocol::{
    BlockView, InteractionResolution, SessionEvent, ToolCallStatus, ToolCallView,
};

use crate::db::{self as db_store, DbError};

use super::lifecycle::SessionOwner;
use super::turns::pump_session_id;
use super::types::OwnerRequest;

impl SessionOwner {
    fn block_request_with_text(
        &self,
        block: BlockView,
        opaque_text: Option<String>,
    ) -> Result<OwnerRequest, DbError> {
        let mut row = timeline_block(&self.session_id, &block)?;
        row.text = opaque_text;
        Ok(Box::new(move |pump| {
            Box::pin(async move {
                let ord = pump
                    .db
                    .write_batchable(move |conn| db_store::timeline::append_block(conn, &row))
                    .await?;

                let mut block = block;
                block.ord = ord.max(0) as u64;
                pump.emit(SessionEvent::TimelineAppended {
                    session_id: pump_session_id(&pump)?,
                    block: Box::new(block),
                });
                Ok(())
            })
        }))
    }

    pub async fn append_block(&self, block: BlockView) -> Result<(), DbError> {
        self.submit_request(self.block_request_with_text(block, None)?).await
    }

    pub async fn append_assistant_block(
        &self,
        block_id: &str,
        turn_id: &str,
        kind: qaqh_protocol::AssistantBlockKind,
        text: &str,
    ) -> Result<(), DbError> {
        let block_id_parsed = BlockId::new(block_id.to_string())
            .map_err(|error| DbError::Corrupt(format!("block id {block_id}: {error}")))?;
        let turn = TurnId::new(turn_id.to_string())
            .map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?;
        let block_kind = match kind {
            AssistantBlockKind::Text => qaqh_protocol::BlockKind::Answer,
            AssistantBlockKind::Reasoning => qaqh_protocol::BlockKind::Reasoning,
        };
        let session_id = self.session_id.clone();
        let content = ContentRef::Inline {
            text: text.to_string(),
        };
        let block_id_text = block_id.to_string();
        let turn_text = turn_id.to_string();
        let block_for_row = BlockView {
            block_id: block_id_parsed.clone(),
            turn_id: Some(turn.clone()),
            ord: 0,
            kind: block_kind,
            content: content.clone(),
            tool_call_id: None,
            created_at_ms: db_store::util::now_ms() as u64,
            actor: Some(BlockActor::Agent),
            purpose: None,
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        };
        self.submit_request(move |pump| {
            Box::pin(async move {
                let row_session = session_id.clone();
                let row_block_id = block_id_text.clone();
                let row_turn = turn_text.clone();
                let kind_text = match block_kind {
                    qaqh_protocol::BlockKind::Answer => "answer",
                    qaqh_protocol::BlockKind::Reasoning => "reasoning",
                    _ => "answer",
                };
                let block = block_for_row.clone();
                let (ord, block) = pump
                    .db
                    .write_batchable(move |conn| {
                        let ord = db_store::timeline::next_block_ord(conn, &row_session)?;
                        let mut block = block;
                        block.ord = ord.max(0) as u64;
                        let mut row = timeline_block(&row_session, &block)?;
                        row.turn_id = Some(row_turn);
                        row.kind = kind_text.to_string();
                        row.block_id = row_block_id;
                        row.payload_json = serde_json::to_string(&block).map_err(|error| {
                            DbError::Corrupt(format!("block {}: {error}", block.block_id))
                        })?;
                        db_store::timeline::append_block_with_ord(conn, &row, ord)?;
                        Ok::<(i64, BlockView), DbError>((ord, block))
                    })
                    .await?;
                let _ = ord;
                pump.emit(SessionEvent::TimelineAppended {
                    session_id: pump_session_id(&pump)?,
                    block: Box::new(block),
                });
                Ok(())
            })
        })
        .await
    }

    pub async fn append_block_with_opaque(
        &self,
        block: BlockView,
        opaque_items: &[serde_json::Value],
    ) -> Result<(), DbError> {
        let opaque_text = if opaque_items.is_empty() {
            None
        } else {
            Some(serde_json::to_string(opaque_items).map_err(|error| {
                DbError::Corrupt(format!("opaque_items {}: {error}", block.block_id))
            })?)
        };
        self.submit_request(self.block_request_with_text(block, opaque_text)?)
            .await
    }

    pub async fn load_opaque_items(
        &self,
    ) -> Result<std::collections::HashMap<String, Vec<serde_json::Value>>, DbError> {
        let session_id = self.session_id.clone();
        let rows = self
            .db
            .read(move |conn| db_store::timeline::load_session_opaque_json(conn, &session_id))
            .await
            .map_err(DbError::from)?;
        let mut out = std::collections::HashMap::with_capacity(rows.len());
        for (block_id, raw) in rows {
            match serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                Ok(items) if !items.is_empty() => {
                    out.insert(block_id, items);
                }
                Ok(_) => {}
                Err(error) => {
                    return Err(DbError::Corrupt(format!(
                        "opaque_items {block_id}: {error}"
                    )));
                }
            }
        }
        Ok(out)
    }

    pub async fn load_content_bytes(
        &self,
        content_id: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        let session_id = self.session_id.clone();
        let content_id = content_id.to_string();
        let row = self
            .db
            .read(move |conn| db_store::contents::get_session_content(conn, &session_id, &content_id))
            .await
            .map_err(DbError::from)?;
        Ok(row.map(|(_, bytes, _)| bytes))
    }

    pub fn queue_block(&self, block: BlockView) -> Result<(), DbError> {
        self.send_request(self.block_request_with_text(block, None)?);
        Ok(())
    }

    pub async fn interaction_requested(
        &self,
        interaction: qaqh_protocol::InteractionView,
    ) -> Result<(), DbError> {
        let interaction_id = interaction.interaction_id.as_str().to_string();
        let payload_json = serde_json::to_string(&interaction)
            .map_err(|error| DbError::Corrupt(format!("interaction {interaction_id}: {error}")))?;
        let kind = match interaction.kind {
            qaqh_protocol::InteractionKind::Permission => "permission",
            qaqh_protocol::InteractionKind::Ask => "ask",
        };
        let row = db_store::interactions::NewInteraction {
            interaction_id: interaction_id.clone(),
            session_id: self.session_id.clone(),
            turn_id: interaction
                .turn_id
                .as_ref()
                .map(|turn| turn.as_str().to_string()),
            call_id: interaction
                .tool_call_id
                .as_ref()
                .map(|call| call.as_str().to_string()),
            kind: kind.to_string(),
            payload_json,
        };
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write(move |conn| db_store::interactions::create_interaction(conn, &row))
                    .await?;
                pump.emit(SessionEvent::InteractionRequested {
                    session_id: pump_session_id(&pump)?,
                    interaction: Box::new(interaction),
                });
                Ok(())
            })
        })
        .await
    }

    pub async fn interaction_resolved(
        &self,
        interaction_id: &str,
        resolution: Option<InteractionResolution>,
    ) -> Result<bool, DbError> {
        let decision_json = serde_json::to_string(&resolution).map_err(|error| {
            DbError::Corrupt(format!("interaction {interaction_id}: {error}"))
        })?;
        let status_db = match resolution {
            Some(InteractionResolution::Abandoned) | None => "cancelled",
            Some(_) => "resolved",
        };
        let id = interaction_id.to_string();
        let event_interaction_id = InteractionId::new(interaction_id.to_string())
            .map_err(|error| DbError::Corrupt(format!("interaction id: {error}")))?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_request(move |pump| {
            Box::pin(async move {
                let row_id = id.clone();
                let changed = pump
                    .db
                    .write(move |conn| {
                        db_store::interactions::resolve_interaction(
                            conn,
                            &row_id,
                            status_db,
                            &decision_json,
                        )
                    })
                    .await;
                if let Ok(true) = &changed {
                    pump.emit(SessionEvent::InteractionResolved {
                        session_id: pump_session_id(&pump)?,
                        interaction_id: event_interaction_id,
                        resolution: resolution.unwrap_or(InteractionResolution::Abandoned),
                    });
                }
                let _ = tx.send(changed);
                Ok(())
            })
        });
        rx.await
            .map_err(|_| DbError::Corrupt("owner pump dropped request".into()))?
    }

    /// 向订阅端广播临时 `A2uiSurfaceOp`（例如流式 `StreamPatch` 或取消回滚，不写 SQLite）。
    pub fn emit_surface_op(&self, op: qaqh_protocol::a2ui::A2uiSurfaceOp) {
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(SessionEvent::SurfaceUpdated {
                    session_id: pump_session_id(&pump)?,
                    op: Box::new(op),
                });
                Ok(())
            })
        });
    }

    /// 若 `surface_id` 不存在于持久化 `surfaces` 表（纯流式临时态），则广播 `DeleteSurface` 回收前端骨架。
    pub fn rollback_ephemeral_surface(&self, surface_id: String) {
        self.send_request(move |pump| {
            Box::pin(async move {
                let sid = pump.session_id.clone();
                let target = surface_id.clone();
                let exists = pump
                    .db
                    .read(move |conn| {
                        crate::db::surfaces::load_all(conn, &sid)
                            .map(|docs| docs.iter().any(|d| d.surface_id == target))
                    })
                    .await
                    .unwrap_or(true);
                if !exists {
                    pump.emit(SessionEvent::SurfaceUpdated {
                        session_id: pump_session_id(&pump)?,
                        op: Box::new(qaqh_protocol::a2ui::A2uiSurfaceOp::DeleteSurface {
                            surface_id,
                        }),
                    });
                }
                Ok(())
            })
        });
    }

    pub fn message_delta(&self, block_id: &str, block_kind: AssistantBlockKind, text: &str) {
        let block_id = match BlockId::new(block_id.to_string()) {
            Ok(id) => id,
            Err(error) => {
                log::error!("[owner] message delta block id: {error}");
                return;
            }
        };
        let text = text.to_string();
        self.send_request(move |pump| {
            Box::pin(async move {
                let session_id = pump_session_id(&pump)?;
                let event = match block_kind {
                    AssistantBlockKind::Text => SessionEvent::AnswerDelta {
                        session_id,
                        block_id,
                        text,
                    },
                    AssistantBlockKind::Reasoning => SessionEvent::ReasoningDelta {
                        session_id,
                        block_id,
                        text,
                    },
                };
                pump.emit(event);
                Ok(())
            })
        });
    }

    pub fn tool_arguments_delta(
        &self,
        call_id: &str,
        tool_name: &str,
        text: &str,
        lines_added: Option<u32>,
        lines_removed: Option<u32>,
        target_files: Vec<String>,
        args_complete: bool,
    ) {
        let tool_call_id = match ToolCallId::new(call_id.to_string()) {
            Ok(id) => id,
            Err(error) => {
                log::error!("[owner] tool arguments delta call id: {error}");
                return;
            }
        };
        let tool_name = tool_name.to_string();
        let text = text.to_string();
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(SessionEvent::ToolArgumentsDelta {
                    session_id: pump_session_id(&pump)?,
                    tool_call_id,
                    tool_name,
                    delta: text,
                    lines_added,
                    lines_removed,
                    target_files,
                    args_complete,
                });
                Ok(())
            })
        });
    }

    pub fn provider_retrying(&self, attempt: u32, max_attempts: u32, delay_secs: u64, error: &str) {
        let error = error.to_string();
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(SessionEvent::ProviderRetrying {
                    session_id: pump_session_id(&pump)?,
                    attempt,
                    max_attempts,
                    delay_ms: delay_secs.saturating_mul(1000),
                    reason: error,
                });
                Ok(())
            })
        });
    }

    pub fn prompt_blocked(&self, reason: &str) {
        let reason = reason.to_string();
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(SessionEvent::PromptBlocked {
                    session_id: pump_session_id(&pump)?,
                    reason,
                });
                Ok(())
            })
        });
    }

    fn inline_tool_view(
        call_id: &str,
        turn_id: Option<&str>,
        tool_name: &str,
        args_json: Option<&str>,
        status: ToolCallStatus,
    ) -> Result<ToolCallView, DbError> {
        Ok(ToolCallView {
            tool_call_id: ToolCallId::new(call_id.to_string())
                .map_err(|error| DbError::Corrupt(format!("call id {call_id}: {error}")))?,
            turn_id: turn_id
                .map(TurnId::new)
                .transpose()
                .map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?,
            tool_name: tool_name.to_string(),
            description: db_store::tool_calls::extract_description_from_args_json(args_json),
            status,
            started_at_ms: db_store::util::now_ms() as u64,
            finished_at_ms: None,
            args: args_json.map(|text| ContentRef::Inline {
                text: text.to_string(),
            }),
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: Vec::new(),
            view: None,
            failure: None,
        })
    }

    pub async fn declare_tool_call(
        &self,
        call_id: &str,
        turn_id: &str,
        tool_name: &str,
        args: Option<serde_json::Value>,
    ) -> Result<(), DbError> {
        let args_json = args
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("tool call {call_id} args: {error}")))?;
        let upsert = db_store::tool_calls::ToolCallUpsert {
            call_id: call_id.to_string(),
            session_id: self.session_id.clone(),
            turn_id: turn_id.to_string(),
            tool_name: tool_name.to_string(),
            args_json: args_json.clone(),
            status: "pending",
        };
        let view = Self::inline_tool_view(
            call_id,
            Some(turn_id),
            tool_name,
            args_json.as_deref(),
            ToolCallStatus::Pending,
        )?;
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write_batchable(move |conn| db_store::tool_calls::upsert_tool_call(conn, &upsert))
                    .await?;
                pump.emit(SessionEvent::ToolCallUpdated {
                    session_id: pump_session_id(&pump)?,
                    call: Box::new(view),
                });
                Ok(())
            })
        })
        .await
    }

    pub async fn tool_awaiting_interaction(
        &self,
        call_id: &str,
        interaction_id: &str,
    ) -> Result<(), DbError> {
        let call = call_id.to_string();
        let _interaction = interaction_id.to_string();
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write(move |conn| {
                        db_store::tool_calls::set_tool_call_status(conn, &call, "awaiting_interaction")
                    })
                    .await
            })
        })
        .await
    }

    pub async fn tool_back_to_declared(&self, call_id: &str) -> Result<(), DbError> {
        let call = call_id.to_string();
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write(move |conn| db_store::tool_calls::set_tool_call_status(conn, &call, "pending"))
                    .await
            })
        })
        .await
    }
}

fn timeline_block(
    session_id: &str,
    block: &BlockView,
) -> Result<db_store::timeline::NewBlock, DbError> {
    let kind = match (block.kind, block.turn_id.as_ref()) {
        (_, None) if matches!(block.kind, qaqh_protocol::BlockKind::System) => "compaction",
        (qaqh_protocol::BlockKind::User, _) => "user",
        (qaqh_protocol::BlockKind::Answer, _) => "answer",
        (qaqh_protocol::BlockKind::Reasoning, _) => "reasoning",
        (qaqh_protocol::BlockKind::ToolCall, _) => "tool_call",
        (qaqh_protocol::BlockKind::ToolResult, _) => "tool_result",
        (qaqh_protocol::BlockKind::System, _) => "system",
    };
    let payload_json = serde_json::to_string(block)
        .map_err(|error| DbError::Corrupt(format!("block {}: {error}", block.block_id)))?;
    Ok(db_store::timeline::NewBlock {
        block_id: block.block_id.as_str().to_string(),
        session_id: session_id.to_string(),
        turn_id: block.turn_id.as_ref().map(|turn| turn.as_str().to_string()),
        kind: kind.to_string(),
        text: None,
        call_id: block
            .tool_call_id
            .as_ref()
            .map(|call| call.as_str().to_string()),
        payload_json,
    })
}
