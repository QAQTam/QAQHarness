//! 附件拖放、剪贴板粘贴、多文件并发上传状态、文件名索引与图片灯箱。
//!
//! 分流策略：
//! - 图片（外部拖入 / 剪贴板截图 / 文件选择器）一律上传真字节 Blob；
//! - 外部拖入或粘贴的文本/代码文件与目录一律插入路径引用（工作区内优先 `@rel/path`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, ImageFormat, KeyDownEvent, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use qaqh_gpui_kit::kit::RADIUS_CONTROL;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{ContentHash, ContentRef, ImageRefView};

use crate::store::SessionStore;

/// 单会话附件交互状态（收拢在独立模块，避免向 `store.rs` 散落多字段）。
#[derive(Default)]
pub struct AttachmentState {
    pending_count: usize,
    draft_names: HashMap<ContentHash, String>,
    pub lightbox: Option<ImageRefView>,
}

impl AttachmentState {
    pub fn is_pending(&self) -> bool {
        self.pending_count > 0
    }

    pub fn pending_count(&self) -> usize {
        self.pending_count
    }

    pub fn begin_upload(&mut self) {
        self.pending_count = self.pending_count.saturating_add(1);
    }

    pub fn finish_upload(&mut self) {
        self.pending_count = self.pending_count.saturating_sub(1);
    }

    pub fn record_name(&mut self, hash: ContentHash, name: String) {
        if !name.trim().is_empty() {
            self.draft_names.insert(hash, name);
        }
    }

    pub fn display_name(&self, hash: &ContentHash) -> Option<&str> {
        self.draft_names.get(hash).map(String::as_str)
    }

    pub fn draft_names(&self) -> &HashMap<ContentHash, String> {
        &self.draft_names
    }

    pub fn open_lightbox(&mut self, image: ImageRefView) {
        self.lightbox = Some(image);
    }

    pub fn close_lightbox(&mut self) -> bool {
        self.lightbox.take().is_some()
    }
}

pub(crate) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
        })
}

pub(crate) fn image_ext(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

/// 规范化拖入路径：工作区内优先 `@rel/path`；含空白字符时加双引号。
pub(crate) fn format_dropped_path(path: &Path, workspace_root: Option<&Path>) -> String {
    let display = if let Some(root) = workspace_root {
        if let Ok(rel) = path.strip_prefix(root) {
            rel.to_string_lossy().replace('\\', "/")
        } else if let (Ok(canon_path), Ok(canon_root)) =
            (std::fs::canonicalize(path), std::fs::canonicalize(root))
            && let Ok(rel) = canon_path.strip_prefix(&canon_root)
        {
            rel.to_string_lossy().replace('\\', "/")
        } else {
            path.to_string_lossy().into_owned()
        }
    } else {
        path.to_string_lossy().into_owned()
    };
    let display = if display.is_empty() {
        ".".to_string()
    } else {
        display
    };
    if display.chars().any(char::is_whitespace) {
        format!("@\"{display}\"")
    } else {
        format!("@{display}")
    }
}

pub(crate) fn append_paths_with_spacing(existing: &str, tokens: &[String]) -> String {
    let joined = tokens.join(" ");
    if joined.is_empty() {
        return existing.to_string();
    }
    if existing.is_empty() {
        return format!("{joined} ");
    }
    let sep = if existing.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{existing}{sep}{joined} ")
}

pub(crate) fn enqueue_file_upload(store: &mut SessionStore, path: PathBuf) {
    store.attachment_state.begin_upload();
    if store
        .requests()
        .unbounded_send(BridgeRequest::AttachFile {
            session_id: store.session_id.clone(),
            path,
        })
        .is_err()
    {
        store.attachment_state.finish_upload();
        store.operation_error = Some("连接已关闭".into());
    }
}

pub(crate) fn enqueue_bytes_upload(
    store: &mut SessionStore,
    bytes: Arc<[u8]>,
    display_name: Option<String>,
) {
    store.attachment_state.begin_upload();
    if store
        .requests()
        .unbounded_send(BridgeRequest::AttachBytes {
            session_id: store.session_id.clone(),
            bytes,
            display_name,
        })
        .is_err()
    {
        store.attachment_state.finish_upload();
        store.operation_error = Some("连接已关闭".into());
    }
}

/// 计算 composer / 时间线文件 chip 标签：优先显示本地登记的原始文件名。
pub(crate) fn file_chip_label(
    reference: &ContentRef,
    names: &HashMap<ContentHash, String>,
) -> String {
    match reference {
        ContentRef::Inline { text } => text.chars().take(16).collect(),
        ContentRef::Windowed { total_bytes, .. } => format!("尾窗 {total_bytes} B"),
        ContentRef::Blob { hash, len } => match names.get(hash).map(String::as_str) {
            Some(name) => format!("{name} · {}", format_bytes(*len)),
            None => format!("{}… · {}", &hash.to_hex()[..10], format_bytes(*len)),
        },
    }
}

pub(crate) fn format_bytes(len: u64) -> String {
    if len >= 1024 * 1024 {
        format!("{:.1} MiB", len as f64 / (1024.0 * 1024.0))
    } else if len >= 1024 {
        format!("{:.1} KiB", len as f64 / 1024.0)
    } else {
        format!("{len} B")
    }
}

/// 无宿主依赖的图片放大灯箱（会话页与主页共用；Esc 或点击背景关闭）。
pub fn render_lightbox(
    image: &ImageRefView,
    bytes: Option<Arc<[u8]>>,
    display_name: Option<&str>,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    t: &Palette,
) -> AnyElement {
    let label = display_name
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} · {}", image.mime_type, format_bytes(image.len)));
    let copy_hash = image.hash.to_hex();
    let on_esc = on_close.clone();
    let on_backdrop = on_close.clone();
    div()
        .id("image-lightbox-overlay")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .p_6()
        .bg(t.scrim)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                on_esc(window, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(window, cx);
        })
        .child(
            div()
                .id("image-lightbox-card")
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(RADIUS_CONTROL))
                .bg(t.card)
                .border_1()
                .border_color(t.border_subtle)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(qaqh_gpui_render::media::lightbox(image, bytes))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .id("image-lightbox-copy-hash")
                                        .p_1()
                                        .rounded(px(RADIUS_CONTROL))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.hover))
                                        .on_click(move |_, _, cx: &mut App| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_hash.clone(),
                                            ));
                                        })
                                        .child(
                                            Icon::new(IconName::Copy)
                                                .with_size(Size::XSmall)
                                                .text_color(t.dim),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("image-lightbox-close")
                                        .p_1()
                                        .rounded(px(RADIUS_CONTROL))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.hover))
                                        .on_click(move |_, window, cx| {
                                            on_close(window, cx);
                                        })
                                        .child(
                                            Icon::new(IconName::X)
                                                .with_size(Size::XSmall)
                                                .text_color(t.dim),
                                        ),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

