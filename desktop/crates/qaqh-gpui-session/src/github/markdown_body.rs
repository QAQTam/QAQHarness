//! GitHub 工作台正文。复用会话 Markdown，不走对话行宽外扩，原始 HTML 保持关闭。

use std::sync::Arc;

use gpui_kit::base::text::MarkdownExtensions;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, SharedString, WeakEntity, div};
use qaqh_gpui_kit::settings::Typography;
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

pub(super) struct MdHost {
    extensions: Arc<MarkdownExtensions>,
    session: WeakEntity<SessionStore>,
    ty: Typography,
}

impl MdHost {
    pub(super) fn capture(store: &SessionStore, cx: &mut Context<SessionStore>) -> Self {
        Self {
            extensions: store.md_extensions.clone(),
            session: cx.weak_entity(),
            ty: qaqh_gpui_kit::settings::get(cx).typography(),
        }
    }

    pub(super) fn render(
        &self,
        id: impl Into<SharedString>,
        source: &str,
        t: &Palette,
    ) -> AnyElement {
        div()
            .w_full()
            .min_w_0()
            .child(crate::markdown::render_document(
                id,
                source,
                &self.extensions,
                self.session.clone(),
                t,
                &self.ty,
            ))
            .into_any_element()
    }
}
