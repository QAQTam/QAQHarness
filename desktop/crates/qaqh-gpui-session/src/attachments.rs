//! 附件拖放、剪贴板粘贴、多文件并发上传状态、文件名索引与图片灯箱。
//!
//! 分流策略：
//! - 图片（外部拖入 / 剪贴板截图 / 文件选择器）一律上传真字节 Blob；
//! - 外部拖入或粘贴的文本/代码文件与目录一律插入路径引用（工作区内优先 `@rel/path`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::{
    AnyElement, App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, ImageFormat,
    KeyDownEvent, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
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

fn image_ext(format: ImageFormat) -> &'static str {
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

fn workspace_root(store: &SessionStore) -> Option<PathBuf> {
    store
        .settings
        .as_ref()
        .and_then(|s| s.cwd.as_deref())
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from)
        .or_else(|| store.code_panel.local_root())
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

fn enqueue_bytes_upload(store: &mut SessionStore, bytes: Vec<u8>, display_name: Option<String>) {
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

/// 外部拖入/复制文件统一分流：图片上传真字节，文本与目录插入路径引用。
pub(crate) fn handle_external_paths(
    store: &mut SessionStore,
    paths: &[PathBuf],
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    let root = workspace_root(store);
    let mut path_tokens = Vec::new();
    for path in paths {
        if !path.is_dir() && is_image_path(path) {
            enqueue_file_upload(store, path.clone());
        } else {
            path_tokens.push(format_dropped_path(path, root.as_deref()));
        }
    }
    if !path_tokens.is_empty() {
        let current = store.composer.read(cx).value().to_string();
        let next = append_paths_with_spacing(&current, &path_tokens);
        store
            .composer
            .update(cx, |composer, cx| composer.set_value(&next, window, cx));
    }
    cx.notify();
}

/// 拦截 composer 粘贴：图片直传字节、复制文件复用拖入分流、纯文本放行默认粘贴。
pub(crate) fn handle_paste(
    store: &mut SessionStore,
    item: &ClipboardItem,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> bool {
    let mut handled = false;
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                let ext = image_ext(image.format());
                let name = format!("clipboard.{ext}");
                enqueue_bytes_upload(store, image.bytes().to_vec(), Some(name));
                handled = true;
            }
            ClipboardEntry::ExternalPaths(ExternalPaths(paths)) if !paths.is_empty() => {
                handle_external_paths(store, paths, window, cx);
                handled = true;
            }
            _ => {}
        }
    }
    if handled {
        cx.notify();
    }
    handled
}

/// 计算 composer 文件 chip 标签：优先显示本地登记的原始文件名。
pub(crate) fn file_chip_label(store: &SessionStore, reference: &ContentRef) -> String {
    match reference {
        ContentRef::Inline { text } => text.chars().take(16).collect(),
        ContentRef::Windowed { total_bytes, .. } => format!("尾窗 {total_bytes} B"),
        ContentRef::Blob { hash, len } => match store.attachment_state.display_name(hash) {
            Some(name) => format!("{name} · {}", format_bytes(*len)),
            None => format!("{}… · {}", &hash.to_hex()[..10], format_bytes(*len)),
        },
    }
}

fn format_bytes(len: u64) -> String {
    if len >= 1024 * 1024 {
        format!("{:.1} MiB", len as f64 / (1024.0 * 1024.0))
    } else if len >= 1024 {
        format!("{:.1} KiB", len as f64 / 1024.0)
    } else {
        format!("{len} B")
    }
}

/// 时间线图片点击放大灯箱（Esc 或点击背景关闭）。
pub(crate) fn image_lightbox(
    store: &SessionStore,
    cx: &mut Context<SessionStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let image = store.attachment_state.lightbox.as_ref()?;
    let bytes = store.blobs.get(&image.hash);
    let label = store
        .attachment_state
        .display_name(&image.hash)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} · {}", image.mime_type, format_bytes(image.len)));
    let copy_hash = image.hash.to_hex();
    Some(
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
            .on_key_down(cx.listener(|store, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && store.attachment_state.close_lightbox() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|store, _, _, cx| {
                    if store.attachment_state.close_lightbox() {
                        cx.notify();
                    }
                }),
            )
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
                                            .on_click(cx.listener(|store, _, _, cx| {
                                                if store.attachment_state.close_lightbox() {
                                                    cx.notify();
                                                }
                                            }))
                                            .child(
                                                Icon::new(IconName::X)
                                                    .with_size(Size::XSmall)
                                                    .text_color(t.dim),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element(),
    )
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
