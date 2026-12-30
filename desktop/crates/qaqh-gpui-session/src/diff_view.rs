//! 虚拟化 Diff 视图封装（基于 `gpui-component::diff::Diff`）：
//! - 支持 Unified / Split 双模式切换、行号与变更条高亮、词级内联差异与后台 tree-sitter 语法高亮；
//! - 统一承接 `git_ui`（原始 `git diff` 文本）与 `code_panel`（`View::Diff` / `View::LivePatch` 的 `Patch` 结构）；
//! - 容忍大小上限截断的末尾 hunk 以及多轮合并补丁里的非单调行号分段。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gpui_kit::assets::IconName;
use gpui_kit::component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffHoverHighlight, DiffHunkSeparator, DiffLinePosition,
    DiffMode, DiffParseError, DiffParseOptions, DiffState,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, SharedString, Window, div, px,
};
use qaqh_gpui_kit::kit::RADIUS_CHIP;
use qaqh_gpui_kit::theme::Palette;

use crate::code_panel::{DiffRowKind, Patch};

/// 跨帧持有的虚拟化 Diff 实体缓存（避免每帧重建丢失滚动位、选区与后台语法高亮结果）。
pub struct DiffSurface {
    pub state: Entity<DiffState>,
    content_key: u64,
    palette_key: u64,
}

/// 计算色板语法高亮签名，仅在主题/语法槽真正变化时通知 `DiffState` 重跑后台高亮。
pub fn palette_syntax_key(t: &Palette) -> u64 {
    let mut hasher = DefaultHasher::new();
    for color in [
        t.syn_keyword,
        t.syn_string,
        t.syn_number,
        t.syn_function,
        t.syn_type,
        t.syn_comment,
        t.faint,
        t.bad,
    ] {
        color.h.to_bits().hash(&mut hasher);
        color.s.to_bits().hash(&mut hasher);
        color.l.to_bits().hash(&mut hasher);
        color.a.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

/// 构造基于本仓 `tree-sitter-highlight` + S3-FIFO 缓存的后台语法高亮闭包。
fn make_syntax_highlighter(
    palette: Palette,
) -> impl Fn(&str, &str) -> Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)>
+ Send
+ Sync
+ 'static {
    move |lang: &str, text: &str| {
        qaqh_gpui_render::highlight::highlight_spans(text, Some(lang), &palette)
    }
}

/// 同步或惰性初始化 `DiffSurface`：仅在内容键、显示模式或语法色板变化时更新 `DiffState`。
pub fn sync_surface<V: 'static>(
    slot: &mut Option<DiffSurface>,
    content_key: u64,
    mode: DiffMode,
    palette: Palette,
    build_files: impl FnOnce() -> Vec<DiffFile>,
    cx: &mut Context<V>,
) -> Entity<DiffState> {
    let p_key = palette_syntax_key(&palette);
    if let Some(surface) = slot.as_mut() {
        if surface.content_key != content_key {
            let files = build_files();
            surface.content_key = content_key;
            surface.state.update(cx, |state, cx| {
                state.set_files(files, cx);
            });
        }
        if surface.state.read(cx).mode() != mode {
            surface.state.update(cx, |state, cx| {
                state.set_mode(mode, cx);
            });
        }
        if surface.palette_key != p_key {
            surface.palette_key = p_key;
            surface.state.update(cx, |state, cx| {
                state.set_syntax_highlighter(make_syntax_highlighter(palette), cx);
            });
        }
        return surface.state.clone();
    }

    let files = build_files();
    let state = cx.new(|cx| {
        DiffState::new(files, cx)
            .with_mode(mode)
            .with_context_lines(None)
            .with_syntax_highlighter(make_syntax_highlighter(palette))
    });
    *slot = Some(DiffSurface {
        state: state.clone(),
        content_key,
        palette_key: p_key,
    });
    state
}

/// 解析 unified patch 文本（容忍被大小上限截断的末尾 hunk）。
pub fn parse_unified_patch(patch: &str) -> Result<Vec<DiffFile>, DiffParseError> {
    DiffFile::parse_with(patch, DiffParseOptions::new().truncated_hunks(true))
}

