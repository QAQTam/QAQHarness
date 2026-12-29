//! 会话列表与工作区选择（自 `workspace.rs` 拆出，行为不变）。

use super::*;

/// Sessions 页的绘制参数（route 字段打包，避免参数列表爆炸）。
pub(super) struct SessionsView {
    pub(super) selected: usize,
    pub(super) show_archived: bool,
    pub(super) pick: Option<WorkspacePick>,
}

pub(super) fn draw_sessions(
    f: &mut Frame,
    app: &App,
    area: Rect,
    view: SessionsView,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    match view.pick {
        Some(pick) => draw_workspace_pick(f, app, area, pick, theme),
        None => draw_session_list(f, app, area, view.selected, view.show_archived, theme, hit_map),
    }
}

/// 工作区选择模式（`m`/`M`）：键盘优先的候选列表，无鼠标命中登记。
///
/// 候选序 = 注册表序；`Move` 追加「未分组」行（= detach）。`missing_dir` 的
/// 工作区在 `SetCwd` 下标灰并标注（决议侧会拒，这里提前给出可读原因）。
pub(super) fn draw_workspace_pick(f: &mut Frame, app: &App, area: Rect, pick: WorkspacePick, theme: &Theme) {
    let height = usize::from(area.height).max(1);
    let mut lines = Vec::with_capacity(height);
    let action_label = match pick.action {
        WorkspacePickAction::Move => "移动到工作区（归属；不改运行目录）",
        WorkspacePickAction::SetCwd => "迁移运行目录（workspace.set）",
    };
    lines.push(Line::from(Span::styled(
        format!(" {action_label} · ↑↓ 选择 · Enter 确认 · Esc 返回"),
        Style::new().fg(theme.text.secondary),
    )));
    let mut row_index = 0usize;
    for workspace in &app.workspaces {
        let is_selected = row_index == pick.selected;
        row_index += 1;
        let name = if workspace.title.is_empty() {
            crate::app::truncate_str(&workspace.path, 30)
        } else {
            workspace.title.clone()
        };
        let missing = if workspace.missing_dir { " ⚠ 目录缺失" } else { "" };
        let marker = if is_selected { "▶" } else { " " };
        let disabled = pick.action == WorkspacePickAction::SetCwd && workspace.missing_dir;
        lines.push(Line::from(Span::styled(
            format!(" {marker} {name}{missing}"),
            Style::new().fg(if disabled {
                theme.text.muted
            } else if is_selected {
                theme.text.primary
            } else {
                theme.text.secondary
            }),
        )));
    }
    if pick.action == WorkspacePickAction::Move {
        let is_selected = row_index == pick.selected;
        let marker = if is_selected { "▶" } else { " " };
        lines.push(Line::from(Span::styled(
            format!(" {marker} 未分组（移出工作区）"),
            Style::new().fg(if is_selected {
                theme.text.primary
            } else {
                theme.text.secondary
            }),
        )));
    }
    f.render_widget(Paragraph::new(lines), area);
}

