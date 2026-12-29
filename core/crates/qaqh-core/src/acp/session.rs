use super::*;
use super::render::*;
use std::path::PathBuf;
use agent_client_protocol::v1::schema::{
    Content, ContentBlock, TextContent, ToolCall as AcpToolCall, ToolCallContent,
    ToolCallId as AcpToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields,
};
use qaqh_protocol::{
    ToolCallStatus as V3ToolCallStatus, ToolCallView,
};
impl Session {

    pub(super) async fn tool_arguments_delta(
        &self,
        call_id: &str,
        tool_name: &str,
        delta: &str,
        lines_added: Option<u32>,
        lines_removed: Option<u32>,
        description: Option<&str>,
        target_summary: Option<&str>,
        args_complete: bool,
    ) -> CardUpdate {
        let mut tools = self.tools.lock().await;
        let record = tools.entry(call_id.to_string()).or_default();
        record.args.push_str(delta);
        if let (Some(added), Some(removed)) = (lines_added, lines_removed) {
            let title = format!("{tool_name} +{added} −{removed} lines");
            if record.progress_title == title {
                return CardUpdate::None;
            }
            record.progress_title = title.clone();
            let fresh = !record.established;
            record.established = true;
            drop(tools);
            return if fresh {
                CardUpdate::Call(
                    AcpToolCall::new(AcpToolCallId::new(call_id.to_string()), title)
                        .name(tool_name.to_string())
                        .kind(tool_kind(tool_name))
                        .status(ToolCallStatus::Pending),
                )
            } else {
                CardUpdate::Update(ToolCallUpdate::new(
                    AcpToolCallId::new(call_id.to_string()),
                    ToolCallUpdateFields::new().title(title),
                ))
            };
        }
        if args_complete {
            let args_value = serde_json::from_str::<serde_json::Value>(&record.args).ok();
            let title = tool_title(tool_name, description, target_summary);
            if !record.established {
                record.established = true;
                let mut call =
                    AcpToolCall::new(AcpToolCallId::new(call_id.to_string()), title)
                        .name(tool_name.to_string())
                        .kind(tool_kind(tool_name))
                        .status(ToolCallStatus::Pending);
                if let Some(args) = args_value {
                    call = call.raw_input(args);
                }
                drop(tools);
                return CardUpdate::Call(call);
            }
            if record.progress_title != title {
                record.progress_title = title.clone();
                let mut fields = ToolCallUpdateFields::new().title(title);
                if let Some(args) = args_value {
                    fields = fields.raw_input(args);
                }
                drop(tools);
                return CardUpdate::Update(ToolCallUpdate::new(
                    AcpToolCallId::new(call_id.to_string()),
                    fields,
                ));
            }
        }
        CardUpdate::None
    }

    pub(super) async fn tool_updated(&self, call: &ToolCallView, client: &Client) -> CardUpdate {
        let key = call.tool_call_id.to_string();
        match call.status {
            V3ToolCallStatus::Pending => {
                let args_value = inline_args(call.args.as_ref());
                let title = tool_title(
                    &call.tool_name,
                    call.description.as_deref(),
                    call.target_summary.as_deref(),
                );
                let mut tools = self.tools.lock().await;
                let Some(record) = tools.get_mut(&key) else {

                    tools.insert(
                        key.clone(),
                        ToolStream {
                            established: true,
                            title_finalized: true,
                            ..Default::default()
                        },
                    );
                    drop(tools);
                    let mut card = AcpToolCall::new(AcpToolCallId::new(key), title)
                        .name(call.tool_name.clone())
                        .kind(tool_kind(&call.tool_name))
                        .status(ToolCallStatus::Pending);
                    if let Some(args) = args_value {
                        card = card.raw_input(args);
                    }
                    return CardUpdate::Call(card);
                };
                if record.title_finalized {
                    return CardUpdate::None;
                }
                record.title_finalized = true;
                if let Some(args) = args_value.as_ref() {
                    record.args = args.to_string();
                }
                drop(tools);
                let mut fields = ToolCallUpdateFields::new()
                    .title(title)
                    .kind(tool_kind(&call.tool_name))
                    .status(ToolCallStatus::Pending);
                if let Some(args) = args_value {
                    fields = fields.raw_input(args);
                }
                CardUpdate::Update(ToolCallUpdate::new(AcpToolCallId::new(key), fields))
            }
            V3ToolCallStatus::Running => CardUpdate::Update(ToolCallUpdate::new(
                AcpToolCallId::new(key),
                ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
            )),

            V3ToolCallStatus::AwaitingInteraction | V3ToolCallStatus::Cancelling => {
                CardUpdate::None
            }
            terminal => {
                let declared = {
                    let mut tools = self.tools.lock().await;
                    tools.remove(&key).is_some()
                };
                if !declared {
                    return CardUpdate::None;
                }
                let mut text = resolve_output(client, call.output.as_ref()).await;
                if call.output_truncated {
                    text.push_str("\n(output truncated by QAQHarness)");
                }
                let (status, failure) = match terminal {
                    V3ToolCallStatus::Succeeded => (ToolCallStatus::Completed, None),
                    V3ToolCallStatus::Failed => (ToolCallStatus::Failed, Some("failed".to_owned())),
                    V3ToolCallStatus::Cancelled => {
                        (ToolCallStatus::Failed, Some("cancelled".to_owned()))
                    }
                    _ => (ToolCallStatus::Failed, Some("interrupted".to_owned())),
                };
                if let Some(failure) = failure {
                    if text.is_empty() {
                        text = failure;
                    } else {
                        text = format!("{failure}\n{text}");
                    }
                }
                let mut fields = ToolCallUpdateFields::new().status(status);
                if let Some(delta) = &call.code_delta {
                    let mut title =
                        format!("+{} −{} lines", delta.lines_added, delta.lines_removed);
                    if delta.files_created > 0 {
                        title.push_str(&format!(", {} created", delta.files_created));
                    }
                    if delta.files_deleted > 0 {
                        title.push_str(&format!(", {} deleted", delta.files_deleted));
                    }
                    if let Some(file) = &delta.file {
                        title.push_str(&format!(" ({file})"));
                        fields =
                            fields.locations(vec![ToolCallLocation::new(PathBuf::from(file))]);
                    }
                    fields = fields.title(title);
                }
                if !text.is_empty() {
                    fields = fields.content(vec![ToolCallContent::Content(Content::new(
                        ContentBlock::Text(TextContent::new(
                            output_tail(&text, OUTPUT_TAIL_LIMIT).to_owned(),
                        )),
                    ))]);
                }
                CardUpdate::Update(ToolCallUpdate::new(AcpToolCallId::new(key), fields))
            }
        }
    }
}