/// 时间线图片点击放大灯箱（Esc 或点击背景关闭）。
pub(crate) fn image_lightbox(
    store: &SessionStore,
    cx: &mut Context<SessionStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let image = store.attachment_state.lightbox.as_ref()?;
    let bytes = store.blobs.get(&image.hash);
    let display_name = store.attachment_state.display_name(&image.hash);
    let weak = cx.weak_entity();
    Some(render_lightbox(
        image,
        bytes,
        display_name,
        move |_, cx| {
            let _ = weak.update(cx, |store, cx| {
                if store.attachment_state.close_lightbox() {
                    cx.notify();
                }
            });
        },
        t,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_images_and_formats_workspace_paths() {
        assert!(is_image_path(Path::new("/tmp/a.PNG")));
        assert!(is_image_path(Path::new("shot.webp")));
        assert!(!is_image_path(Path::new("notes.md")));
        assert!(!is_image_path(Path::new("src/main.rs")));

        let root = Path::new("/disk02/QAQHarness");
        assert_eq!(
            format_dropped_path(
                Path::new("/disk02/QAQHarness/desktop/src/main.rs"),
                Some(root)
            ),
            "@desktop/src/main.rs"
        );
        assert_eq!(
            format_dropped_path(Path::new("/tmp/my doc.md"), Some(root)),
            "@\"/tmp/my doc.md\""
        );
    }

    #[test]
    fn appends_paths_with_clean_spacing_and_tracks_concurrent_uploads() {
        let tokens = vec!["@a.rs".to_string(), "@b.md".to_string()];
        assert_eq!(append_paths_with_spacing("", &tokens), "@a.rs @b.md ");
        assert_eq!(
            append_paths_with_spacing("看看", &tokens),
            "看看 @a.rs @b.md "
        );
        assert_eq!(
            append_paths_with_spacing("看看 ", &tokens),
            "看看 @a.rs @b.md "
        );

        let mut state = AttachmentState::default();
        assert!(!state.is_pending());
        state.begin_upload();
        state.begin_upload();
        assert_eq!(state.pending_count(), 2);
        state.finish_upload();
        assert!(state.is_pending());
        state.finish_upload();
        assert!(!state.is_pending());
        state.finish_upload();
        assert_eq!(state.pending_count(), 0);
    }
}
