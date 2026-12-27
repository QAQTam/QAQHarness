use crate::error::{Error, Result};
use crate::types::{ChatRequest, ToolSpec};
use qaqh_tool_core::model::ProviderStateFormat;
use qaqh_tool_core::model::{Message, ContentPart, Role};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {

    OpenAiChat,

    OpenAiResponses,

    AnthropicMessages,

    GeminiGenerateContent,
}

impl Protocol {

    pub fn provider_state_format(self) -> ProviderStateFormat {
        match self {
            Self::OpenAiChat => ProviderStateFormat::OpenAiChat,
            Self::OpenAiResponses => ProviderStateFormat::OpenAiResponses,
            Self::AnthropicMessages => ProviderStateFormat::AnthropicMessages,
            Self::GeminiGenerateContent => ProviderStateFormat::GeminiGenerateContent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalRole {
    System,

    Developer,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanToolResultPolicy {

    Drop,

    DowngradeToUser,

    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingToolResultPolicy {

    Synthesize,

    DropToolCall,

    Error,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SystemPlacement {

    #[default]
    MergeIntoTop,

    FirstToTopRestInPlace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizeOptions {

    pub protocol: Protocol,

    pub developer_to_system: bool,

    pub custom_to_user: bool,

    pub orphan_tool_result: OrphanToolResultPolicy,

    pub missing_tool_result: MissingToolResultPolicy,

    pub merge_adjacent_same_role: bool,

    pub system_placement: SystemPlacement,

    pub preserve_foreign_reasoning: bool,
}

impl NormalizeOptions {

    pub fn for_protocol(protocol: Protocol) -> Self {
        let merge_adjacent_same_role = matches!(
            protocol,
            Protocol::AnthropicMessages | Protocol::GeminiGenerateContent
        );

        Self {
            protocol,
            developer_to_system: true,
            custom_to_user: true,
            orphan_tool_result: OrphanToolResultPolicy::Drop,
            missing_tool_result: MissingToolResultPolicy::Synthesize,
            merge_adjacent_same_role,
            preserve_foreign_reasoning: false,
            system_placement: SystemPlacement::MergeIntoTop,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedMessage {

    pub role: ExternalRole,

    pub parts: Vec<ContentPart>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedChat {

    pub system: Option<String>,

    pub messages: Vec<NormalizedMessage>,

    pub tools: Vec<ToolSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizeAction {

    DowngradedDeveloper,

    DowngradedCustomRole {

        role: String,
    },

    AssignedToolCallId {

        name: String,

        id: String,
    },

    FilledToolResultId {

        name: String,

        id: String,
    },

    ReconciledToolResultId {

        name: String,

        from: String,

        to: String,
    },

    FlattenedToolCallIntoText {

        name: String,
    },

    FlattenedToolResultIntoText {

        name: String,
    },

    DroppedOrphanToolResult {

        name: String,
    },

    SynthesizedMissingToolResult {

        call_id: String,

        name: String,
    },

    DroppedUnpairedToolCall {

        call_id: String,

        name: String,
    },

    DroppedForeignReasoning {

        format: ProviderStateFormat,

        expected: ProviderStateFormat,
    },

    DroppedForeignToolState {

        format: ProviderStateFormat,

        expected: ProviderStateFormat,
    },

    DroppedForeignTextState {

        format: ProviderStateFormat,

        expected: ProviderStateFormat,
    },

    DroppedForeignProviderItem {

        format: ProviderStateFormat,

        expected: ProviderStateFormat,
    },

    DroppedReasoningFromNonAssistant {

        role: ExternalRole,
    },

    MergedAdjacent {

        role: ExternalRole,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalizeReport {

    pub actions: Vec<NormalizeAction>,
}

impl NormalizeReport {

    pub fn is_clean(&self) -> bool {
        self.actions.is_empty()
    }

    pub fn stats(&self) -> NormalizeStats {
        let mut stats = NormalizeStats::default();
        for action in &self.actions {
            stats.total += 1;
            match action {
                NormalizeAction::DowngradedDeveloper => stats.downgraded_developer += 1,
                NormalizeAction::DowngradedCustomRole { .. } => {
                    stats.downgraded_custom_role += 1;
                }
                NormalizeAction::AssignedToolCallId { .. } => stats.assigned_tool_call_id += 1,
                NormalizeAction::FilledToolResultId { .. } => stats.filled_tool_result_id += 1,
                NormalizeAction::ReconciledToolResultId { .. } => {
                    stats.reconciled_tool_result_id += 1;
                }
                NormalizeAction::FlattenedToolCallIntoText { .. } => {
                    stats.flattened_tool_call += 1;
                }
                NormalizeAction::FlattenedToolResultIntoText { .. } => {
                    stats.flattened_tool_result += 1;
                }
                NormalizeAction::DroppedOrphanToolResult { .. } => {
                    stats.dropped_orphan_tool_result += 1;
                }
                NormalizeAction::SynthesizedMissingToolResult { .. } => {
                    stats.synthesized_missing_tool_result += 1;
                }
                NormalizeAction::DroppedUnpairedToolCall { .. } => {
                    stats.dropped_unpaired_tool_call += 1;
                }
                NormalizeAction::DroppedForeignReasoning { .. } => {
                    stats.dropped_foreign_reasoning += 1;
                }
                NormalizeAction::DroppedForeignToolState { .. } => {
                    stats.dropped_foreign_tool_state += 1;
                }
                NormalizeAction::DroppedForeignTextState { .. } => {
                    stats.dropped_foreign_text_state += 1;
                }
                NormalizeAction::DroppedForeignProviderItem { .. } => {
                    stats.dropped_foreign_provider_item += 1;
                }
                NormalizeAction::DroppedReasoningFromNonAssistant { .. } => {
                    stats.dropped_reasoning_from_non_assistant += 1;
                }
                NormalizeAction::MergedAdjacent { .. } => stats.merged_adjacent += 1,
            }
        }
        stats
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NormalizeStats {

    pub total: u32,

    pub downgraded_developer: u32,

    pub downgraded_custom_role: u32,

    pub assigned_tool_call_id: u32,

    pub filled_tool_result_id: u32,

    pub reconciled_tool_result_id: u32,

    pub flattened_tool_call: u32,

    pub flattened_tool_result: u32,

    pub dropped_orphan_tool_result: u32,

    pub synthesized_missing_tool_result: u32,

    pub dropped_unpaired_tool_call: u32,

    pub dropped_foreign_reasoning: u32,

    pub dropped_foreign_tool_state: u32,

    pub dropped_foreign_text_state: u32,

    pub dropped_foreign_provider_item: u32,

    pub dropped_reasoning_from_non_assistant: u32,

    pub merged_adjacent: u32,
}

impl NormalizeStats {

    pub const fn is_clean(self) -> bool {
        self.total == 0
    }
}

#[derive(Debug, Clone)]
struct PendingCall {
    id: String,
    name: String,
    message_index: usize,
    fulfilled: bool,

    synthetic: bool,
    native: bool,
}

pub fn normalize(
    request: &ChatRequest,
    protocol: Protocol,
) -> Result<(NormalizedChat, NormalizeReport)> {
    normalize_with_options(request, NormalizeOptions::for_protocol(protocol))
}

pub fn normalize_with_options(
    request: &ChatRequest,
    options: NormalizeOptions,
) -> Result<(NormalizedChat, NormalizeReport)> {
    if request.messages.iter().any(|message| {
        message.role != Role::Assistant
            && message
                .parts
                .iter()
                .any(|part| matches!(part, ContentPart::NativeToolCall(_)))
    }) {
        return Err(Error::Normalize(
            "tool_identity_conflict: native calls require assistant role".into(),
        ));
    }
    if !request.tool_declarations.is_empty() {
        let mut declarations: Vec<_> = request
            .tools
            .iter()
            .cloned()
            .map(|tool| crate::types::ToolDeclaration::Tool { tool: tool.into() })
            .collect();
        declarations.extend(request.tool_declarations.iter().cloned());
        crate::types::validate_tool_declarations(&declarations)?;
        if options.protocol != Protocol::OpenAiResponses {
            return Err(Error::Unsupported(format!(
                "unsupported_tool_representation: native tool declarations require Responses, got {:?}",
                options.protocol
            )));
        }
    }
    let expected_reasoning_format = options.protocol.provider_state_format();
    let occupied_call_ids = request
        .messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            ContentPart::ToolCall(call) => call.id.clone(),
            ContentPart::NativeToolCall(call) => Some(call.call_id.clone()),
            _ => None,
        })
        .collect();
    let mut normalizer = Normalizer {
        options,
        report: NormalizeReport::default(),
        system: Vec::new(),
        messages: Vec::new(),
        pending_calls: Vec::new(),
        next_call_id: 1,
        occupied_call_ids,
        seen_call_ids: std::collections::HashSet::new(),
        seen_native_ids: std::collections::HashSet::new(),
        expected_reasoning_format,
        top_taken: false,
    };

    for message in &request.messages {
        normalizer.push(message)?;
    }
    normalizer.finish_pending_calls()?;
    normalizer.merge_adjacent_messages();

    Ok((
        NormalizedChat {
            system: normalizer.join_system(),
            messages: normalizer.messages,
            tools: request.tools.clone(),
        },
        normalizer.report,
    ))
}

struct Normalizer {
    options: NormalizeOptions,
    report: NormalizeReport,
    system: Vec<String>,
    messages: Vec<NormalizedMessage>,
    pending_calls: Vec<PendingCall>,
    next_call_id: u64,
    occupied_call_ids: std::collections::HashSet<String>,
    seen_call_ids: std::collections::HashSet<String>,
    seen_native_ids: std::collections::HashSet<String>,
    expected_reasoning_format: ProviderStateFormat,

    top_taken: bool,
}

impl Normalizer {
    fn push(&mut self, message: &Message) -> Result<()> {
        match &message.role {
            Role::System => {
                if self.options.system_placement == SystemPlacement::FirstToTopRestInPlace
                    && self.top_taken
                {
                    self.place_in_place(message, ExternalRole::System);
                    return Ok(());
                }
                if self.options.system_placement == SystemPlacement::FirstToTopRestInPlace {
                    self.top_taken = true;
                }
                self.push_system(message);
                Ok(())
            }
            Role::Developer => {
                if self.options.system_placement == SystemPlacement::FirstToTopRestInPlace {
                    self.place_in_place(message, ExternalRole::Developer);
                    return Ok(());
                }
                self.report
                    .actions
                    .push(NormalizeAction::DowngradedDeveloper);
                if self.options.developer_to_system {
                    self.push_system(message);
                } else {
                    self.push_user(message);
                }
                Ok(())
            }
            Role::Custom(role) => {
                self.report
                    .actions
                    .push(NormalizeAction::DowngradedCustomRole { role: role.clone() });
                if self.options.custom_to_user {
                    self.push_user(message);
                } else {
                    self.push_system(message);
                }
                Ok(())
            }
            Role::User => {
                self.finish_pending_calls()?;
                self.push_user(message);
                Ok(())
            }
            Role::Assistant => {
                self.finish_pending_calls()?;
                self.push_assistant(message)
            }
            Role::Tool => self.push_tool(message),
        }
    }

    fn push_system(&mut self, message: &Message) {
        self.report_non_assistant_reasoning(ExternalRole::System, &message.parts);
        let text = text_parts_joined(&message.parts);
        if !text.is_empty() {
            self.system.push(text);
        }
    }

    fn place_in_place(&mut self, message: &Message, role: ExternalRole) {
        self.report_non_assistant_reasoning(role.clone(), &message.parts);
        let parts = normalize_non_tool_parts(&message.parts, &mut self.report);
        if !parts.is_empty() {
            self.messages.push(NormalizedMessage { role, parts });
        }
    }

    fn push_user(&mut self, message: &Message) {
        self.report_non_assistant_reasoning(ExternalRole::User, &message.parts);
        let parts = normalize_non_tool_parts(&message.parts, &mut self.report);
        if !parts.is_empty() {
            self.messages.push(NormalizedMessage {
                role: ExternalRole::User,
                parts,
            });
        }
    }

    fn push_assistant(&mut self, message: &Message) -> Result<()> {
        let pending_start = self.pending_calls.len();
        let mut parts = Vec::new();

        for part in &message.parts {
            match part {
                ContentPart::Text {
                    text,
                    provider_state,
                } => {
                    let text = text.clone();
                    let mut provider_state = provider_state.clone();
                    if !self.options.preserve_foreign_reasoning
                        && let Some(state) = &provider_state
                        && state.format != self.expected_reasoning_format
                    {
                        self.report
                            .actions
                            .push(NormalizeAction::DroppedForeignTextState {
                                format: state.format.clone(),
                                expected: self.expected_reasoning_format.clone(),
                            });
                        provider_state = None;
                    }
                    parts.push(ContentPart::Text {
                        text,
                        provider_state,
                    });
                }
                ContentPart::ImageUrl { .. }
                | ContentPart::Image { .. }
                | ContentPart::ImageRef { .. }
                | ContentPart::WebSearchCall { .. } => parts.push(part.clone()),
                ContentPart::Reasoning(reasoning) => {
                    if !self.options.preserve_foreign_reasoning
                        && let Some(state) = &reasoning.state
                        && state.format != self.expected_reasoning_format
                    {
                        self.report
                            .actions
                            .push(NormalizeAction::DroppedForeignReasoning {
                                format: state.format.clone(),
                                expected: self.expected_reasoning_format.clone(),
                            });
                        continue;
                    }
                    parts.push(ContentPart::Reasoning(reasoning.clone()));
                }
                ContentPart::ToolCall(call) => {
                    let mut call = call.clone();
                    if !self.options.preserve_foreign_reasoning
                        && let Some(state) = &call.provider_state
                        && state.format != self.expected_reasoning_format
                    {
                        self.report
                            .actions
                            .push(NormalizeAction::DroppedForeignToolState {
                                format: state.format.clone(),
                                expected: self.expected_reasoning_format.clone(),
                            });
                        call.provider_state = None;
                    }
                    let mut synthetic_id = false;
                    if call.id.is_none() {
                        let id = loop {
                            let id = format!("call_{}", self.next_call_id);
                            self.next_call_id += 1;
                            if self.occupied_call_ids.insert(id.clone()) {
                                break id;
                            }
                        };
                        call.id = Some(id.clone());
                        synthetic_id = true;
                        self.report
                            .actions
                            .push(NormalizeAction::AssignedToolCallId {
                                name: call.name.clone(),
                                id: id.clone(),
                            });
                    }

                    let id = call.id.clone().expect("id was assigned above");
                    if id.trim().is_empty() || !self.seen_call_ids.insert(id.clone()) {
                        return Err(Error::Normalize(
                            "tool call IDs must be non-empty and unique".into(),
                        ));
                    }
                    self.pending_calls.push(PendingCall {
                        id: id.clone(),
                        name: call.name.clone(),

                        message_index: usize::MAX,
                        fulfilled: false,
                        synthetic: synthetic_id,
                        native: false,
                    });
                    parts.push(ContentPart::ToolCall(call));
                }
                ContentPart::NativeToolCall(call) => {
                    if self.options.protocol != Protocol::OpenAiResponses {
                        return Err(Error::Unsupported("unsupported_tool_representation: native tool history requires Responses".into()));
                    }
                    call.validate_completed()
                        .map_err(|code| Error::InvalidRequest(code.into()))?;
                    if !self.seen_call_ids.insert(call.call_id.clone()) {
                        return Err(Error::Normalize(
                            "tool_identity_conflict: duplicate call_id".into(),
                        ));
                    }
                    self.seen_native_ids.insert(call.call_id.clone());
                    self.pending_calls.push(PendingCall {
                        id: call.call_id.clone(),
                        name: call.name.clone(),
                        message_index: usize::MAX,
                        fulfilled: false,
                        synthetic: false,
                        native: true,
                    });
                    parts.push(part.clone());
                }
                ContentPart::ToolResult { name, result, .. } => {
                    self.handle_orphan_tool_result(
                        name.as_deref().unwrap_or(""),
                        &result.text,
                    )?;
                }
                ContentPart::ServerItem(item) => {
                    if item.provider_state.format == ProviderStateFormat::OpenAiResponses
                        && matches!(
                            item.provider_state
                                .data
                                .get("type")
                                .and_then(serde_json::Value::as_str),
                            Some(
                                "custom_tool_call"
                                    | "function_call"
                                    | "custom_tool_call_output"
                                    | "function_call_output"
                            )
                        )
                    {
                        return Err(Error::Normalize("unsupported_tool_representation: client tool calls and results must use typed parts".into()));
                    }
                    if self.options.preserve_foreign_reasoning
                        || item.provider_state.format == self.expected_reasoning_format
                    {
                        parts.push(part.clone());
                    } else {
                        self.report
                            .actions
                            .push(NormalizeAction::DroppedForeignProviderItem {
                                format: item.provider_state.format.clone(),
                                expected: self.expected_reasoning_format.clone(),
                            });
                    }
                }
            }
        }

        if !parts.is_empty() {
            let message_index = self.messages.len();
            self.messages.push(NormalizedMessage {
                role: ExternalRole::Assistant,
                parts,
            });
            for pending in &mut self.pending_calls[pending_start..] {
                pending.message_index = message_index;
            }
        }

        Ok(())
    }

    fn push_tool(&mut self, message: &Message) -> Result<()> {
        self.report_non_assistant_reasoning(ExternalRole::Tool, &message.parts);
        let mut accepted = Vec::new();

        for part in &message.parts {
            let ContentPart::ToolResult {
                tool_use_id,
                name,
                result,
            } = part
            else {
                continue;
            };
            let result_name = name
                .clone()
                .filter(|name| !name.is_empty())
                .or_else(|| message.name.clone())
                .unwrap_or_default();

            let Some(index) = self.find_pending_call(tool_use_id, &result_name) else {
                if self.pending_calls.iter().any(|call| call.native)
                    || (!tool_use_id.is_empty() && self.seen_native_ids.contains(tool_use_id))
                {
                    return Err(Error::Normalize(
                        "orphan_tool_result: native history requires explicit call_id pairing"
                            .into(),
                    ));
                }
                self.handle_orphan_tool_result(&result_name, &result.text)?;
                continue;
            };

            let pending = &mut self.pending_calls[index];
            pending.fulfilled = true;
            let call_id = pending.id.clone();
            let pending_name = pending.name.clone();

            let previous_id = (!tool_use_id.is_empty()).then(|| tool_use_id.clone());
            if previous_id.as_deref() != Some(call_id.as_str()) {
                self.report.actions.push(match previous_id {
                    None => NormalizeAction::FilledToolResultId {
                        name: result_name.clone(),
                        id: call_id.clone(),
                    },
                    Some(previous) => NormalizeAction::ReconciledToolResultId {
                        name: result_name.clone(),
                        from: previous,
                        to: call_id.clone(),
                    },
                });
            }
            accepted.push(ContentPart::ToolResult {
                tool_use_id: call_id,
                name: Some(pending_name),
                result: result.clone(),
            });
        }

        if !accepted.is_empty() {
            self.messages.push(NormalizedMessage {
                role: ExternalRole::Tool,
                parts: accepted,
            });
        }

        Ok(())
    }

    fn report_non_assistant_reasoning(&mut self, role: ExternalRole, parts: &[ContentPart]) {
        if parts.iter().any(|part| matches!(part, ContentPart::Reasoning(_))) {
            self.report
                .actions
                .push(NormalizeAction::DroppedReasoningFromNonAssistant { role });
        }
    }

    fn find_pending_call(&self, tool_use_id: &str, name: &str) -> Option<usize> {
        if !tool_use_id.is_empty() {
            if let Some(index) = self
                .pending_calls
                .iter()
                .position(|call| call.id == tool_use_id && !call.fulfilled)
            {
                return Some(index);
            }

            if self.seen_native_ids.contains(tool_use_id)
                || self
                    .pending_calls
                    .iter()
                    .any(|call| call.native && !call.fulfilled)
            {
                return None;
            }

            return self
                .pending_calls
                .iter()
                .position(|call| call.synthetic && call.name == name && !call.fulfilled);
        }

        self.pending_calls
            .iter()
            .position(|call| !call.native && call.name == name && !call.fulfilled)
    }

    fn handle_orphan_tool_result(&mut self, name: &str, content: &str) -> Result<()> {
        match self.options.orphan_tool_result {
            OrphanToolResultPolicy::Drop => {
                self.report
                    .actions
                    .push(NormalizeAction::DroppedOrphanToolResult {
                        name: name.to_string(),
                    });
                Ok(())
            }
            OrphanToolResultPolicy::DowngradeToUser => {
                self.messages.push(NormalizedMessage {
                    role: ExternalRole::User,
                    parts: vec![ContentPart::text(format!(
                        "Orphan tool result from `{name}`: {content}"
                    ))],
                });
                Ok(())
            }
            OrphanToolResultPolicy::Error => Err(Error::Normalize(format!(
                "tool result `{name}` has no matching assistant tool call"
            ))),
        }
    }

    fn finish_pending_calls(&mut self) -> Result<()> {
        let missing: Vec<(String, String, usize)> = self
            .pending_calls
            .iter()
            .filter(|call| !call.fulfilled)
            .map(|call| (call.id.clone(), call.name.clone(), call.message_index))
            .collect();

        if missing.is_empty() {
            self.pending_calls.clear();
            return Ok(());
        }

        if self
            .pending_calls
            .iter()
            .any(|call| call.native && !call.fulfilled)
        {
            return Err(Error::Normalize(
                "tool_call_incomplete: native tool result missing".into(),
            ));
        }

        match self.options.missing_tool_result {
            MissingToolResultPolicy::Synthesize => {
                let mut results = Vec::new();
                for (call_id, name, _) in missing {
                    self.report
                        .actions
                        .push(NormalizeAction::SynthesizedMissingToolResult {
                            call_id: call_id.clone(),
                            name: name.clone(),
                        });
                    results.push(ContentPart::ToolResult {
                        tool_use_id: call_id,
                        name: Some(name),
                        result: qaqh_tool_core::ToolOutputPayload::error("missing tool result"),
                    });
                }
                self.messages.push(NormalizedMessage {
                    role: ExternalRole::Tool,
                    parts: results,
                });
                self.pending_calls.clear();
                Ok(())
            }
            MissingToolResultPolicy::DropToolCall => {
                for (call_id, name, message_index) in missing {
                    if let Some(message) = self.messages.get_mut(message_index) {
                        message.parts.retain(|part| {
                            !matches!(
                                part,
                                ContentPart::ToolCall(call)
                                    if call.id.as_deref() == Some(call_id.as_str())
                            )
                        });
                    }
                    self.report
                        .actions
                        .push(NormalizeAction::DroppedUnpairedToolCall { call_id, name });
                }

                self.messages.retain(|message| !message.parts.is_empty());
                self.pending_calls.clear();
                Ok(())
            }
            MissingToolResultPolicy::Error => Err(Error::Normalize(format!(
                "{} assistant tool call(s) have no matching tool result",
                self.pending_calls.iter().filter(|c| !c.fulfilled).count()
            ))),
        }
    }

    fn merge_adjacent_messages(&mut self) {
        if !self.options.merge_adjacent_same_role {
            return;
        }

        let mut merged: Vec<NormalizedMessage> = Vec::with_capacity(self.messages.len());
        for message in self.messages.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.role == message.role
            {
                last.parts.extend(message.parts);
                self.report.actions.push(NormalizeAction::MergedAdjacent {
                    role: last.role.clone(),
                });
            } else {
                merged.push(message);
            }
        }
        self.messages = merged;
    }

    fn join_system(&self) -> Option<String> {
        if self.system.is_empty() {
            None
        } else {
            Some(self.system.join("\n\n"))
        }
    }
            }

fn text_parts_joined(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
            }

fn normalize_non_tool_parts(parts: &[ContentPart], report: &mut NormalizeReport) -> Vec<ContentPart> {
    parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text, .. } => Some(ContentPart::text(text)),
            ContentPart::ImageUrl { .. }
            | ContentPart::Image { .. }
            | ContentPart::ImageRef { .. }
            | ContentPart::WebSearchCall { .. } => Some(part.clone()),
            ContentPart::Reasoning(_) => None,
            ContentPart::ToolCall(call) => {
                report
                    .actions
                    .push(NormalizeAction::FlattenedToolCallIntoText {
                        name: call.name.clone(),
                    });
                Some(ContentPart::text(format!(
                    "Unpaired tool call `{}` with arguments {}",
                    call.name, call.arguments
                )))
            }
            ContentPart::NativeToolCall(_) => None,
            ContentPart::ToolResult { name, result, .. } => {
                let name = name.as_deref().unwrap_or("");
                report
                    .actions
                    .push(NormalizeAction::FlattenedToolResultIntoText {
                        name: name.to_string(),
                    });
                Some(ContentPart::text(format!(
                    "Orphan tool result from `{name}`: {}",
                    result.text
                )))
            }
            ContentPart::ServerItem(_) => None,
        })
        .collect()
            }
