
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Ok,
    Error,
    Partial,
    Backgrounded,
    Cancelled,
}

impl ToolStatus {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Ok | Self::Backgrounded)
    }

    pub fn is_failure(self) -> bool {
        matches!(self, Self::Error | Self::Partial | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPayloadError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolImage {
    pub mime_type: String,

    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutputPayload {
    pub status: ToolStatus,

    pub text: String,

    #[serde(default)]
    pub truncated: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ToolPayloadError>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolImage>,
}

impl ToolOutputPayload {

    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Ok,
            text: text.into(),
            truncated: false,
            error: None,
            diff: None,
            images: Vec::new(),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        let text = text.into();
        Self::error_with("tool_error", text.clone(), false, None)
    }

    pub fn error_with(
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        hint: Option<String>,
    ) -> Self {
        let message = message.into();
        Self {
            status: ToolStatus::Error,
            text: message.clone(),
            truncated: false,
            error: Some(ToolPayloadError {
                code: code.into(),
                message,
                retryable,
                hint,
            }),
            diff: None,
            images: Vec::new(),
        }
    }

    pub fn with_image(mut self, mime_type: impl Into<String>, data: impl Into<String>) -> Self {
        self.images.push(ToolImage {
            mime_type: mime_type.into(),
            data: data.into(),
        });
        self
    }

    pub fn with_diff(mut self, diff: impl Into<String>) -> Self {
        self.diff = Some(diff.into());
        self
    }

    pub fn is_success(&self) -> bool {
        self.status.is_success()
    }

    pub fn model_text(&self) -> &str {
        &self.text
    }

    pub fn set_model_projection(&mut self, text: String, truncated: bool) {
        self.text = text;
        self.truncated = truncated;
    }

    /// Plain tool content for wire formats without a dedicated `is_error` field.
    /// Successful results pass through bare text; non-ok states carry a minimal header.
    pub fn render_chat_tool_content(&self) -> String {
        if self.status == ToolStatus::Ok {
            return self.text.clone();
        }
        let header = match self.status {
            ToolStatus::Ok => unreachable!(),
            ToolStatus::Error => match &self.error {
                Some(error) if error.retryable => format!("[error: {} retryable]", error.code),
                Some(error) => format!("[error: {}]", error.code),
                None => "[error]".to_string(),
            },
            ToolStatus::Partial => "[partial]".to_string(),
            ToolStatus::Backgrounded => "[backgrounded]".to_string(),
            ToolStatus::Cancelled => "[cancelled]".to_string(),
        };
        let mut body = self.text.trim_end().to_string();
        if body.is_empty()
            && let Some(error) = &self.error
        {
            body = error.message.clone();
        }
        if body.is_empty() {
            header
        } else {
            format!("{header}\n{body}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_tool_content_drops_ok_envelope_and_keeps_minimal_status() {
        let ok = ToolOutputPayload::ok("body");
        assert_eq!(ok.render_chat_tool_content(), "body");

        let ok_empty = ToolOutputPayload::ok("");
        assert_eq!(ok_empty.render_chat_tool_content(), "");

        let err = ToolOutputPayload::error_with("permission_denied", "", true, None);
        assert_eq!(
            err.render_chat_tool_content(),
            "[error: permission_denied retryable]"
        );

        let err_with_msg = ToolOutputPayload::error_with("no_match", "anchor missing", false, None);
        assert_eq!(
            err_with_msg.render_chat_tool_content(),
            "[error: no_match]\nanchor missing"
        );
    }

    #[test]
    fn status_is_the_only_execution_truth() {
        assert!(ToolOutputPayload::ok("x").is_success());
        assert!(!ToolOutputPayload::error("x").is_success());
        assert!(ToolStatus::Backgrounded.is_success());
        assert!(ToolStatus::Cancelled.is_failure());
    }
}