/// 优先直接解析原始 `git diff` 文本；若失败或为空则从已解析的 `Patch` 列表重建标准 unified diff。
pub(crate) fn parse_git_or_patches(raw_text: &str, patches: &[Patch]) -> Vec<DiffFile> {
    if !raw_text.trim().is_empty()
        && let Ok(files) = parse_unified_patch(raw_text)
        && !files.is_empty()
    {
        return files;
    }
    patches_to_diff_files(patches)
}

/// 将本仓内部 `Patch` 切片转为 `gpui-component::diff::DiffFile` 列表。
pub(crate) fn patches_to_diff_files(patches: &[Patch]) -> Vec<DiffFile> {
    let mut out = Vec::new();
    for patch in patches {
        out.extend(patch_to_diff_files(patch));
    }
    out
}

/// 将单个 `Patch` 转为标准 unified diff 文本后再交由 `DiffFile::parse_with` 解析。
pub(crate) fn patch_to_diff_files(patch: &Patch) -> Vec<DiffFile> {
    let unified = patch_to_unified_text(patch);
    if unified.is_empty() {
        return Vec::new();
    }
    parse_unified_patch(&unified).unwrap_or_default()
}

struct DraftHunk {
    context: String,
    lines: Vec<(char, Option<usize>, Option<usize>, String)>,
}

struct DraftSection {
    step_label: Option<String>,
    hunks: Vec<DraftHunk>,
}

fn extract_hunk_context(header: &str) -> String {
    let trimmed = header.trim();
    if let Some(rest) = trimmed.strip_prefix("@@") {
        if let Some((_, tail)) = rest.split_once("@@") {
            let ctx = tail.trim();
            if !ctx.is_empty() {
                return format!(" {ctx}");
            }
            return String::new();
        }
        let ctx = rest.trim();
        if !ctx.is_empty() {
            return format!(" {ctx}");
        }
    }
    String::new()
}

