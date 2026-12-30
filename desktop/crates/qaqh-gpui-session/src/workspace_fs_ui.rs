//! Overview 抽屉「文件」页签 UI（基于 `FsRequest` / `FsResponse`）：
//! - 懒加载目录树（展开目录时才发 `FsRequest::List`）；
//! - `target/` / `.git/` / `node_modules/` 默认折叠灰显，受「显示忽略项」开关控制；
//! - 叠加 Git 状态徽章（`M`/`A`/`?`/`D`），无缝串联 `Git` 视图；
//! - 256 KiB 分段只读预览（复用高亮 + `SelectableText` + `wrap`），可选切换 `编辑 / 保存`（`FsRequest::Write`）。

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, Entity, FontWeight, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::settings::Typography;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{FsEntry, FsKind};

use crate::git_state::{GitBlameState, status_badge_letter};
use crate::store::SessionStore;
use crate::workspace_fs::{
    FS_SOFT_PREVIEW_BYTES, MD_PREVIEW_MAX_BYTES, is_default_ignored_name, is_markdown_path,
};

pub fn render(
    store: &mut SessionStore,
    card_width: f32,
    wrap: bool,
    t: &Palette,
    ty: &Typography,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Div {
    let git_badges: HashMap<String, &'static str> = store
        .git_state
        .status
        .as_ref()
        .map(|s| {
            s.files
                .iter()
                .map(|f| (f.path.clone(), status_badge_letter(f)))
                .collect()
        })
        .unwrap_or_default();

    let tree_pane = render_tree_pane(store, &git_badges, t, cx);
    let viewer_pane = render_file_viewer(store, wrap, t, ty, window, cx);

    if card_width >= 480.0 {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_row()
            .child(
                tree_pane
                    .w(px(200.))
                    .border_r_1()
                    .border_color(t.border_subtle),
            )
            .child(viewer_pane)
    } else {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                tree_pane
                    .h(px(190.))
                    .border_b_1()
                    .border_color(t.border_subtle),
            )
            .child(viewer_pane)
    }
}

fn render_tree_pane(
    store: &SessionStore,
    git_badges: &HashMap<String, &'static str>,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let show_ignored = store.workspace_fs.show_ignored;
    let header = div()
        .flex_shrink_0()
        .px_2p5()
        .py_1p5()
        .bg(t.surface_subtle)
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.dim)
                .child("工作区文件"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("fs-toggle-ignored")
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(RADIUS_CHIP))
                        .cursor_pointer()
                        .text_size(px(10.))
                        .when(show_ignored, |el| el.bg(t.accent_soft).text_color(t.accent))
                        .when(!show_ignored, |el| {
                            el.text_color(t.faint).hover(|s| s.bg(t.hover))
                        })
                        .tooltip(|window, cx| {
                            Tooltip::new("显示/折叠 target、.git、node_modules").build(window, cx)
                        })
                        .on_click(cx.listener(|store, _, _, cx| {
                            store.workspace_fs.show_ignored = !store.workspace_fs.show_ignored;
                            cx.notify();
                        }))
                        .child("忽略项"),
                )
                .child(
                    div()
                        .id("fs-refresh-root")
                        .size(px(22.))
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .tooltip(|window, cx| Tooltip::new("刷新根目录").build(window, cx))
                        .on_click(cx.listener(|store, _, _, cx| {
                            store
                                .workspace_fs
                                .list_dir(&store.session_id, "", &store.requests);
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        ),
                ),
        );

    let mut rows: Vec<AnyElement> = Vec::new();
    if let Some(err) = store.workspace_fs.dir_errors.get("") {
        rows.push(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.clone()))
                .into_any_element(),
        );
    } else if store.workspace_fs.loading_dirs.contains("") && !store.workspace_fs.root_loaded {
        rows.push(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child("正在读取目录…")
                .into_any_element(),
        );
    } else {
        collect_tree_rows(store, "", 0, git_badges, t, cx, &mut rows);
    }

    div()
        .flex_shrink_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .id("fs-tree-scroll")
                .flex_1()
                .min_h_0()
                .p_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .overflow_y_scrollbar()
                .scroll_bounce(qaqh_gpui_kit::motion::scroll_bounce_enabled(cx))
                .children(rows),
        )
}

