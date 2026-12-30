//! 「工具 → Skills / 工具目录」Claude 风格 2–3 列图标矩形卡片网格（rc.2）。
//!
//! - 零外部图片资源：内置工具/技能按语义映射 `IconName`，自定义技能用双字等宽徽章 + 稳定低饱和底色；
//! - 等宽网格：按视口宽度切 2 / 3 列（`flex_1 + min_w_0` + 尾行透明占位），卡片高度整齐不抖动；
//! - Skills 点击选中后在分组网格下方展示完整详情条（不撑歪同行卡片）。

use std::collections::HashSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CARD, RADIUS_CONTROL, button, card, pill, soft};
use qaqh_gpui_kit::motion::{effective_motion, shimmer_label, stagger_enter};
use qaqh_gpui_kit::primitives::icon_button;
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{
    SkillCatalogDiagnostic, SkillCatalogEntry, ToolAvailability, ToolCatalogEntry, ToolIcon,
    ToolMode, ToolOrigin, ToolRiskLevel, ToolUnavailableReason,
};

use crate::daemon::DaemonStore;

fn grid_cols(window: &Window) -> usize {
    let w = f32::from(window.viewport_size().width);
    if w >= 1120.0 { 3 } else { 2 }
}

fn tile_grid(items: Vec<AnyElement>, cols: usize) -> Div {
    let cols = cols.max(1);
    let mut rows = div().flex().flex_col().gap_2p5();
    let mut iter = items.into_iter().peekable();
    while iter.peek().is_some() {
        let mut row = div().flex().items_stretch().gap_2p5();
        let mut filled = 0usize;
        for _ in 0..cols {
            if let Some(el) = iter.next() {
                row = row.child(div().flex_1().min_w_0().flex().child(el));
                filled += 1;
            }
        }
        for _ in filled..cols {
            row = row.child(div().flex_1().min_w_0());
        }
        rows = rows.child(row);
    }
    rows
}

fn icon_tile(icon: IconName, tint: Hsla) -> Div {
    div()
        .w(px(38.0))
        .h(px(38.0))
        .flex_shrink_0()
        .rounded(px(10.0))
        .bg(soft(tint, 0.12))
        .border_1()
        .border_color(soft(tint, 0.22))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).with_size(Size::Small).text_color(tint))
}

fn monogram_tile(label: String, tint: Hsla) -> Div {
    div()
        .w(px(38.0))
        .h(px(38.0))
        .flex_shrink_0()
        .rounded(px(10.0))
        .bg(soft(tint, 0.12))
        .border_1()
        .border_color(soft(tint, 0.24))
        .flex()
        .items_center()
        .justify_center()
        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tint)
        .child(SharedString::from(label))
}

fn tool_icon(entry: &ToolCatalogEntry) -> IconName {
    match entry.icon {
        ToolIcon::Sparkles => IconName::Sparkles,
        ToolIcon::MessageSquare => IconName::MessageSquare,
        ToolIcon::Trash => IconName::Trash,
        ToolIcon::Terminal => IconName::SquareTerminal,
        ToolIcon::Edit => IconName::SquarePen,
        ToolIcon::FolderOpen => IconName::FolderOpen,
        ToolIcon::Search => IconName::Search,
        ToolIcon::ListChecks => IconName::ListChecks,
        ToolIcon::GitBranch => IconName::GitBranch,
        ToolIcon::Blocks => IconName::Blocks,
        ToolIcon::Sliders => IconName::SlidersHorizontal,
        ToolIcon::Globe => IconName::Globe,
        ToolIcon::Users => IconName::Users,
        ToolIcon::Image => IconName::Image,
        ToolIcon::Wrench => IconName::Wrench,
    }
}

fn skill_icon(name: &str) -> Option<IconName> {
    match name {
        "qaqh-hooks" => Some(IconName::Zap),
        "qaqh-mcp" => Some(IconName::Blocks),
        "qaqh-a2ui" => Some(IconName::Sparkles),
        "qaqh-ask" => Some(IconName::MessageSquare),
        "qaqh-exec" => Some(IconName::SquareTerminal),
        "qaqh-apply-patch" => Some(IconName::SquarePen),
        "qaqh-host-env" => Some(IconName::SlidersHorizontal),
        "qaqh-tool-load" => Some(IconName::Wrench),
        _ => None,
    }
}