fn normalize_patch_path(raw: &str) -> String {
    let normalized = raw.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    if trimmed.is_empty() {
        "patch".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// 将内部 `Patch`（含 `LivePatch` 预览与多步合并 `StepDivider`）标准化为严格合法的 unified diff 文本。
///
/// 当同文件存在多次编辑（`StepDivider`）或后续 hunk 行号不单调递增时，自动拆为独立文件节，
/// 确保 `DiffFile::parse_with` 永不因重叠/倒序行号拒绝解析。
pub(crate) fn patch_to_unified_text(patch: &Patch) -> String {
    let mut sections: Vec<DraftSection> = Vec::new();
    let mut cur_section = DraftSection {
        step_label: None,
        hunks: Vec::new(),
    };
    let mut cur_hunk: Option<DraftHunk> = None;

    for row in &patch.rows {
        match row.kind {
            DiffRowKind::StepDivider => {
                if let Some(hunk) = cur_hunk.take()
                    && !hunk.lines.is_empty()
                {
                    cur_section.hunks.push(hunk);
                }
                if !cur_section.hunks.is_empty() {
                    sections.push(cur_section);
                }
                cur_section = DraftSection {
                    step_label: Some(row.text.trim().to_owned()),
                    hunks: Vec::new(),
                };
            }
            DiffRowKind::HunkHeader => {
                if let Some(hunk) = cur_hunk.take()
                    && !hunk.lines.is_empty()
                {
                    cur_section.hunks.push(hunk);
                }
                cur_hunk = Some(DraftHunk {
                    context: extract_hunk_context(&row.text),
                    lines: Vec::new(),
                });
            }
            DiffRowKind::Code => {
                let hunk = cur_hunk.get_or_insert_with(|| DraftHunk {
                    context: String::new(),
                    lines: Vec::new(),
                });
                let (prefix, body) = match row.text.as_bytes().first().copied() {
                    Some(b'+') => ('+', row.text.get(1..).unwrap_or("")),
                    Some(b'-') => ('-', row.text.get(1..).unwrap_or("")),
                    Some(b' ') => (' ', row.text.get(1..).unwrap_or("")),
                    _ => (' ', row.text.as_str()),
                };
                hunk.lines.push((prefix, row.old, row.new, body.to_owned()));
            }
            DiffRowKind::Meta => {}
        }
    }
    if let Some(hunk) = cur_hunk.take()
        && !hunk.lines.is_empty()
    {
        cur_section.hunks.push(hunk);
    }
    if !cur_section.hunks.is_empty() {
        sections.push(cur_section);
    }
    if sections.is_empty() {
        return String::new();
    }

    let base_path = normalize_patch_path(&patch.path);
    let mut out = String::new();

    for section in sections {
        let mut split_groups: Vec<Vec<DraftHunk>> = Vec::new();
        let mut active_group: Vec<DraftHunk> = Vec::new();
        let mut min_old_start = 1usize;
        let mut min_new_start = 1usize;

        for hunk in section.hunks {
            let old_count = hunk.lines.iter().filter(|(p, ..)| *p != '+').count();
            let new_count = hunk.lines.iter().filter(|(p, ..)| *p != '-').count();
            let raw_old = hunk
                .lines
                .iter()
                .filter(|(p, ..)| *p != '+')
                .find_map(|(_, old, _, _)| *old);
            let raw_new = hunk
                .lines
                .iter()
                .filter(|(p, ..)| *p != '-')
                .find_map(|(_, _, new, _)| *new);

            let needs_split = !active_group.is_empty()
                && ((old_count > 0 && raw_old.is_some_and(|s| s < min_old_start))
                    || (new_count > 0 && raw_new.is_some_and(|s| s < min_new_start)));
            if needs_split {
                split_groups.push(active_group);
                active_group = Vec::new();
                min_old_start = 1;
                min_new_start = 1;
            }

            let old_start = if old_count == 0 {
                0
            } else {
                raw_old.unwrap_or(min_old_start).max(min_old_start)
            };
            let new_start = if new_count == 0 {
                0
            } else {
                raw_new.unwrap_or(min_new_start).max(min_new_start)
            };
            if old_count > 0 {
                min_old_start = old_start + old_count;
            }
            if new_count > 0 {
                min_new_start = new_start + new_count;
            }
            active_group.push(hunk);
        }
        if !active_group.is_empty() {
            split_groups.push(active_group);
        }

        for (group_idx, group) in split_groups.into_iter().enumerate() {
            let display_path = match (&section.step_label, group_idx) {
                (Some(step), 0) if !step.is_empty() => format!("{base_path} · {step}"),
                (Some(step), n) if !step.is_empty() => {
                    format!("{base_path} · {step} (#{})", n + 1)
                }
                (None, 0) => base_path.clone(),
                (None, n) => format!("{base_path} (#{})", n + 1),
                _ => base_path.clone(),
            };
            let total_old: usize = group
                .iter()
                .map(|h| h.lines.iter().filter(|(p, ..)| *p != '+').count())
                .sum();
            let total_new: usize = group
                .iter()
                .map(|h| h.lines.iter().filter(|(p, ..)| *p != '-').count())
                .sum();
            let is_added = !patch.deleted && total_old == 0 && total_new > 0;
            let is_deleted = patch.deleted || (total_new == 0 && total_old > 0);

            if is_deleted {
                out.push_str(&format!("--- a/{display_path}\n+++ /dev/null\n"));
            } else if is_added {
                out.push_str(&format!("--- /dev/null\n+++ b/{display_path}\n"));
            } else {
                out.push_str(&format!("--- a/{display_path}\n+++ b/{display_path}\n"));
            }

            let mut next_old = 1usize;
            let mut next_new = 1usize;
            for hunk in group {
                let old_count = hunk.lines.iter().filter(|(p, ..)| *p != '+').count();
                let new_count = hunk.lines.iter().filter(|(p, ..)| *p != '-').count();
                let old_start = if old_count == 0 {
                    if is_added { 0 } else { next_old.saturating_sub(1) }
                } else {
                    hunk.lines
                        .iter()
                        .filter(|(p, ..)| *p != '+')
                        .find_map(|(_, old, _, _)| *old)
                        .unwrap_or(next_old)
                        .max(next_old)
                };
                let new_start = if new_count == 0 {
                    if is_deleted { 0 } else { next_new.saturating_sub(1) }
                } else {
                    hunk.lines
                        .iter()
                        .filter(|(p, ..)| *p != '-')
                        .find_map(|(_, _, new, _)| *new)
                        .unwrap_or(next_new)
                        .max(next_new)
                };
                if old_count > 0 {
                    next_old = old_start + old_count;
                }
                if new_count > 0 {
                    next_new = new_start + new_count;
                }
                out.push_str(&format!(
                    "@@ -{old_start},{old_count} +{new_start},{new_count} @@{}\n",
                    hunk.context
                ));
                for (prefix, _, _, body) in hunk.lines {
                    out.push(prefix);
                    out.push_str(&body);
                    out.push('\n');
                }
            }
        }
    }

    out
}

/// 切换 Unified / Split 模式。
pub fn toggle_mode(mode: DiffMode) -> DiffMode {
    match mode {
        DiffMode::Unified => DiffMode::Split,
        DiffMode::Split => DiffMode::Unified,
        _ => DiffMode::Unified,
    }
}

/// 生成供剪贴板复制的补丁纯文本（跳过步骤分隔符）。
pub(crate) fn patch_copy_text(patch: &Patch) -> String {
    patch
        .rows
        .iter()
        .filter(|row| row.kind != DiffRowKind::StepDivider)
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 计算单补丁的内容键，覆盖流式增补与多文件切换。
pub(crate) fn patch_content_key(request: usize, selected_idx: usize, patch: &Patch) -> u64 {
    let mut hasher = DefaultHasher::new();
    request.hash(&mut hasher);
    selected_idx.hash(&mut hasher);
    patch.path.hash(&mut hasher);
    patch.deleted.hash(&mut hasher);
    patch.edits.hash(&mut hasher);
    patch.rows.len().hash(&mut hasher);
    for row in &patch.rows {
        (row.kind as u8).hash(&mut hasher);
        row.old.hash(&mut hasher);
        row.new.hash(&mut hasher);
        row.text.hash(&mut hasher);
    }
    hasher.finish()
}

/// 渲染 Unified / Split 模式切换图标按钮（遵循 DESIGN-LAW icon-first）。
pub fn render_mode_toggle(
    id: impl Into<SharedString>,
    mode: DiffMode,
    t: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let is_split = mode == DiffMode::Split;
    let tip: SharedString = if is_split {
        "当前：并排对比 (Split)，点击切回统一视图 (Unified)"
    } else {
        "当前：统一视图 (Unified)，点击切换并排对比 (Split)"
    }
    .into();
    let icon = if is_split {
        IconName::Rows2
    } else {
        IconName::Columns2
    };
    div()
        .id(id.into())
        .size(px(22.))
        .flex_shrink_0()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(is_split, |el| el.bg(t.accent_soft))
        .hover(|s| s.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(on_toggle)
        .child(
            Icon::new(icon)
                .with_size(Size::XSmall)
                .text_color(if is_split { t.accent } else { t.dim }),
        )
        .into_any_element()
}

/// 构造带统一视觉配置的虚拟化 `Diff` 元素。
#[allow(clippy::too_many_arguments)]
pub fn render_diff_view(
    state: &Entity<DiffState>,
    soft_wrap: bool,
    syntax_highlight: bool,
    header_visible: bool,
    change_background: bool,
    on_line_click: Option<Box<dyn Fn(&DiffLinePosition, &ClickEvent, &mut Window, &mut App)>>,
) -> AnyElement {
    let mut view = Diff::new(state)
        .soft_wrap(soft_wrap)
        .syntax_highlight(syntax_highlight)
        .header_visible(header_visible)
        .sticky_header(header_visible)
        .change_background(change_background)
        .hover_highlight(DiffHoverHighlight::Both)
        .hunk_separator(DiffHunkSeparator::Metadata)
        .change_indicator(DiffChangeIndicator::Bars)
        .flex_1()
        .min_h_0()
        .w_full();
    if let Some(handler) = on_line_click {
        view = view.on_line_click(move |pos, ev, window, cx| handler(pos, ev, window, cx));
    }
    view.into_any_element()
}

/// 兼容简版构造入口。
pub fn render_diff(state: &Entity<DiffState>, mode: DiffMode, _cx: &App) -> AnyElement {
    let _ = mode;
    render_diff_view(state, false, true, true, true, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_panel::DiffRow;

    #[test]
    fn parse_unified_patch_handles_standard_git_diff() {
        let patch = "\
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,4 @@
 fn main() {
-    println!(\"old\");
+    println!(\"new\");
+    println!(\"extra\");
 }
";
        let files = parse_unified_patch(patch).expect("valid unified diff");
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn patch_to_diff_files_handles_updates_adds_deletes_and_step_dividers() {
        // 1. 普通修改 + 二次编辑且行号倒序（StepDivider 拆节保证合法）
        let multi = Patch {
            path: "src/lib.rs".to_owned(),
            deleted: false,
            edits: 2,
            rows: vec![
                DiffRow {
                    text: "@@ -10,2 +10,2 @@ fn alpha()".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::HunkHeader,
                },
                DiffRow {
                    text: "-let a = 1;".to_owned(),
                    old: Some(10),
                    new: None,
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "+let a = 2;".to_owned(),
                    old: None,
                    new: Some(10),
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: " fn keep() {}".to_owned(),
                    old: Some(11),
                    new: Some(11),
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "第 2 次修改".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::StepDivider,
                },
                DiffRow {
                    text: "@@ -2,1 +2,2 @@".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::HunkHeader,
                },
                DiffRow {
                    text: " use std::fmt;".to_owned(),
                    old: Some(2),
                    new: Some(2),
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "+use std::io;".to_owned(),
                    old: None,
                    new: Some(3),
                    kind: DiffRowKind::Code,
                },
            ],
        };
        let files = patch_to_diff_files(&multi);
        assert_eq!(files.len(), 2, "step divider should split into 2 diff sections");

        // 2. 纯新增文件
        let added = Patch {
            path: "src/new_file.rs".to_owned(),
            deleted: false,
            edits: 1,
            rows: vec![
                DiffRow {
                    text: "+pub fn hi() {}".to_owned(),
                    old: None,
                    new: Some(1),
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "+pub fn bye() {}".to_owned(),
                    old: None,
                    new: Some(2),
                    kind: DiffRowKind::Code,
                },
            ],
        };
        let added_files = patch_to_diff_files(&added);
        assert_eq!(added_files.len(), 1);

        // 3. 纯删除文件
        let deleted = Patch {
            path: "src/old.rs".to_owned(),
            deleted: true,
            edits: 1,
            rows: vec![DiffRow {
                text: "-fn gone() {}".to_owned(),
                old: Some(1),
                new: None,
                kind: DiffRowKind::Code,
            }],
        };
        let deleted_files = patch_to_diff_files(&deleted);
        assert_eq!(deleted_files.len(), 1);
    }

    #[test]
    fn patch_to_diff_files_handles_live_patch_without_line_numbers() {
        let live = Patch {
            path: "desktop/src/app.rs".to_owned(),
            deleted: false,
            edits: 1,
            rows: vec![
                DiffRow {
                    text: "@@ fn render".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::HunkHeader,
                },
                DiffRow {
                    text: " let x = 1;".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "-let y = 2;".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::Code,
                },
                DiffRow {
                    text: "+let y = 3;".to_owned(),
                    old: None,
                    new: None,
                    kind: DiffRowKind::Code,
                },
            ],
        };
        let files = patch_to_diff_files(&live);
        assert_eq!(files.len(), 1);
    }
}