pub(super) fn draw_session_list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    selected: usize,
    show_archived: bool,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let rows = app.manager_rows(show_archived);
    let height = usize::from(area.height).max(1);
    let (start, selected) = if app.session_list_at.is_none() {
        (0, 0)
    } else {
        list_window(rows.len(), area.height, selected)
    };

    let mut lines = Vec::with_capacity(height);
    if app.session_list_at.is_none() {
        lines.push(Line::from(Span::styled(
            " 加载中…",
            Style::new().fg(theme.text.dim),
        )));
    } else if rows.is_empty() {
        lines.push(Line::from(Span::styled(
            " 暂无会话 · n 新建",
            Style::new().fg(theme.text.dim),
        )));
    } else {
        let width = usize::from(area.width);
        // 分组模式下组头已带目录语境，行内不再重复 [目录名] 列；平面列表
        //（注册表为空）保留它，避免丢失工作区线索。
        let grouped = !app.workspaces.is_empty();
        let show_ws_col = !grouped && width >= 60;
        let ws_width = if show_ws_col { 14 } else { 0 };
        for (index, row) in rows.iter().enumerate().skip(start).take(height) {
            let is_selected = index == selected;
            match *row {
                ManagerRow::Group { workspace } => {
                    let (label, missing) = match workspace.map(|i| &app.workspaces[i]) {
                        Some(workspace) => {
                            let name = if workspace.title.is_empty() {
                                crate::app::truncate_str(&workspace.path, 24)
                            } else {
                                workspace.title.clone()
                            };
                            let count = workspace.session_ids.len();
                            let missing = if workspace.missing_dir { " ⚠" } else { "" };
                            (format!("{name} · {count} 个会话{missing}"), workspace.missing_dir)
                        }
                        None => ("未分组".to_string(), false),
                    };
                    let marker = if is_selected { "▾" } else { " " };
                    let line = Line::from(Span::styled(
                        format!(" {marker} ── {label}"),
                        Style::new().fg(if missing {
                            theme.semantic.warning
                        } else {
                            theme.text.dim
                        })
                        .add_modifier(Modifier::BOLD),
                    ));
                    register_workspace_region(
                        hit_map,
                        row_rect(area, index.saturating_sub(start)),
                        area,
                        WorkspaceHit::GroupRow(index),
                        z::WORKSPACE_ROW,
                        &line,
                    );
                    lines.push(line);
                }
                ManagerRow::Session { list_index } => {
                    let Some(meta) = app.session_list_cache.get(list_index) else {
                        continue;
                    };
                    let title_width = width.saturating_sub(38 + ws_width).max(12);
                    let title = fit_width(&session_title(meta), title_width);
                    let updated =
                        chrono::DateTime::from_timestamp_millis(meta.updated_at_ms as i64)
                            .map(|time| {
                                time.with_timezone(&chrono::Local)
                                    .format("%m-%d %H:%M")
                                    .to_string()
                            })
                            .unwrap_or_default();
                    let marker = if is_selected { "▶" } else { " " };
                    let open = if app.tabs.iter().any(|tab| tab == meta.session_id.as_str()) {
                        "▣"
                    } else if meta.archived {
                        "▤"
                    } else {
                        " "
                    };
                    let activity = app
                        .activity_cache
                        .get(meta.session_id.as_str())
                        .map(|value| format!("{value:?}"))
                        .unwrap_or_default();
                    let mut spans = vec![Span::styled(
                        format!(" {marker} {open} "),
                        Style::new().fg(if open != " " {
                            theme.accent.assistant
                        } else {
                            theme.text.dim
                        }),
                    )];
                    if show_ws_col {
                        let ws_name = meta
                            .cwd
                            .as_deref()
                            .and_then(|cwd| {
                                let trimmed = cwd.trim_end_matches(['/', '\\']);
                                std::path::Path::new(trimmed)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .filter(|s| !s.is_empty())
                            })
                            .unwrap_or_else(|| "未分组".to_string());
                        let ws_tag =
                            format!("[{}] ", fit_width(&ws_name, ws_width.saturating_sub(3)));
                        spans.push(Span::styled(
                            pad_width(&ws_tag, ws_width),
                            Style::new().fg(theme.semantic.path),
                        ));
                    }
                    spans.push(Span::styled(
                        pad_width(&title, title_width),
                        Style::new().fg(theme.text.primary),
                    ));
                    spans.push(Span::styled(
                        format!("  {}", pad_width(&fit_width(&activity, 12), 12)),
                        Style::new().fg(theme.text.dim),
                    ));
                    spans.push(Span::styled(
                        format!(" {updated}"),
                        Style::new().fg(theme.text.muted),
                    ));
                    spans.push(Span::styled(
                        format!("  #{}", meta.session_id.as_str()),
                        Style::new().fg(theme.text.dim),
                    ));
                    let line = Line::from(spans);
                    let visual =
                        workspace_visual(app, WorkspaceHit::SessionRow(index), is_selected);
                    let line = line
                        .patch_style(visual.surface_style(theme, theme.chrome.selection))
                        .patch_style(Style::new().fg(theme.text.primary));
                    // 第 `index` 个可见行画在 body 的第 `index - start` 行。
                    register_workspace_region(
                        hit_map,
                        row_rect(area, index.saturating_sub(start)),
                        area,
                        WorkspaceHit::SessionRow(index),
                        z::WORKSPACE_ROW,
                        &line,
                    );
                    lines.push(line);
                }
            }
        }
    }
    f.render_widget(Paragraph::new(lines), area);
}