fn skill_monogram(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(|c: char| c == '-' || c == '_' || c == ' ')
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 {
        let a = parts[0].chars().next();
        let b = parts[1].chars().next();
        if let (Some(a), Some(b)) = (a, b) {
            return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
        }
    }
    let chars: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if chars.is_empty() {
        "SK".to_string()
    } else {
        chars
    }
}

fn stable_skill_tint(name: &str, t: &Palette) -> Hsla {
    let mut hash: u32 = 2166136261;
    for b in name.bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    match hash % 4 {
        0 => t.accent,
        1 => t.ok,
        2 => t.warn,
        _ => t.dim,
    }
}

fn tools_mode_label(mode: Option<ToolMode>) -> &'static str {
    match mode {
        Some(ToolMode::Core) => "精简",
        Some(ToolMode::Custom) => "自定义",
        Some(ToolMode::Ptc) => "PTC 模式",
        Some(ToolMode::Standard) | None => "标准模式",
    }
}

/// 渲染「工具 → 工具目录」2–3 列图标矩形卡片网格。
pub(crate) fn render_catalog(
    daemon: &DaemonStore,
    window: &Window,
    cx: &Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let Some(catalog) = daemon
        .current
        .as_ref()
        .and_then(|store| store.read(cx).tool_catalog.clone())
    else {
        return vec![
            card(t)
                .p_4()
                .text_xs()
                .text_color(t.dim)
                .child("选择会话后将从后端加载工具目录（ToolCatalog）。")
                .into_any_element(),
        ];
    };

    let available_count = catalog.available().count();
    let total_count = catalog.entries.len();
    let readonly_count = catalog
        .entries
        .iter()
        .filter(|e| e.risk == ToolRiskLevel::ReadOnly)
        .count();
    let write_count = catalog
        .entries
        .iter()
        .filter(|e| e.risk == ToolRiskLevel::Write)
        .count();
    let destructive_count = catalog
        .entries
        .iter()
        .filter(|e| e.risk == ToolRiskLevel::Destructive)
        .count();
    let mode_label = tools_mode_label(Some(catalog.mode));

    let mut out = Vec::new();
    out.push(
        card(t)
            .px_3p5()
            .py_2p5()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(SharedString::from(format!("当前模式：{mode_label}"))),
                    )
                    .child(pill(&format!("只读 ×{readonly_count}"), t.ok, t))
                    .child(pill(&format!("写操作 ×{write_count}"), t.warn, t))
                    .when(destructive_count > 0, |d| {
                        d.child(pill(&format!("高风险 ×{destructive_count}"), t.bad, t))
                    }),
            )
            .child(pill(
                &format!("可用 {available_count} / {total_count}"),
                t.accent,
                t,
            ))
            .into_any_element(),
    );

    let cols = grid_cols(window);
    let cards: Vec<AnyElement> = catalog
        .entries
        .iter()
        .map(|entry| catalog_tile(entry, t))
        .collect();
    out.push(tile_grid(cards, cols).into_any_element());
    out
}

fn catalog_tile(entry: &ToolCatalogEntry, t: &Palette) -> AnyElement {
    let (risk_label, risk_color) = match entry.risk {
        ToolRiskLevel::ReadOnly => ("只读", t.ok),
        ToolRiskLevel::Write => ("写操作", t.warn),
        ToolRiskLevel::Destructive => ("高风险", t.bad),
        ToolRiskLevel::Administrative => ("管理", t.accent),
    };
    let (available, avail_label, avail_color) = match &entry.availability {
        ToolAvailability::Available => (true, "可用", t.ok),
        ToolAvailability::Unavailable { reason } => (
            false,
            match reason {
                ToolUnavailableReason::ModelLacksToolCalls => "无工具能力",
                ToolUnavailableReason::ModelLacksImageInput => "无图像输入",
                ToolUnavailableReason::ExcludedByToolMode => "模式排除",
                ToolUnavailableReason::ExcludedByGlobalCeiling => "全局禁用",
            },
            t.faint,
        ),
    };
    let origin = match &entry.origin {
        ToolOrigin::Builtin => "内置".to_owned(),
        ToolOrigin::DynamicMcp { server } => format!("MCP:{server}"),
        ToolOrigin::DynamicExtension { id } => format!("扩展:{id}"),
    };

    let tile_tint = if available { risk_color } else { t.faint };
    let mut tile = div()
        .flex_1()
        .min_w_0()
        .p_3()
        .rounded(px(RADIUS_CARD))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .flex()
        .items_start()
        .gap_3()
        .when(!available, |d| d.opacity(0.66))
        .hover(|s| s.border_color(soft(tile_tint, 0.45)))
        .child(icon_tile(tool_icon(entry), tile_tint));

    let body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .truncate()
                        .child(SharedString::from(entry.name.clone())),
                )
                .child(pill(
                    if available { risk_label } else { avail_label },
                    if available { risk_color } else { avail_color },
                    t,
                )),
        )
        .when(!entry.summary.is_empty(), |col| {
            col.child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(SharedString::from(entry.summary.clone())),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_0p5()
                .text_xs()
                .text_color(t.faint)
                .child(SharedString::from(origin))
                .when(available, |d| d.child("· 可用")),
        );

    tile = tile.child(body);
    tile.into_any_element()
}

