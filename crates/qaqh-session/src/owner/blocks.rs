//! `SessionOwner` timeline / 交互 / 流式展示 / 工具声明 API(v4.10 P5-1)。
//!
//! 块载荷 = V3 `BlockView`;工具事件统一为 `ToolCallUpdated`(spec §2:
//! `ToolCallUpdated.call` 由结算直接构建,不中转旧契约)。

use qaqh_core_vocab::{AssistantBlockKind, BlockId, ContentRef, InteractionId, ToolCallId, TurnId};
use qaqh_ringing_v3::{
    BlockView, InteractionResolution, SessionEvent, ToolCallStatus, ToolCallView,
};

use crate::db::{self as db_store, DbError};

use super::lifecycle::SessionOwner;
use super::turns::pump_session_id;
use super::types::OwnerRequest;

impl SessionOwner {
    fn block_request(&self, block: BlockView) -> Result<OwnerRequest, DbError> {
        let row = timeline_block(&self.session_id, &block)?;
        Ok(Box::new(move |pump| {
            Box::pin(async move {
                let ord = pump
                    .db
                    .write(move |conn| db_store::timeline::append_block(conn, &row))
                    .await?;
                // 落库序号回填进 wire block:live `TimelineAppended` 与 bootstrap 同携
                // ord,客户端按 ord 排序而非到达序(重连丢帧后迟到的 seal 不再插到
                // 答案之后)。
                let mut block = block;
                block.ord = ord.max(0) as u64;
                pump.emit(SessionEvent::TimelineAppended {
                    session_id: pump_session_id(&pump)?,
                    block,
                });
                Ok(())
            })
        }))
    }

    /// Commit and publish a timeline block before returning.
    pub async fn append_block(&self, block: BlockView) -> Result<(), DbError> {
        self.submit_request(self.block_request(block)?).await
    }

    /// Enqueue a block before releasing synchronous input admission.
    pub fn queue_block(&self, block: BlockView) -> Result<(), DbError> {
        self.send_request(self.block_request(block)?);
        Ok(())
    }

    /// 交互升起:interaction 行 + `InteractionRequested` 事件。
    pub async fn interaction_requested(
        &self,
        interaction: qaqh_ringing_v3::InteractionView,
    ) -> Result<(), DbError> {
        let interaction_id = interaction.interaction_id.as_str().to_string();
        let payload_json = serde_json::to_string(&interaction)
            .map_err(|error| DbError::Corrupt(format!("interaction {interaction_id}: {error}")))?;
        let kind = match interaction.kind {
            qaqh_ringing_v3::InteractionKind::Permission => "permission",
            qaqh_ringing_v3::InteractionKind::Ask => "ask",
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
                    interaction,
                });
                Ok(())
            })
        })
        .await
    }

    /// 交互应答:pending → 终态,`InteractionResolved` 事件(未命中 pending 返回
    /// false)。`Abandoned` 变体对应库内 'cancelled' 状态。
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

    // ---- 流式展示(同步 API:provider 阻塞线程直接调用;不落库) ----

    /// 模型文本流式真增量片段（V3 契约：`AnswerDelta` / `ReasoningDelta` 均由
    /// 消费端与合帧总线按到达序 `push_str` 追加，调用方不得传入累计全文）。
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

    /// 工具参数流式片段(仅展示;不代表参数已合法或工具已执行)。
    /// 行差估算由 provider 侧随片段一起算好带上来,这里只做投影,不再数一遍。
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

    /// provider 请求正在重试(仅展示;不落库)。attempt/delay 原样透传 gate
    /// 侧策略;秒 → 毫秒换算在这里单点完成(V3 wire 是 delay_ms)。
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

    /// UserPromptSubmit hook 拒绝输入:prompt 不入库,reason 只给人看。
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

    // ---- 工具声明与状态迁移(回合循环侧;port 侧 lifecycle 接管 running 之后) ----

    /// 构建非终态 `ToolCallUpdated` 视图(declare/awaiting 两个写口共用)。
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

    /// 模型声明工具调用:pending 行落库 + `ToolCallUpdated(Pending)` 事件
    /// (实时订阅者据此获得工具身份与最终参数,与 bootstrap 视图同形状)。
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
                    .write(move |conn| db_store::tool_calls::upsert_tool_call(conn, &upsert))
                    .await?;
                pump.emit(SessionEvent::ToolCallUpdated {
                    session_id: pump_session_id(&pump)?,
                    call: view,
                });
                Ok(())
            })
        })
        .await
    }

    /// 权限/Ask 交互挂起:pending → awaiting_interaction(统一覆盖 permission、
    /// Ask、plan;具体种类由关联 InteractionView 表达)。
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

    /// 权限允许后回到 pending 待实际执行(spec §4.2 迁移表);
    /// 普通权限通过不提前宣称 running,必须等真正进入执行。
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

/// `BlockView` → 业务行:kind/tool_call_id 是查询用冗余列,与 wire 形式同写。
/// `text` 冗余正文副本停写(schema 20 的可空列):生产读取全走 payload_json。
/// 会话级系统块(压缩摘要,turn_id NULL)落 'compaction' 查询列,快照据此
/// 生成 `pinned_compaction`。
fn timeline_block(
    session_id: &str,
    block: &BlockView,
) -> Result<db_store::timeline::NewBlock, DbError> {
    let kind = match (block.kind, block.turn_id.as_ref()) {
        (_, None) if matches!(block.kind, qaqh_ringing_v3::BlockKind::System) => "compaction",
        (qaqh_ringing_v3::BlockKind::User, _) => "user",
        (qaqh_ringing_v3::BlockKind::Answer, _) => "answer",
        (qaqh_ringing_v3::BlockKind::Reasoning, _) => "reasoning",
        (qaqh_ringing_v3::BlockKind::ToolCall, _) => "tool_call",
        (qaqh_ringing_v3::BlockKind::ToolResult, _) => "tool_result",
        (qaqh_ringing_v3::BlockKind::System, _) => "system",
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
