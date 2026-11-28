//! 模型投影边界的工具输出载荷（v4.10 P5-4：`ToolResult` 七层信封的瘦身后继）。
//!
//! 职责收敛：模型上下文重建（`assemble_messages`）与 provider 线缆投影
//! （gate 四端点）只需要「成败、模型可见正文、截断标记、错误码面、行差与
//! 工具图」。历史信封的 `data` / `display` / `metrics` / `context` /
//! `continuation` / `output_ref` 在 v3 结算面（`ToolArtifact` →
//! `ToolArtifactView` / `ToolFailureView`）与 SQLite `view_postcard` 接管后
//! 已无读者，物理删除（见 ADR-0050 §决策 3/5）。

use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

/// 工具执行状态词表（五态;`status` 是唯一执行真值,不得从文本形状反推）。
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

/// 结构化错误对象（canonical `code` / `message` / `retryable`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ToolError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// 工具产出的图片附件（base64 载荷,无 `data:` 前缀）。
///
/// 绝不进模型正文投影——gate 在请求构建期把它降级为 provider 原生媒体块。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ToolImage {
    pub mime_type: String,
    /// Raw base64 payload (no `data:` prefix).
    pub data: String,
}

/// 工具输出的模型投影载荷（`ContentBlock::ToolResult` 的唯一载体）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ToolOutputPayload {
    pub status: ToolStatus,
    /// 模型可见投影正文。
    pub text: String,
    /// 正文是否被截断（`render_xml_envelope` 出 `truncated="true"` 属性）。
    #[serde(default)]
    pub truncated: bool,
    /// 失败时的 canonical 错误对象；成功恒 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ToolError>,
    /// 展示平面的 unified diff（文件修改类工具）。绝不进模型投影正文——
    /// 只供 V3 结算面（`CodeDeltaView` 兜底）消费。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// 工具图（`read_image` 等）。与兄弟 `ImageRef` 块同源,投影层按需去重。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolImage>,
}

impl ToolOutputPayload {
    /// 成功结果（默认截断上限由调用方负责,载荷本身不再二次折叠）。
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

    /// 失败结果（canonical `tool_error` 码,正文即错误文案）。
    pub fn error(text: impl Into<String>) -> Self {
        let text = text.into();
        Self::error_with("tool_error", text.clone(), false, None)
    }

    /// 带结构化错误对象的成功/失败结果。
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
            error: Some(ToolError {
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

    /// 模型可见投影正文（fold/缓存指纹口径）。
    pub fn model_text(&self) -> &str {
        &self.text
    }

    /// 套用工具侧折叠结果：替换模型文本并标记截断（`fold_tool_results` 唯一口）。
    pub fn set_model_projection(&mut self, text: String, truncated: bool) {
        self.text = text;
        self.truncated = truncated;
    }

    /// Estimate owned heap bytes and payload categories without serializing
    /// (Message::memory_usage_estimate 的载荷分量)。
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

    /// provider 线缆的 XML 信封（gate 四端点共用;属性区词表逐字节冻结）。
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

    /// 线缆信封冻结钉：状态/错误码属性与正文回退逐字节不变。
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