const SKILL_DIAG_FOLD_THRESHOLD: usize = 3;

type SkillDiagKey = (String, String, String);

fn skill_diag_key(issue: &SkillCatalogDiagnostic) -> SkillDiagKey {
    (
        issue.severity.clone(),
        issue.path.clone(),
        issue.message.clone(),
    )
}

fn visible_skill_diags<'a>(
    issues: &'a [SkillCatalogDiagnostic],
    dismissed: &HashSet<SkillDiagKey>,
) -> Vec<&'a SkillCatalogDiagnostic> {
    issues
        .iter()
        .filter(|issue| !dismissed.contains(&skill_diag_key(issue)))
        .collect()
}

fn skill_diag_summary(issues: &[&SkillCatalogDiagnostic]) -> (usize, usize, String) {
    let errors = issues.iter().filter(|i| i.severity == "error").count();
    let warnings = issues.len().saturating_sub(errors);
    let text = format!(
        "{} 条 Skills 提示（{errors} 错误 · {warnings} 警告）",
        issues.len()
    );
    (errors, warnings, text)
}

fn render_skill_diag_alert(
    idx: usize,
    issue: &SkillCatalogDiagnostic,
    cx: &mut Context<DaemonStore>,
) -> AnyElement {
    let variant = if issue.severity == "error" {
        gpui_kit::component::alert::AlertVariant::Error
    } else {
        gpui_kit::component::alert::AlertVariant::Warning
    };
    let key = skill_diag_key(issue);
    qaqh_gpui_kit::kit::alert_banner(
        format!("skill-diag-{idx}"),
        variant,
        Some(SharedString::from(issue.path.clone())),
        issue.message.clone(),
    )
    .on_close(cx.listener(move |daemon, _, _, cx| {
        daemon.dismissed_skill_diags.insert(key.clone());
        cx.notify();
    }))
    .into_any_element()
}

