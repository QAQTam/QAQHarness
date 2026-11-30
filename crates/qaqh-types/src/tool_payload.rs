
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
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
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ToolPayloadError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ToolImage {
    pub mime_type: String,

    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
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

    pub fn memory_usage_estimate(&self) -> crate::memory::MemoryUsageEstimate {
        let mut usage = crate::memory::MemoryUsageEstimate {
            heap_estimate_bytes: std::mem::size_of::<Self>() as u64,
            item_count: 1,
            ..crate::memory::MemoryUsageEstimate::default()
        };
        usage.add_string(&self.text, true);
        if let Some(diff) = &self.diff {
            usage.add_string(diff, true);
        }
        for image in &self.images {
            usage.heap_estimate_bytes = usage
                .heap_estimate_bytes
                .saturating_add(std::mem::size_of::<ToolImage>() as u64);
            usage.add_string(&image.mime_type, false);
            usage.add_image_string(&image.data);
        }
        if let Some(error) = &self.error {
            usage.add_string(&error.code, false);
            usage.add_string(&error.message, true);
        }
        usage
    }

    pub fn render_xml_envelope(&self) -> String {
        let status = match self.status {
            ToolStatus::Ok => "ok",
            ToolStatus::Error => "error",
            ToolStatus::Partial => "partial",
            ToolStatus::Backgrounded => "backgrounded",
            ToolStatus::Cancelled => "cancelled",
        };
        let mut out = format!("<qaqh_tool_result status=\"{status}\"");
        if self.truncated {
            out.push_str(" truncated=\"true\"");
        }
        if let Some(error) = &self.error {
            out.push_str(&format!(" error_code=\"{}\"", error.code));
            if error.retryable {
                out.push_str(" retryable=\"true\"");
            }
        }
        out.push_str(">\n");
        let mut body = self.text.trim_end().to_string();
        if body.is_empty()
            && let Some(error) = &self.error
        {
            body = error.message.clone();
        }
        let body = body.replace("</qaqh_tool_result>", "<\\/qaqh_tool_result>");
        out.push_str(&body);
        out.push_str("\n</qaqh_tool_result>");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_envelope_shape_is_frozen() {
        let ok = ToolOutputPayload::ok("body");
        assert_eq!(
            ok.render_xml_envelope(),
            "<qaqh_tool_result status=\"ok\">\nbody\n</qaqh_tool_result>"
        );
        let err = ToolOutputPayload::error_with("permission_denied", "", true, None);
        assert_eq!(
            err.render_xml_envelope(),
            "<qaqh_tool_result status=\"error\" error_code=\"permission_denied\" retryable=\"true\">\n\n</qaqh_tool_result>"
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