fn collect_tree_rows(
    store: &SessionStore,
    dir_path: &str,
    depth: usize,
    git_badges: &HashMap<String, &'static str>,
    t: &Palette,
    cx: &mut Context<SessionStore>,
    out: &mut Vec<AnyElement>,
) {
    let Some(entries) = store.workspace_fs.entries.get(dir_path) else {
        return;
    };
    let open_path = store
        .workspace_fs
        .open_file
        .as_ref()
        .map(|f| f.path.as_str());
    for entry in entries {
        let ignored = is_default_ignored_name(&entry.path);
        if ignored && !store.workspace_fs.show_ignored {
            continue;
        }
        out.push(render_tree_row(
            store, entry, depth, ignored, open_path, git_badges, t, cx,
        ));
        if entry.kind == FsKind::Directory && store.workspace_fs.expanded.contains(&entry.path) {
            if let Some(err) = store.workspace_fs.dir_errors.get(&entry.path) {
                out.push(
                    div()
                        .pl(px((depth as f32 + 1.0) * 14.0 + 10.0))
                        .py_0p5()
                        .text_size(px(10.))
                        .text_color(t.bad)
                        .child(SharedString::from(err.clone()))
                        .into_any_element(),
                );
            } else if store.workspace_fs.loading_dirs.contains(&entry.path)
                && !store.workspace_fs.entries.contains_key(&entry.path)
            {
                out.push(
                    div()
                        .pl(px((depth as f32 + 1.0) * 14.0 + 10.0))
                        .py_0p5()
                        .text_size(px(10.))
                        .text_color(t.faint)
                        .child("加载中…")
                        .into_any_element(),
                );
            } else {
                collect_tree_rows(store, &entry.path, depth + 1, git_badges, t, cx, out);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tree_row(
    store: &SessionStore,
    entry: &FsEntry,
    depth: usize,
    ignored: bool,
    open_path: Option<&str>,
    git_badges: &HashMap<String, &'static str>,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let is_dir = entry.kind == FsKind::Directory;
    let expanded = is_dir && store.workspace_fs.expanded.contains(&entry.path);
    let selected = !is_dir && open_path == Some(entry.path.as_str());
    let name = entry
        .path
        .rsplit('/')
        .next()
        .unwrap_or(&entry.path)
        .to_owned();
    let badge = git_badges.get(&entry.path).copied();
    let path_click = entry.path.clone();
    let icon = if is_dir {
        if expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        }
    } else {
        IconName::FileText
    };
    let text_color = if selected {
        t.accent
    } else if ignored {
        t.faint
    } else if is_dir {
        t.text
    } else {
        t.dim
    };

    div()
        .id(SharedString::from(format!("fs-entry-{}", entry.path)))
        .pl(px(depth as f32 * 14.0 + 6.0))
        .pr_2()
        .py(px(3.))
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1p5()
        .when(selected, |el| el.bg(t.accent_soft))
        .when(!selected, |el| el.hover(|s| s.bg(t.hover)))
        .on_click(cx.listener(move |store, _, _, cx| {
            if is_dir {
                store
                    .workspace_fs
                    .toggle_dir(&store.session_id, &path_click, &store.requests);
            } else {
                store.git_state.selected_is_untracked = false;
                store.overview.fs_editor = None;
                store.workspace_fs.open_file(
                    &store.session_id,
                    &path_click,
                    false,
                    &store.requests,
                );
            }
            cx.notify();
        }))
        .child(
            Icon::new(icon)
                .with_size(Size::XSmall)
                .text_color(if is_dir { t.accent } else { text_color }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(text_color)
                .child(SharedString::from(name)),
        )
        .children(badge.map(|letter| {
            let color = match letter {
                "A" | "?" => t.ok,
                "D" | "U" => t.bad,
                _ => t.warn,
            };
            div()
                .flex_shrink_0()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_size(px(10.))
                .text_color(color)
                .child(letter)
        }))
        .into_any_element()
}

fn ensure_fs_editor(
    store: &mut SessionStore,
    path: &str,
    initial_text: String,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Entity<TextareaState> {
    if let Some((cached_path, entity)) = &store.overview.fs_editor
        && cached_path == path
    {
        return entity.clone();
    }
    let entity = cx.new(|cx| {
        let mut state = TextareaState::new(window, cx).auto_grow(6, 40);
        state.set_value(initial_text.as_str(), window, cx);
        state
    });
    store.overview.fs_editor = Some((path.to_owned(), entity.clone()));
    entity
}

fn render_file_viewer(
    store: &mut SessionStore,
    wrap: bool,
    t: &Palette,
    ty: &Typography,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Div {
    let Some(file) = store.workspace_fs.open_file.clone() else {
        return div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(t.faint)
            .child("选择文件以预览内容");
    };

    let editable = !file.is_binary && file.eof && !file.loading && file.error.is_none();
    let editor_entity = (file.editing && editable).then(|| {
        ensure_fs_editor(
            store,
            &file.path,
            file.text_lossy().into_owned(),
            window,
            cx,
        )
    });

    let is_md = is_markdown_path(&file.path);
    let can_md_preview = is_md
        && !file.is_binary
        && !file.loading
        && !file.editing
        && file.error.is_none()
        && file.bytes.len() <= MD_PREVIEW_MAX_BYTES;
    let md_preview_active = can_md_preview && file.md_preview;
    let path_for_md = file.path.clone();
    let path_for_toggle = file.path.clone();
    let path_for_save = file.path.clone();
    let header = div()
        .flex_shrink_0()
        .px_3()
        .py_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.text)
                .child(SharedString::from(file.path.clone())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .children(file.saved_notice.clone().map(|notice| {
                    div()
                        .text_xs()
                        .text_color(t.ok)
                        .child(SharedString::from(notice))
                }))
                .when(can_md_preview, |el| {
                    let tip: SharedString = if file.md_preview {
                        "查看源码原文"
                    } else {
                        "Markdown 渲染预览"
                    }
                    .into();
                    el.child(
                        div()
                            .id("fs-md-preview-toggle")
                            .size(px(24.))
                            .rounded(px(RADIUS_CONTROL))
                            .bg(if file.md_preview {
                                t.accent_soft
                            } else {
                                t.btn
                            })
                            .text_color(if file.md_preview { t.accent } else { t.dim })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.btn_hover).text_color(t.text))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_click(cx.listener(move |store, _, _, cx| {
                                if let Some(open) = store.workspace_fs.open_file.as_mut()
                                    && open.path == path_for_md
                                {
                                    open.md_preview = !open.md_preview;
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(if file.md_preview {
                                    IconName::Code
                                } else {
                                    IconName::BookOpen
                                })
                                .with_size(Size::XSmall),
                            ),
                    )
                })
                .when(file.editing && editor_entity.is_some(), |el| {
                    let editor = editor_entity.clone().expect("checked");
                    el.child(
                        div()
                            .id("fs-save-btn")
                            .px_2()
                            .py_0p5()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(t.accent)
                            .text_xs()
                            .text_color(t.on_accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.accent_hover))
                            .on_click(cx.listener(move |store, _, _, cx| {
                                let text = editor.read(cx).value().to_string();
                                store.workspace_fs.save_file(
                                    &store.session_id,
                                    &path_for_save,
                                    text.into_bytes(),
                                    &store.requests,
                                );
                                cx.notify();
                            }))
                            .child(if file.saving {
                                "保存中…"
                            } else {
                                "保存"
                            }),
                    )
                })
                .when(editable, |el| {
                    el.child(
                        div()
                            .id("fs-edit-toggle")
                            .px_2()
                            .py_0p5()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(t.btn)
                            .text_xs()
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.btn_hover).text_color(t.text))
                            .on_click(cx.listener(move |store, _, _, cx| {
                                if let Some(open) = store.workspace_fs.open_file.as_mut()
                                    && open.path == path_for_toggle
                                {
                                    open.editing = !open.editing;
                                    if !open.editing {
                                        store.overview.fs_editor = None;
                                    }
                                    open.saved_notice = None;
                                }
                                cx.notify();
                            }))
                            .child(if file.editing {
                                "取消编辑"
                            } else {
                                "编辑"
                            }),
                    )
                }),
        );

    let body: AnyElement = if file.loading && file.bytes.is_empty() {
        div()
            .text_xs()
            .text_color(t.dim)
            .child("正在读取文件…")
            .into_any_element()
    } else if file.is_binary {
        div()
            .text_xs()
            .text_color(t.warn)
            .child("二进制文件（含 NUL 字节），不支持文本预览")
            .into_any_element()
    } else if let Some(editor) = editor_entity {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .children(file.error.clone().map(|err| {
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(RADIUS_CONTROL))
                    .bg(soft(t.bad, 0.10))
                    .text_xs()
                    .text_color(t.bad)
                    .child(SharedString::from(err))
            }))
            .child(Textarea::new(&editor).appearance(false).bordered(false))
            .into_any_element()
    } else if md_preview_active {
        let text = file.text_lossy().into_owned();
        let md_extensions = store.md_extensions.clone();
        let weak = cx.weak_entity();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .children((!file.eof).then(|| {
                div()
                    .text_xs()
                    .text_color(t.faint)
                    .child("文件未读完，当前仅预览已加载部分")
            }))
            .child(crate::markdown::render_document(
                SharedString::from(format!("fs-md-preview-{}", file.path)),
                &text,
                &md_extensions,
                weak,
                t,
                ty,
            ))
            .into_any_element()
    } else {
        let text = file.text_lossy().into_owned();
        let lang = file.path.rsplit('.').next();
        let lines: Vec<&str> = text.lines().collect();
        let spans = qaqh_gpui_render::highlight::highlight_lines(&lines, lang, t);
        let active_blame_line = store
            .git_state
            .blame_target
            .as_ref()
            .filter(|(p, _)| p == &file.path)
            .map(|(_, line)| *line);
        let mut container = div().w_full().min_w_0().flex().flex_col();
        if let Some(err) = &file.error {
            container = container.child(
                div()
                    .mb_2()
                    .px_2()
                    .py_1()
                    .rounded(px(RADIUS_CONTROL))
                    .bg(soft(t.bad, 0.10))
                    .text_xs()
                    .text_color(t.bad)
                    .child(SharedString::from(err.clone())),
            );
        }
        container =
            container.children(lines.iter().zip(spans).enumerate().map(|(i, (line, s))| {
                let line_no = (i + 1) as u32;
                let is_blamed = active_blame_line == Some(line_no);
                let blame_path = file.path.clone();
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .rounded(px(3.))
                    .when(is_blamed, |el| el.bg(soft(t.accent, 0.10)))
                    .when(!wrap, |el| el.whitespace_nowrap())
                    .child(
                        div()
                            .id(SharedString::from(format!("fs-ln-{line_no}")))
                            .w(px(44.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_color(if is_blamed { t.accent } else { t.faint })
                            .hover(|s| s.text_color(t.text))
                            .tooltip(|window, cx| {
                                Tooltip::new("点击查看该行 Git Blame").build(window, cx)
                            })
                            .on_click(cx.listener(move |store, _, _, cx| {
                                store.git_state.blame_line(
                                    &store.session_id,
                                    blame_path.clone(),
                                    line_no,
                                    &store.requests,
                                );
                                cx.notify();
                            }))
                            .child(line_no.to_string()),
                    )
                    .child(
                        SelectableText::new(
                            SharedString::from(format!("fs-line-{i}")),
                            (*line).to_owned(),
                        )
                        .highlights(s)
                        .selection_color(t.selection_wash),
                    )
            }));
        if file.is_truncated() {
            let notice = if file.bytes.len() >= FS_SOFT_PREVIEW_BYTES {
                format!(
                    "已读取 {} B（超过 4 MiB 软上限），按需加载下一段",
                    file.bytes.len()
                )
            } else {
                format!("已读取 {} B，文件未读完", file.bytes.len())
            };
            container = container.child(
                div()
                    .mt_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(notice)),
                    )
                    .child(
                        div()
                            .id("fs-load-more")
                            .px_2p5()
                            .py_1()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(t.btn)
                            .text_xs()
                            .text_color(t.accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.btn_hover))
                            .on_click(cx.listener(|store, _, _, cx| {
                                store
                                    .workspace_fs
                                    .load_more(&store.session_id, &store.requests);
                                cx.notify();
                            }))
                            .child(if file.loading {
                                "加载中…"
                            } else {
                                "加载下一段"
                            }),
                    ),
            );
        }
        container.into_any_element()
    };

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child({
            let scroll = div()
                .id("fs-file-scroll")
                .flex_1()
                .min_h_0()
                .p_3()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .child(body);
            let bounce = qaqh_gpui_kit::motion::scroll_bounce_enabled(cx);
            if wrap {
                scroll.overflow_y_scrollbar().scroll_bounce(bounce).into_any_element()
            } else {
                scroll.overflow_scrollbar().scroll_bounce(bounce).into_any_element()
            }
        })
        .children(
            (!md_preview_active && !file.editing)
                .then(|| render_blame_bar(store, &file.path, t, cx))
                .flatten(),
        )
}

/// 单行 Git Blame 底部信息条（`workspace_fs_ui` 与 `code_panel` 共用）。
pub(crate) fn render_blame_bar(
    store: &SessionStore,
    expected_path: &str,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Option<AnyElement> {
    let (path, line) = store.git_state.blame_target.as_ref()?;
    if path != expected_path {
        return None;
    }
    let state = store.git_state.blame.as_ref()?;
    let content: AnyElement = match state {
        GitBlameState::Loading => div()
            .text_xs()
            .text_color(t.dim)
            .child(SharedString::from(format!("L{line} · 正在查询 Git Blame…")))
            .into_any_element(),
        GitBlameState::Ready(Some(info)) => {
            let when = qaqh_gpui_kit::kit::local_time_label(info.committed_at_ms)
                .map(|s| s.to_string())
                .unwrap_or_default();
            let mut meta = format!("L{line} · {} · {}", info.short_commit, info.author);
            if !when.is_empty() {
                meta.push_str(&format!(" · {when}"));
            }
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.accent)
                        .child(SharedString::from(meta)),
                )
                .children((!info.summary.is_empty()).then(|| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(info.summary.clone()))
                }))
                .into_any_element()
        }
        GitBlameState::Ready(None) => div()
            .text_xs()
            .text_color(t.faint)
            .child(SharedString::from(format!(
                "L{line} · 该行尚未提交或未纳入 Git"
            )))
            .into_any_element(),
        GitBlameState::Error(error) => div()
            .min_w_0()
            .truncate()
            .text_xs()
            .text_color(t.bad)
            .child(SharedString::from(format!("L{line} · Blame 失败：{error}")))
            .into_any_element(),
    };

    Some(
        div()
            .flex_shrink_0()
            .px_3()
            .py_1p5()
            .bg(t.surface_subtle)
            .border_t_1()
            .border_color(t.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(content)
            .child(
                div()
                    .id("blame-bar-close")
                    .size(px(20.))
                    .flex_shrink_0()
                    .rounded(px(RADIUS_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(t.dim)
                    .hover(|s| s.bg(t.hover).text_color(t.text))
                    .tooltip(|window, cx| Tooltip::new("关闭 Blame").build(window, cx))
                    .on_click(cx.listener(|store, _, _, cx| {
                        store.git_state.clear_blame();
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::X).with_size(Size::XSmall)),
            )
            .into_any_element(),
    )
}
