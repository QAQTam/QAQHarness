//! 行内胶囊的字形尺寸与基线度量，与 `gpui-base` 原生行内代码盒模型对齐。

use gpui_kit::base::text::InlineRenderContext;
use gpui_kit::{Pixels, SharedString, Window};

/// 与 `gpui-base` 原生行内代码一致的字号缩放比例。
pub(crate) const INLINE_CODE_FONT_SCALE: f32 = 0.875;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlinePillMetrics {
    pub font_size: Pixels,
    pub ascent: Pixels,
    pub descent: Pixels,
}

impl InlinePillMetrics {
    pub(crate) fn glyph_height(self) -> Pixels {
        self.ascent + self.descent
    }

    /// 图标位于胶囊边框外侧时的基线偏移（如 `markdown.rs` 的源码链接行）。
    pub(crate) fn baseline_with_sibling_icon(
        self,
        vertical_inset: Pixels,
        icon_height: Pixels,
    ) -> Pixels {
        let pill_height = self.glyph_height() + vertical_inset * 2.;
        let row_height = pill_height.max(icon_height);
        let top_offset = ((row_height - pill_height) / 2.).max(Pixels::ZERO);
        top_offset + vertical_inset + self.ascent
    }

    /// 图标位于胶囊边框内侧时的基线偏移（如 `github/card.rs` 的 GitHub 胶囊）。
    pub(crate) fn baseline_with_inner_icon(
        self,
        vertical_inset: Pixels,
        icon_height: Pixels,
    ) -> Pixels {
        let glyph_height = self.glyph_height();
        let top_offset = ((icon_height - glyph_height) / 2.).max(Pixels::ZERO);
        vertical_inset + top_offset + self.ascent
    }
}

fn sanitize_single_line(text: &str) -> SharedString {
    if text.contains(['\r', '\n']) {
        text.replace(['\r', '\n'], " ").into()
    } else {
        SharedString::from(text.to_owned())
    }
}

pub(crate) fn measure(
    text: &str,
    font_size: Pixels,
    font_family: Option<SharedString>,
    context: &InlineRenderContext,
    window: &Window,
) -> InlinePillMetrics {
    let single_line = sanitize_single_line(text);
    let mut run = context.text_style().to_run(single_line.len());
    if let Some(family) = font_family {
        run.font.family = family;
    }
    let shaped = window
        .text_system()
        .shape_line(single_line, font_size, &[run], None);
    InlinePillMetrics {
        font_size,
        ascent: shaped.ascent,
        descent: shaped.descent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::px;

    #[test]
    fn code_pill_metrics_match_native_inline_code_box_without_leading() {
        let metrics = InlinePillMetrics {
            font_size: px(14. * INLINE_CODE_FONT_SCALE),
            ascent: px(11.),
            descent: px(3.),
        };
        assert_eq!(metrics.font_size, px(12.25));
        assert_eq!(metrics.glyph_height(), px(14.));
        assert_eq!(metrics.baseline_with_sibling_icon(px(2.), px(13.)), px(13.));
        assert_eq!(metrics.baseline_with_sibling_icon(px(2.), px(22.)), px(15.));
        assert_eq!(metrics.baseline_with_inner_icon(px(2.), px(12.)), px(13.));
        assert_eq!(metrics.baseline_with_inner_icon(px(2.), px(18.)), px(15.));
    }

    #[test]
    fn sanitize_single_line_replaces_line_breaks() {
        assert_eq!(sanitize_single_line("a\nb\rc").as_ref(), "a b c");
        assert_eq!(
            sanitize_single_line("TitleBar.cpp:248").as_ref(),
            "TitleBar.cpp:248"
        );
    }
}
