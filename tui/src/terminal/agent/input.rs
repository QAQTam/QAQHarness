//! 键与指针路由。
//!
//! 鼠标只解释已发布帧；键和后端消息改路由后立刻作废那一帧。

use ratatui::crossterm::event::{KeyCode, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::app::{App, AppMsg, ModalHit, WorkspaceHit};
use crate::ui::v2::hit::{AgentTarget, PointerTarget, ScrollbarPart};
use crate::ui::v2::route::{self, ModalRoute, ScreenRoute};
use crate::ui::v2::scrollbar::ScrollbarMetrics;

use super::draw::FramePublisher;
use super::fullscreen::{
    FullscreenView, MessageHit, activate_message_action, handle_fullscreen_menu_key,
};
use super::pointer::{PointerAction, PointerEvent};

pub(super) fn handle_message(
    app: &mut App,
    msg: AppMsg,
    frames: &mut FramePublisher,
    fullscreen_view: &mut FullscreenView,
) -> bool {
    // 每条消息都重新解析 route：批次里前面那条键可能已经切了页，后面的消息
    // 不能再用批次开始时的旧 route（spec §3.3 / P0-C-3）。
    let route = route::resolve(app);

    // 焦点丢失 = 合成 Leave：指针状态作废，但屏幕内容没变，帧仍然可信。
    if matches!(msg, AppMsg::FocusLost) {
        let changed = fullscreen_view.pointer_state.visual() != Default::default();
        reset_pointer_state(app, fullscreen_view, PointerEvent::FocusLost);
        return changed;
    }

    if let AppMsg::Mouse(mouse) = msg {
        // 鼠标只能解释用户已经看到的那一帧。帧路由和当前路由不一致，说明中间
        // 切了页 / 开了弹窗；旧坐标必须作废，等下一次重绘。
        if frames.route() != Some(&route) {
            frames.invalidate();
            reset_pointer_state(app, fullscreen_view, PointerEvent::RouteChanged);
            return true;
        }
        return handle_pointer(app, frames, fullscreen_view, &route, mouse);
    }

    let is_key = matches!(msg, AppMsg::Key(_));
    let changed = !matches!(msg, AppMsg::Tick);
    handle_non_mouse_message(app, msg, &route, fullscreen_view);
    // 键可能改路由 / 滚动 / 模态；后端消息可能开新 overlay。只要画面可能变了，
    // 已发布帧立刻作废，后续鼠标等下一次重绘（spec §3.3 / P0-C-2）。
    if is_key || route::resolve(app) != route {
        frames.invalidate();
        clear_pointer_state(app, fullscreen_view);
    }
    changed
}

/// 帧失效时一并清掉指针的瞬时视觉状态：旧帧的 hover/pressed 不允许残留到新画面。
pub(super) fn clear_pointer_state(app: &mut App, fullscreen_view: &mut FullscreenView) {
    reset_pointer_state(app, fullscreen_view, PointerEvent::Leave);
}

pub(super) fn reset_pointer_state(
    app: &mut App,
    fullscreen_view: &mut FullscreenView,
    event: PointerEvent,
) {
    let _ = fullscreen_view.pointer_state.handle(None, event);
    sync_pointer_visual(app, fullscreen_view);
}

/// 把唯一状态机 `PointerState` 派生为绘制镜像。
///
/// `App::*_hover/pressed`、`FullscreenState`、`MessageMenu` 的鼠标字段都只是
/// 渲染缓存；生产路径不再直接写它们。
fn sync_pointer_visual(app: &mut App, fullscreen_view: &mut FullscreenView) {
    let visual = fullscreen_view.pointer_state.visual();
    app.modal_hover = match visual.hovered.as_ref() {
        Some(PointerTarget::Modal(hit)) => Some(*hit),
        _ => None,
    };
    app.modal_pressed = match visual.pressed.as_ref() {
        Some(PointerTarget::Modal(hit)) => Some(*hit),
        _ => None,
    };
    app.workspace_hover = match visual.hovered.as_ref() {
        Some(PointerTarget::Workspace(hit)) => Some(*hit),
        _ => None,
    };
    app.workspace_pressed = match visual.pressed.as_ref() {
        Some(PointerTarget::Workspace(hit)) => Some(*hit),
        _ => None,
    };

    let back = PointerTarget::Agent(AgentTarget::BackToLatest);
    fullscreen_view.pointer.back_to_latest_hover = visual.hovered.as_ref() == Some(&back);
    fullscreen_view.pointer.back_to_latest_pressed = visual.pressed.as_ref() == Some(&back);
    let load_older = PointerTarget::Agent(AgentTarget::LoadOlder);
    fullscreen_view.pointer.load_older_hover = visual.hovered.as_ref() == Some(&load_older);
    fullscreen_view.pointer.load_older_pressed = visual.pressed.as_ref() == Some(&load_older);

    let sidebar_index = |target: &PointerTarget| match target {
        PointerTarget::Agent(AgentTarget::SidebarRow(index)) => Some(*index),
        _ => None,
    };
    fullscreen_view.pointer.sidebar_hover = visual.hovered.as_ref().and_then(sidebar_index);
    fullscreen_view.pointer.sidebar_pressed = visual.pressed.as_ref().and_then(sidebar_index);
    fullscreen_view.pointer.hovered_button = visual
        .hovered
        .as_ref()
        .and_then(crate::ui::v2::fullscreen::ChromeButton::from_target);
    fullscreen_view.pointer.pressed_button = visual
        .pressed
        .as_ref()
        .and_then(crate::ui::v2::fullscreen::ChromeButton::from_target);

    let menu_hover = visual
        .hovered
        .as_ref()
        .and_then(|target| menu_row_for(fullscreen_view, Some(target)));
    let menu_pressed = visual
        .pressed
        .as_ref()
        .and_then(|target| menu_row_for(fullscreen_view, Some(target)));
    if let Some(menu) = fullscreen_view.menu.as_mut() {
        menu.hover = menu_hover;
        menu.pressed = menu_pressed;
    }
}

fn handle_non_mouse_message(
    app: &mut App,
    msg: AppMsg,
    route: &ScreenRoute,
    fullscreen_view: &mut FullscreenView,
) {
    if *route == ScreenRoute::Agent
        && fullscreen_view.menu.is_some()
        && matches!(&msg, AppMsg::Paste(_))
    {
        return;
    }
    if *route == ScreenRoute::Agent
        && fullscreen_view.menu.is_some()
        && let AppMsg::Key(key) = &msg
    {
        handle_fullscreen_menu_key(app, fullscreen_view, key);
        return;
    }
    if let AppMsg::Key(key) = &msg
        && *route == ScreenRoute::Agent
        && !app.sidebar.focused
    {
        match key.code {
            KeyCode::PageUp => {
                fullscreen_view.page_up(app);
                return;
            }
            KeyCode::PageDown => {
                fullscreen_view.scroll_down(app, 20);
                return;
            }
            _ => {}
        }
    }
    if let AppMsg::Key(key) = &msg
        && key.code == KeyCode::Esc
        && route::resolve(app) == ScreenRoute::Workspace(route::WorkspaceRoute::Todo)
    {
        clear_pointer_state(app, fullscreen_view);
        app.show_workspace = false;
        return;
    }
    if matches!(msg, AppMsg::Key(_)) {
        clear_pointer_state(app, fullscreen_view);
    }
    app.handle(msg);
}

/// 鼠标事件 → `PointerState` → 语义动作。命中只来自已发布帧，不再重算布局。
fn handle_pointer(
    app: &mut App,
    frames: &mut FramePublisher,
    fullscreen_view: &mut FullscreenView,
    route: &ScreenRoute,
    mouse: MouseEvent,
) -> bool {
    let event = match mouse.kind {
        MouseEventKind::Moved => PointerEvent::Moved {
            column: mouse.column,
            row: mouse.row,
        },
        MouseEventKind::Down(button) => PointerEvent::Down {
            button,
            column: mouse.column,
            row: mouse.row,
        },
        MouseEventKind::Up(button) => PointerEvent::Up {
            button,
            column: mouse.column,
            row: mouse.row,
        },
        MouseEventKind::Drag(button) => PointerEvent::Drag {
            button,
            column: mouse.column,
            row: mouse.row,
        },
        MouseEventKind::ScrollUp => PointerEvent::ScrollUp {
            column: mouse.column,
            row: mouse.row,
        },
        MouseEventKind::ScrollDown => PointerEvent::ScrollDown {
            column: mouse.column,
            row: mouse.row,
        },
        _ => return false,
    };
    let action = fullscreen_view
        .pointer_state
        .handle(frames.current(), event);
    let changed = action != PointerAction::None;
    dispatch_pointer_action(app, frames, fullscreen_view, route, action);
    sync_pointer_visual(app, fullscreen_view);
    changed
}

fn dispatch_pointer_action(
    app: &mut App,
    frames: &mut FramePublisher,
    fullscreen_view: &mut FullscreenView,
    route: &ScreenRoute,
    action: PointerAction,
) {
    match action {
        PointerAction::None | PointerAction::Redraw => {}
        PointerAction::Invalidate => frames.invalidate(),
        PointerAction::Pressed {
            target,
            column,
            row,
        } => {
            if fullscreen_view.menu.is_some()
                && menu_row_for(fullscreen_view, Some(&target)).is_none()
            {
                fullscreen_view.close_menu();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
                return;
            }
            if let PointerTarget::Agent(AgentTarget::Message {
                turn_id,
                block_id,
                role,
            }) = target
            {
                fullscreen_view.open_menu(
                    MessageHit {
                        turn_id,
                        block_id,
                        role,
                    },
                    column,
                    row,
                );
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
        }
        PointerAction::Activate { target, row, .. } => match target {
            PointerTarget::Modal(hit) => {
                dispatch_modal_hit(app, hit);
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Workspace(hit) => {
                dispatch_workspace_hit(app, hit);
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::BackToLatest) => {
                app.scroll_bottom();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::LoadOlder) => {
                app.load_older();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::SidebarRow(index)) => {
                app.sidebar_activate_row(index);
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::SidebarNew) => {
                app.sidebar_new_session();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::SidebarArchive) => {
                app.sidebar_toggle_archived();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::SidebarFilter) => {
                app.sidebar_start_filter();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::ToggleSidebar) => {
                app.toggle_sidebar();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::CycleMode) => {
                app.toggle_mode();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::A2uiToggle) => {
                app.toggle_a2ui_collapsed();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::A2uiCycle) => {
                app.cycle_a2ui_surface();
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::HomeSession { session_id }) => {
                app.open_session_tab(&session_id);
                fullscreen_view.pointer_state.clear();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::MenuAction(action)) => {
                if action.enabled() {
                    activate_message_action(app, fullscreen_view, action);
                    fullscreen_view.pointer_state.clear();
                    frames.invalidate();
                }
            }
            PointerTarget::Scrollbar(ScrollbarPart::Track) => {
                if let Some(metrics) = scrollbar_metrics(app, fullscreen_view) {
                    set_scroll_offset(app, fullscreen_view, metrics.offset_for_track_row(row));
                    frames.invalidate();
                }
            }
            PointerTarget::Agent(AgentTarget::Thinking { block_id, .. }) => {
                if app.toggle_thinking_expanded(&block_id) {
                    frames.invalidate();
                }
            }
            PointerTarget::Agent(AgentTarget::Tool { block_id, .. }) => {
                if app.toggle_tool_expanded(&block_id) {
                    frames.invalidate();
                }
            }
            PointerTarget::Agent(AgentTarget::Subagents) => {
                app.cycle_subagent();
                frames.invalidate();
            }
            PointerTarget::Agent(AgentTarget::Message { .. }) => {
                // Message rows open their menu on press; a stale release is a no-op.
            }
            _ => {}
        },
        PointerAction::Scroll { up, column, .. } => {
            match route {
                ScreenRoute::Workspace(workspace_route) => {
                    handle_workspace_scroll(app, workspace_route, up)
                }
                ScreenRoute::Agent => {
                    if app.is_sidebar_visible()
                        && column < crate::ui::v2::sidebar::rail_width(app.terminal_width)
                    {
                        app.sidebar_scroll_list(up, 3);
                    } else if up {
                        fullscreen_view.scroll_up(app, 3);
                    } else {
                        fullscreen_view.scroll_down(app, 3);
                    }
                }
                // 卡片悬浮在对话上，背景不可点也不该跟着滚：滚轮直接滚动
                // 卡片内容（Grok 的 blocking card 同款语义）。
                ScreenRoute::Modal(modal_route) => {
                    const WHEEL_LINES: usize = 3;
                    if up {
                        modal_wheel_scroll_up(app, *modal_route, WHEEL_LINES);
                    } else {
                        app.modal_wheel_scroll(*modal_route, WHEEL_LINES);
                    }
                }
            }
            frames.invalidate();
        }
        PointerAction::CaptureStarted { .. } | PointerAction::CaptureEnded { .. } => {}
        PointerAction::CaptureDragged {
            target,
            row,
            grab_offset,
            ..
        } => {
            if target == PointerTarget::Scrollbar(ScrollbarPart::Thumb)
                && let Some(metrics) = scrollbar_metrics(app, fullscreen_view)
            {
                set_scroll_offset(
                    app,
                    fullscreen_view,
                    metrics.offset_for_drag_row(row, grab_offset.1),
                );
                frames.invalidate();
            }
        }
        PointerAction::CaptureCancelled { .. } => {}
    }
}

fn scrollbar_metrics(app: &App, view: &FullscreenView) -> Option<ScrollbarMetrics> {
    let session = app.active_session()?;
    let body = view.body_area;
    let track = Rect::new(
        body.x.saturating_add(body.width.saturating_sub(1)),
        body.y,
        1,
        body.height,
    );
    ScrollbarMetrics::new(
        track,
        view.transcripts.len_for(&session.session_id),
        usize::from(view.body_height),
        session.scroll.follow,
        if session.pinned_user_turn.is_some() {
            view.viewport_offset
        } else {
            session.scroll.visual_offset()
        },
    )
}

fn set_scroll_offset(app: &mut App, view: &FullscreenView, offset: usize) {
    let max = view.max_offset(app);
    if let Some(session) = app.active_session_mut() {
        session.pending_user_pin = None;
        session.pinned_user_turn = None;
        session.scroll.follow = false;
        session.scroll.offset = offset.min(max);
    }
}

/// 命中目标对应的菜单行下标；非菜单行（含菜单外框）返回 `None`。
fn menu_row_for(view: &FullscreenView, target: Option<&PointerTarget>) -> Option<usize> {
    let Some(PointerTarget::Agent(AgentTarget::MenuAction(action))) = target else {
        return None;
    };
    view.menu.as_ref().and_then(|menu| {
        menu.actions()
            .iter()
            .position(|candidate| candidate == action)
    })
}

fn handle_workspace_scroll(app: &mut App, route: &route::WorkspaceRoute, up: bool) {
    match route {
        route::WorkspaceRoute::Sessions { .. }
        | route::WorkspaceRoute::History { detail: false, .. }
        | route::WorkspaceRoute::Subagents { .. } => {
            app.workspace_move_selection(if up { -1 } else { 1 });
        }
        // 设置卡片：滚轮直接滚视口（内容在卡片里，会话视口没有意义）。
        route::WorkspaceRoute::Settings => app.settings_scroll(up, 3),
        route::WorkspaceRoute::Account => app.account_scroll(up, 3),
        route::WorkspaceRoute::History { detail: true, .. } => {
            app.workspace_scroll_view(up, 3);
        }
        route::WorkspaceRoute::Todo | route::WorkspaceRoute::Subagent { .. } => {
            if up {
                app.scroll_up(3);
            } else {
                app.scroll_down(3);
            }
        }
        route::WorkspaceRoute::Help => {}
        // 远端页滚的是它自己的视口（里面有二维码），不是会话视口。
        route::WorkspaceRoute::Remote => app.remote_scroll(up, 3),
    }
}

fn dispatch_workspace_hit(app: &mut App, hit: WorkspaceHit) {
    match hit {
        WorkspaceHit::SessionRow(index) => app.workspace_open_session(index),
        // 分组头：无 Enter 级动作（新建走键盘 n），鼠标点击保持无操作。
        WorkspaceHit::GroupRow(_) => {}
        WorkspaceHit::HistoryTurn(index) => app.workspace_open_history(index),
        WorkspaceHit::TodoTask(_) => app.workspace_toggle_todo_detail(),
        WorkspaceHit::SubagentRow(index) => app.workspace_open_subagent(index),
        WorkspaceHit::SettingsRow(index) => app.mouse_settings_row(index),
        WorkspaceHit::Account(action) => app.account_action(action),
        WorkspaceHit::Back => app.workspace_back(),
    }
}

/// 命中 → 动作。全部复用键盘路径已有的方法，不另开语义。
fn dispatch_modal_hit(app: &mut App, hit: ModalHit) {
    match hit {
        ModalHit::AskOption { question, option } => app.mouse_ask_option(question, option),
        ModalHit::AskCustom { question } => app.mouse_ask_custom(question),
        ModalHit::PermissionApprove => {
            app.respond_permission_with_scope(crate::protocol::PermissionGrantScope::Once)
        }
        ModalHit::PermissionApproveSession => {
            app.respond_permission_with_scope(crate::protocol::PermissionGrantScope::Session)
        }
        ModalHit::PermissionApprovePersistent => {
            app.respond_permission_with_scope(crate::protocol::PermissionGrantScope::Persistent)
        }
        ModalHit::PermissionDeny => app.respond_permission(false),
        ModalHit::PermissionTrust => app.mouse_permission_toggle_trust(),
    }
}

/// 滚轮向上滚卡片：与 `App::modal_wheel_scroll` 的向下方向对称（面板的
/// scroll 字段是 usize/u16 饱和类型，向上滚就是 saturating_sub）。
fn modal_wheel_scroll_up(app: &mut App, route: ModalRoute, lines: usize) {
    let session_id = match app.active_session_id() {
        Some(id) => id,
        None => return,
    };
    let session = match app.sessions.get_mut(&session_id) {
        Some(session) => session,
        None => return,
    };
    match route {
        ModalRoute::Permission => {
            if let Some(panel) = session.pending_permissions.first_mut() {
                panel.scroll = panel.scroll.saturating_sub(lines);
            }
        }
        ModalRoute::Ask => {
            if let Some(panel) = session.pending_ask.as_mut() {
                panel.scroll = panel.scroll.saturating_sub(lines as u16);
            }
        }
        ModalRoute::Confirm
        | ModalRoute::AttachPath
        | ModalRoute::CwdInput
        | ModalRoute::Thinking => {}
    }
}