fn render_skill_diagnostics(
    daemon: &DaemonStore,
    issues: &[SkillCatalogDiagnostic],
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let visible = visible_skill_diags(issues, &daemon.dismissed_skill_diags);
    if visible.is_empty() {
        return None;
    }
    if visible.len() <= SKILL_DIAG_FOLD_THRESHOLD {
        let rows = visible
            .into_iter()
            .enumerate()
            .map(|(idx, issue)| render_skill_diag_alert(idx, issue, cx));
        return Some(div().flex().flex_col().gap_1p5().children(rows).into_any_element());
    }

    let (errors, _warnings, summary_text) = skill_diag_summary(&visible);
    let tone = if errors > 0 { t.bad } else { t.warn };
    let icon = if errors > 0 {
        IconName::CircleAlert
    } else {
        IconName::TriangleAlert
    };
    let dismiss_keys: Vec<SkillDiagKey> = visible.iter().map(|i| skill_diag_key(i)).collect();
    let expanded = daemon.skill_diags_expanded;
    let header = div()
        .px_3()
        .py_2()
        .rounded(px(RADIUS_CONTROL))
        .bg(soft(tone, 0.08))
        .border_1()
        .border_color(soft(tone, 0.25))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).with_size(Size::XSmall).text_color(tone))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone)
                        .truncate()
                        .child(SharedString::from(summary_text)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(icon_button(
                    cx,
                    "skill-diags-toggle",
                    if expanded {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    },
                    tone,
                    if expanded {
                        "折叠提示"
                    } else {
                        "展开全部提示"
                    },
                    cx.listener(|daemon, _, _, cx| {
                        daemon.skill_diags_expanded = !daemon.skill_diags_expanded;
                        cx.notify();
                    }),
                    t,
                ))
                .child(icon_button(
                    cx,
                    "skill-diags-dismiss-all",
                    IconName::X,
                    tone,
                    "关闭全部提示",
                    cx.listener(move |daemon, _, _, cx| {
                        for key in &dismiss_keys {
                            daemon.dismissed_skill_diags.insert(key.clone());
                        }
                        daemon.skill_diags_expanded = false;
                        cx.notify();
                    }),
                    t,
                )),
        );

    let mut col = div().flex().flex_col().gap_1p5().child(header);
    if expanded {
        col = col.children(
            visible
                .into_iter()
                .enumerate()
                .map(|(idx, issue)| render_skill_diag_alert(idx, issue, cx)),
        );
    }
    Some(col.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diag(severity: &str, path: &str, message: &str) -> SkillCatalogDiagnostic {
        SkillCatalogDiagnostic {
            severity: severity.to_owned(),
            path: path.to_owned(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn visible_skill_diags_filters_dismissed_and_summarizes_counts() {
        let issues = vec![
            diag("warning", "a/SKILL.md", "shadowed"),
            diag("error", "b/SKILL.md", "missing description"),
            diag("warning", "c/SKILL.md", "shadowed"),
            diag("warning", "d/SKILL.md", "shadowed"),
        ];
        assert!(issues.len() > SKILL_DIAG_FOLD_THRESHOLD);

        let mut dismissed = HashSet::new();
        dismissed.insert(skill_diag_key(&issues[0]));
        let visible = visible_skill_diags(&issues, &dismissed);
        assert_eq!(visible.len(), 3);
        let (errors, warnings, text) = skill_diag_summary(&visible);
        assert_eq!((errors, warnings), (1, 2));
        assert!(text.contains("3 条 Skills 提示"));
        assert!(text.contains("1 错误"));
        assert!(text.contains("2 警告"));
    }
}

/// 渲染「工具 → Skills」2–3 列图标矩形卡片网格（点击选中查看详情）。
pub(crate) fn render_skills(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();
    let animate_motion = effective_motion(cx) != MotionLevel::Off;

    if daemon.skills_scanning && daemon.skills_report.is_none() {
        blocks.push(
            card(t)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        )
                        .child(shimmer_label(
                            "tools-scan-shimmer",
                            "正在扫描 daemon Skills 目录…",
                            t,
                        )),
                )
                .child(qaqh_gpui_kit::motion::skeleton_lines(
                    &[0.68, 0.86, 0.52],
                    t,
                    cx,
                ))
                .into_any_element(),
        );
        return blocks;
    }

    let Some(report) = &daemon.skills_report else {
        blocks.push(qaqh_gpui_kit::kit::empty_state(
            IconName::Sparkles,
            "尚未扫描 Skills 目录",
            "点击右上角「重新扫描」拉取 daemon Skills 目录。",
            None,
            t,
        ));
        return blocks;
    };

    if let Some(diag_block) =
        render_skill_diagnostics(daemon, &report.diagnostics, cx, t)
    {
        blocks.push(diag_block);
    }

    let project_skills: Vec<SkillCatalogEntry> = report
        .skills
        .iter()
        .filter(|skill| skill.scope == "project")
        .cloned()
        .collect();
    let user_skills: Vec<SkillCatalogEntry> = report
        .skills
        .iter()
        .filter(|skill| skill.scope != "project")
        .cloned()
        .collect();

    blocks.push(skill_group_grid(
        daemon,
        "project",
        "项目级",
        "工作区目录内由 daemon catalog 自动发现",
        IconName::FolderTree,
        &project_skills,
        "当前工作区 catalog 没有 project skills。",
        animate_motion,
        window,
        cx,
        t,
    ));
    blocks.push(skill_group_grid(
        daemon,
        "user",
        "用户级",
        "全局用户目录与内置包（点击卡片查看完整说明与路径）",
        IconName::UserRound,
        &user_skills,
        "catalog 没有 user skills。",
        animate_motion,
        window,
        cx,
        t,
    ));
    blocks
}

#[allow(clippy::too_many_arguments)]
fn skill_group_grid(
    daemon: &DaemonStore,
    group_key: &'static str,
    title: &'static str,
    hint: &'static str,
    icon: IconName,
    skills: &[SkillCatalogEntry],
    empty_text: &'static str,
    _animate_motion: bool,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).with_size(Size::XSmall).text_color(t.dim))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(title),
                )
                .child(pill(&skills.len().to_string(), t.dim, t)),
        )
        .child(div().text_xs().text_color(t.faint).child(hint));

    let body: AnyElement = if skills.is_empty() {
        qaqh_gpui_kit::kit::empty_state(icon, title, empty_text, None, t)
    } else {
        let count = skills.len();
        let cols = grid_cols(window);
        let mut tiles = Vec::with_capacity(count);
        let mut selected_entries: Vec<&SkillCatalogEntry> = Vec::new();

        for (idx, item) in skills.iter().enumerate() {
            let path = item.path.clone();
            let selected = daemon.expanded_skills.contains(&path);
            if selected {
                selected_entries.push(item);
            }
            let toggle_path = path.clone();
            let tint = stable_skill_tint(&item.name, t);
            let leading = match skill_icon(&item.name) {
                Some(ic) => icon_tile(ic, tint),
                None => monogram_tile(skill_monogram(&item.name), tint),
            };
            let origin_label = if item.origin == "bundled" {
                "内置"
            } else if item.origin == "project" {
                "项目"
            } else {
                "用户"
            };

            let tile = div()
                .id(SharedString::from(format!("skill-tile-{group_key}-{idx}")))
                .flex_1()
                .min_w_0()
                .p_3()
                .rounded(px(RADIUS_CARD))
                .bg(if selected {
                    soft(t.accent, 0.06)
                } else {
                    t.card
                })
                .border_1()
                .border_color(if selected { t.accent } else { t.border })
                .cursor_pointer()
                .hover(|s| s.border_color(if selected { t.accent } else { soft(tint, 0.45) }))
                .on_click(cx.listener(move |daemon, _, _, cx| {
                    if !daemon.expanded_skills.remove(&toggle_path) {
                        daemon.expanded_skills.clear();
                        daemon.expanded_skills.insert(toggle_path.clone());
                    }
                    cx.notify();
                }))
                .flex()
                .items_start()
                .gap_3()
                .child(leading)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text)
                                        .truncate()
                                        .child(SharedString::from(item.name.clone())),
                                )
                                .child(pill(
                                    origin_label,
                                    if item.origin == "bundled" {
                                        t.accent
                                    } else {
                                        t.dim
                                    },
                                    t,
                                )),
                        )
                        .when(!item.description.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(t.dim)
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .child(SharedString::from(item.description.clone())),
                            )
                        }),
                );

            tiles.push(stagger_enter(
                format!("skill-stagger-{group_key}-{}-{idx}", daemon.page_epoch),
                idx,
                count,
                tile.into_any_element(),
                window,
                cx,
            ));
        }

        let mut stack = div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(tile_grid(tiles, cols));

        for entry in selected_entries {
            let close_path = entry.path.clone();
            stack = stack.child(
                card(t)
                    .p_3p5()
                    .border_color(soft(t.accent, 0.35))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text)
                                            .child(SharedString::from(entry.name.clone())),
                                    )
                                    .child(pill(&entry.scope, t.dim, t))
                                    .child(pill(&entry.origin, t.accent, t)),
                            )
                            .child(button(
                                cx,
                                BtnKind::Ghost,
                                SharedString::from(format!("skill-detail-close-{group_key}")),
                                "收起详情",
                                t,
                                cx.listener(move |daemon, _, _, cx| {
                                    daemon.expanded_skills.remove(&close_path);
                                    cx.notify();
                                }),
                            )),
                    )
                    .when(!entry.description.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(t.text)
                                .child(SharedString::from(entry.description.clone())),
                        )
                    })
                    .child(
                        div()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(entry.path.clone())),
                    ),
            );
        }

        stack.into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .gap_2p5()
        .child(header)
        .child(body)
        .into_any_element()
}
