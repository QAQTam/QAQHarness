//! 全局命令面板（`Ctrl+K` / TitleBar 入口）：
//! 复用 `gpui-component::command::Command` + `Presence` 物理进退场动效，
//! 支持会话模糊跳转、工作台快捷操作、实时主题包切换与当前会话动作。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, MouseButton, SharedString, Window, div, px, relative,
};
use qaqh_gpui_kit::kit::{RADIUS_CARD, kbd, shadow_popover, soft};
use qaqh_gpui_kit::motion::{presence_overlay, scroll_bounce_enabled};
use qaqh_gpui_kit::settings;
use qaqh_gpui_kit::theme::{ActiveTheme as _, Palette, ThemeMode};
use qaqh_gpui_session::store::SettingsEditor;
use qaqh_protocol::{ActivityState, SessionId};

use crate::daemon::{DaemonStore, PrimarySection, clean_session_title};

/// 全局命令面板交互状态（挂于 `DaemonStore`）。
pub struct CommandPaletteState {
    pub open: bool,
    pub command: Entity<CommandState>,
}

impl CommandPaletteState {
    pub fn new(window: &mut Window, cx: &mut Context<DaemonStore>) -> Self {
        let command = cx.new(|cx| CommandState::new(window, cx));
        Self {
            open: false,
            command,
        }
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<DaemonStore>) {
        self.open = true;
        self.command.update(cx, |state, cx| {
            state.set_query("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<DaemonStore>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<DaemonStore>) {
        if self.open {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }
}

#[derive(Clone)]
enum PaletteAction {
    NewSession,
    ToggleSidebar,
    ToggleTerminal,
    OpenSettings(SettingsEditor),
    FocusSidebarSearch,
    Navigate(PrimarySection),
    SetThemeMode(ThemeMode),
    SetThemeId(String),
    SelectSession(SessionId),
    ToggleOverview,
    ToggleGitHub,
    FocusSessionSearch,
}

fn execute_action(
    action: PaletteAction,
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
) {
    daemon.palette.open = false;
    match action {
        PaletteAction::NewSession => daemon.open_startup(None, window, cx),
        PaletteAction::ToggleSidebar => daemon.toggle_sidebar_manual(None, cx),
        PaletteAction::ToggleTerminal => crate::shell_panel::toggle(daemon, window, cx),
        PaletteAction::OpenSettings(editor) => daemon.open_settings(editor, window, cx),
        PaletteAction::FocusSidebarSearch => {
            daemon.toggle_sidebar_manual(Some(true), cx);
            daemon
                .session_search
                .update(cx, |field, cx| field.focus(window, cx));
        }
        PaletteAction::Navigate(section) => daemon.navigate(section, window, cx),
        PaletteAction::SetThemeMode(mode) => {
            settings::update(cx, |content| content.appearance.theme_mode = mode);
        }
        PaletteAction::SetThemeId(theme_id) => {
            settings::update(cx, |content| content.appearance.theme_id = theme_id);
        }
        PaletteAction::SelectSession(session_id) => {
            daemon.select(session_id, window, cx);
        }
        PaletteAction::ToggleOverview => {
            if let Some(current) = daemon.current.clone() {
                current.update(cx, |store, cx| {
                    if store.code_panel.is_open() {
                        qaqh_gpui_session::code_panel::close(store, cx);
                    } else {
                        qaqh_gpui_session::code_panel::open_tab(
                            store,
                            qaqh_gpui_session::code_panel::DrawerTab::Git,
                            cx,
                        );
                    }
                });
            }
        }
        PaletteAction::ToggleGitHub => {
            if let Some(current) = daemon.current.clone() {
                current.update(cx, |store, cx| {
                    if store.github.drawer_open {
                        qaqh_gpui_session::github::drawer::close(store, cx);
                    } else {
                        qaqh_gpui_session::github::drawer::open(store, cx);
                    }
                });
            }
        }
        PaletteAction::FocusSessionSearch => {
            if let Some(current) = daemon.current.clone() {
                current.update(cx, |store, cx| {
                    store.search_open = true;
                    store.search.update(cx, |field, cx| field.focus(window, cx));
                    cx.notify();
                });
            }
        }
    }
    cx.notify();
}

/// 渲染带 `Presence` 物理进退场与压暗遮罩的居中命令面板。
pub(crate) fn render(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let presence = presence_overlay("command-palette-modal", daemon.palette.open, 175, window, cx);
    if !presence.should_render() {
        return None;
    }
    let p = presence.progress.clamp(0.0, 1.0);

    let mut groups: Vec<CommandGroup> = Vec::new();
    let mut actions: Vec<Vec<PaletteAction>> = Vec::new();

    // 1. 当前会话上下文动作（存在活跃会话时置顶展示）
    if daemon.current.is_some() {
        let mut g = CommandGroup::new().label("当前会话");
        let mut a = Vec::new();
        g = g
            .item(
                CommandItem::new()
                    .label("打开 / 收起概览面板（Git / 文件 / 预览）")
                    .icon(IconName::GitCompare)
                    .keywords(["overview", "git", "diff", "files", "preview", "概览"]),
            )
            .item(
                CommandItem::new()
                    .label("打开 / 收起 GitHub 抽屉")
                    .icon(IconName::Github)
                    .keywords(["github", "pr", "ci", "actions"]),
            )
            .item(
                CommandItem::new()
                    .label("搜索当前会话消息")
                    .icon(IconName::Search)
                    .keywords(["find", "search", "ctrl+f", "消息"]),
            );
        a.extend([
            PaletteAction::ToggleOverview,
            PaletteAction::ToggleGitHub,
            PaletteAction::FocusSessionSearch,
        ]);
        groups.push(g);
        actions.push(a);
    }

    // 2. 快捷操作
    let current_mode = settings::get(cx).appearance.theme_mode;
    let next_mode = current_mode.next();
    let quick_items: Vec<(CommandItem, PaletteAction)> = vec![
        (
            CommandItem::new()
                .label("新建对话")
                .icon(IconName::MessageSquarePlus)
                .keywords(["new", "chat", "session", "ctrl+n"]),
            PaletteAction::NewSession,
        ),
        (
            CommandItem::new()
                .label(if daemon.sidebar_open {
                    "收起侧栏"
                } else {
                    "展开侧栏"
                })
                .icon(IconName::PanelLeft)
                .keywords(["sidebar", "toggle", "ctrl+b"]),
            PaletteAction::ToggleSidebar,
        ),
        (
            CommandItem::new()
                .label(if daemon.shell_dock_open {
                    "收起底部交互终端"
                } else {
                    "打开底部交互终端"
                })
                .icon(IconName::SquareTerminal)
                .keywords(["terminal", "shell", "pwsh", "bash"]),
            PaletteAction::ToggleTerminal,
        ),
        (
            CommandItem::new()
                .label("打开设置")
                .icon(IconName::Settings)
                .keywords(["settings", "preferences", "config", "ctrl+,"]),
            PaletteAction::OpenSettings(SettingsEditor::Local),
        ),
        (
            CommandItem::new()
                .label("打开资源与渲染监控")
                .icon(IconName::Activity)
                .keywords(["monitor", "fps", "gpu", "ram", "cpu", "监控"]),
            PaletteAction::OpenSettings(SettingsEditor::Monitor),
        ),
        (
            CommandItem::new()
                .label("聚焦侧栏会话搜索")
                .icon(IconName::Search)
                .keywords(["sidebar", "filter", "search", "筛选"]),
            PaletteAction::FocusSidebarSearch,
        ),
        (
            CommandItem::new()
                .label("切换到「工具」页")
                .icon(IconName::Wrench)
                .keywords(["tools", "skills", "mcp", "plugins", "hooks"]),
            PaletteAction::Navigate(PrimarySection::Tools),
        ),
        (
            CommandItem::new()
                .label("切换到「团队」页")
                .icon(IconName::Users)
                .keywords(["team", "tasks", "roster", "协作"]),
            PaletteAction::Navigate(PrimarySection::Team),
        ),
        (
            CommandItem::new()
                .label("切换到「接入」页")
                .icon(IconName::KeyRound)
                .keywords(["access", "providers", "models", "account", "账号"]),
            PaletteAction::Navigate(PrimarySection::Access),
        ),
        (
            CommandItem::new()
                .label("切换到「GitHub」工作台")
                .icon(IconName::Github)
                .keywords(["github", "workbench", "repos", "issues"]),
            PaletteAction::Navigate(PrimarySection::GitHub),
        ),
        (
            CommandItem::new()
                .label(format!(
                    "切换明暗模式（当前：{} → {}）",
                    current_mode.label(),
                    next_mode.label()
                ))
                .icon(match next_mode {
                    ThemeMode::System => IconName::Monitor,
                    ThemeMode::Light => IconName::Sun,
                    ThemeMode::Dark => IconName::Moon,
                })
                .keywords(["theme", "light", "dark", "system", "appearance", "明暗"]),
            PaletteAction::SetThemeMode(next_mode),
        ),
    ];
    let mut quick_group = CommandGroup::new().label("快捷操作");
    let mut quick_actions = Vec::with_capacity(quick_items.len());
    for (item, act) in quick_items {
        quick_group = quick_group.item(item);
        quick_actions.push(act);
    }
    groups.push(quick_group);
    actions.push(quick_actions);

    // 3. 主题风格快速切换
    let active_theme_id = cx.active_theme().id.clone();
    let mut theme_group = CommandGroup::new().label("外观主题");
    let mut theme_actions = Vec::new();
    for theme in cx.theme_registry().all() {
        let checked = theme.id == active_theme_id;
        theme_group = theme_group.item(
            CommandItem::new()
                .label(format!("主题：{}", theme.name))
                .icon(IconName::Palette)
                .checked(checked)
                .keywords([theme.id.clone(), theme.description.clone(), "theme".into()]),
        );
        theme_actions.push(PaletteAction::SetThemeId(theme.id.clone()));
    }
    if !theme_actions.is_empty() {
        groups.push(theme_group);
        actions.push(theme_actions);
    }

    // 4. 活跃会话快速跳转（最多展示 40 条）
    let active_session_id = daemon
        .current
        .as_ref()
        .map(|entity| entity.read(cx).session_id.clone());
    let mut session_group = CommandGroup::new().label("切换会话");
    let mut session_actions = Vec::new();
    for row in daemon.sessions.iter().filter(|s| !s.archived).take(40) {
        let title = clean_session_title(row, &daemon.workspaces);
        let ws = row
            .cwd
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let label: SharedString = if ws.is_empty() {
            title.clone()
        } else {
            SharedString::from(format!("{title} · {ws}"))
        };
        let icon = match row.activity {
            ActivityState::Running => IconName::LoaderCircle,
            ActivityState::WaitingUser => IconName::TriangleAlert,
            ActivityState::Cancelling => IconName::CirclePause,
            ActivityState::Idle => IconName::MessageSquare,
        };
        let checked = active_session_id.as_ref() == Some(&row.id);
        session_group = session_group.item(
            CommandItem::new()
                .label(label)
                .icon(icon)
                .checked(checked)
                .keywords([
                    title,
                    SharedString::from(ws.to_owned()),
                    SharedString::from(row.id.as_str().to_owned()),
                    SharedString::from("session"),
                ]),
        );
        session_actions.push(PaletteAction::SelectSession(row.id.clone()));
    }
    if !session_actions.is_empty() {
        groups.push(session_group);
        actions.push(session_actions);
    }

    let actions = Rc::new(actions);
    let daemon_confirm = cx.entity().downgrade();
    let daemon_cancel = cx.entity().downgrade();
    let palette_t = *t;

    let mut command = Command::new(&daemon.palette.command)
        .large()
        .bordered(false)
        .highlight_matches(true)
        .scroll_bounce(scroll_bounce_enabled(cx))
        .max_h(px(380.))
        .placeholder("输入命令、切换会话或搜索主题…")
        .on_confirm(move |ix, window, cx| {
            let Some(action) = actions
                .get(ix.section)
                .and_then(|group| group.get(ix.row))
                .cloned()
            else {
                return;
            };
            let _ = daemon_confirm.update(cx, |daemon, cx| {
                execute_action(action, daemon, window, cx);
            });
        })
        .on_cancel(move |_, cx| {
            let _ = daemon_cancel.update(cx, |daemon, cx| {
                daemon.palette.close(cx);
            });
        })
        .empty(move |_, _, _| {
            qaqh_gpui_kit::kit::empty_state(
                IconName::Search,
                "未找到匹配的命令或会话",
                "尝试输入英文关键词、会话名或主题名称",
                None,
                &palette_t,
            )
        })
        .footer(move |_, _, _| {
            div()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(palette_t.border_subtle)
                .bg(palette_t.surface_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .text_xs()
                .text_color(palette_t.dim)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(kbd("↑↓", &palette_t))
                                .child("选择"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(kbd("Enter", &palette_t))
                                .child("执行"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(kbd("Esc", &palette_t))
                                .child("关闭"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(palette_t.faint)
                        .child(
                            Icon::new(IconName::Sparkles)
                                .with_size(Size::XSmall)
                                .text_color(palette_t.accent),
                        )
                        .child("QAQHarness 命令面板"),
                )
        });

    for group in groups {
        command = command.group(group);
    }

    let modal_card = div()
        .id("command-palette-card")
        .w(px(580.))
        .max_w(relative(0.92))
        .mt(px((1.0 - p) * 14.0))
        .opacity(p)
        .rounded(px(RADIUS_CARD))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .shadow(shadow_popover(t))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(command);

    Some(
        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(soft(t.scrim, t.scrim.a * p))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(88.))
            .px_4()
            .on_click(cx.listener(|daemon, _, _, cx| {
                daemon.palette.close(cx);
            }))
            .child(modal_card)
            .into_any_element(),
    )
}

/// TitleBar 右侧紧凑命令面板入口胶囊（图标 + 提示 + `Ctrl+K` 键帽）。
pub(crate) fn titlebar_trigger(
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    div()
        .id("tb-command-palette")
        .h(px(28.))
        .px_2()
        .rounded(px(qaqh_gpui_kit::kit::RADIUS_CHIP))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.dim)
        .cursor_pointer()
        .hover({
            let hover = t.hover;
            let text = t.text;
            move |s| s.bg(hover).text_color(text)
        })
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("打开全局命令面板（Ctrl+K）")
                .build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|daemon, _, window, cx| {
            daemon.palette.toggle(window, cx);
        }))
        .child(
            Icon::new(IconName::Search)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        )
        .child(SharedString::from("命令"))
        .child(kbd(
            if cfg!(target_os = "macos") {
                "⌘K"
            } else {
                "Ctrl+K"
            },
            t,
        ))
        .into_any_element()
}
