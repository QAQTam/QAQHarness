//! V2 fullscreen Agent shell：事件循环、终端生命周期与输入分发。
//!
//! 当前只有一套生产 shell；App 自己持有 transcript 视口、滚动和鼠标命中状态。

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::stdout;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyEventKind, MouseEvent, MouseEventKind, poll,
    read,
};
use ratatui::crossterm::{event::KeyCode, execute};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};
use tokio::sync::mpsc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::session::SessionState;
use crate::app::transcript_view::TimelineBlockKind;
use crate::app::{App, AppMsg, ConnPhase, ModalHit, StartupIntent, WorkspaceHit};
use crate::runtime::{ConnectTarget, Runtime, RuntimeMsg};
use crate::theme::Theme;
use crate::ui::v2::hit::{
    AgentTarget, FrameHitMap, FrameId, HitMapBuilder, HitProbe, PointerTarget, ProbeFailure,
    ScrollbarPart,
};
use crate::ui::v2::modal;
use crate::ui::v2::route::{self, ModalRoute, ScreenRoute};
use crate::ui::v2::scrollbar::ScrollbarMetrics;
use crate::ui::v2::transcript::BlockState;
use crate::ui::v2::workspace;
use crate::app::NoticeLevel;
use crate::protocol::GoalStatus;

mod fullscreen;
mod pointer;
use fullscreen::{
    FullscreenView, MessageHit, activate_message_action, draw_fullscreen_agent,
    handle_fullscreen_menu_key,
};
use pointer::{PointerAction, PointerEvent};

/// 空闲 tick 周期：无动画时的最低唤醒频率（B2 门控下多数 tick 不绘制）。
const TICK_INTERVAL: Duration = Duration::from_millis(200);
/// 动画期 tick 周期：快于动画帧量子 [`FRAME_MILLIS`](crate::app::anim::FRAME_MILLIS)
/// （120ms），菊花 / shimmer / 余晖不跳帧；只在 [`App::is_animating`] 或侧栏
/// 余晖窗口内生效。
const TICK_ANIM_INTERVAL: Duration = Duration::from_millis(60);
const MAX_SLASH_ROWS: usize = 4;

/// 启动真实 fullscreen Agent shell。
///
/// 远端不再由本进程拼 HTTPS 直连：RingingV3 的跨机通路是配对（`PairingRequest`
/// + `iroh` 加密身份），远端机型接入留待 27.0.0 远端切片；本地 IPC 是唯一形态。
pub async fn run(no_spawn: bool, resume: bool) -> Result<()> {
    let (app_tx, mut app_rx) = mpsc::unbounded_channel::<AppMsg>();
    let (rt_tx, mut rt_rx) = mpsc::unbounded_channel::<RuntimeMsg>();
    {
        let bridge_tx = app_tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = rt_rx.recv().await {
                if bridge_tx.send(AppMsg::Runtime(msg)).is_err() {
                    break;
                }
            }
        });
    }

    let target = ConnectTarget::Local {
        launch_daemon_if_missing: !no_spawn,
    };
    let runtime = Runtime::start(rt_tx, target).await.map_err(|error| {
        // 握手拒绝是「两端版本不匹配」而不是网络故障——
        // 统一文案会让用户去查网络/防火墙，方向全错。
        if error.contains("握手被拒") || error.contains("HandshakeRejected") {
            anyhow::anyhow!(
                "协议代差：TUI 与 daemon 的 RingingV3 契约版本不匹配（握手被拒）。\n                 请把两端都更新到同一代 backend（qaqh-tui doctor 可看详细拒绝原因）"
            )
        } else {
            anyhow::anyhow!("连接 daemon 失败: {error}")
        }
    })?;

    let mut app = App::new(runtime.clone(), app_tx.clone());
    app.load_local_settings();
    app.show_workspace = false;
    app.fetch_session_list();
    // 首页信息行要展示当前模型 / BYOK 密钥状态：启动即拉，不等设置页打开。
    app.fetch_config();
    if resume {
        app.startup_intent = StartupIntent::Resume;
        app.session_cwd_filter = app.initial_cwd.clone().map(|cwd| {
            std::fs::canonicalize(&cwd)
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or(cwd)
        });
        app.open_session_list();
    }
    let theme = Theme::current();
    let mut terminal = match TerminalHost::init() {
        Ok(terminal) => terminal,
        Err(error) => {
            runtime.shutdown().await;
            return Err(error);
        }
    };

    let mut input = InputPump::new(app_tx.clone());
    let tick_period = Arc::new(AtomicU64::new(TICK_INTERVAL.as_millis() as u64));
    spawn_tick(app_tx.clone(), tick_period.clone());

    let mut fullscreen_view = FullscreenView::default();
    let result = run_loop(
        &mut terminal,
        &mut input,
        &mut app_rx,
        &mut app,
        &mut fullscreen_view,
        theme,
        &tick_period,
    )
    .await;

    input.suspend().await;
    terminal.disable_capture();
    runtime.shutdown().await;
    ratatui::restore();
    result
}

struct InputPump {
    tx: mpsc::UnboundedSender<AppMsg>,
    stop: Option<Arc<AtomicBool>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl InputPump {
    fn new(tx: mpsc::UnboundedSender<AppMsg>) -> Self {
        let mut pump = Self {
            tx,
            stop: None,
            handle: None,
        };
        pump.resume();
        pump
    }

    fn resume(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let tx = self.tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        self.stop = Some(stop);
        self.handle = Some(thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match poll(Duration::from_millis(10)) {
                    Ok(true) => match read() {
                        Ok(event) => {
                            let msg = match event {
                                Event::Key(key) if key.kind == KeyEventKind::Press => {
                                    AppMsg::Key(key)
                                }
                                Event::Paste(text) => AppMsg::Paste(text),
                                Event::Resize(_, _) => AppMsg::Resize,
                                // Fullscreen shell captures mouse input globally.
                                Event::Mouse(mouse) => AppMsg::Mouse(mouse),
                                // 焦点丢失 = 合成 Leave：hover/pressed/capture 全部作废。
                                Event::FocusLost => AppMsg::FocusLost,
                                _ => continue,
                            };
                            if tx.send(msg).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        }));
    }

    /// 暂停 crossterm 输入读取。
    ///
    /// 读取线程每次只 poll 10ms 后主动释放 crossterm 内部 event reader 锁；
    /// 终端重建时要读取 cursor
    /// position，若输入线程正阻塞在 `read/poll` 会等锁到超时（实测 2s 后 Agent
    /// View 直接退出）。因此所有可能重建终端对象的路径都必须先停止并 join 输入
    /// 线程，确保锁已经释放。
    async fn suspend(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        let Some(handle) = self.handle.take() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || handle.join()).await;
    }
}

fn spawn_tick(tx: mpsc::UnboundedSender<AppMsg>, period: Arc<AtomicU64>) {
    tokio::spawn(async move {
        loop {
            // 周期由 run_loop 每轮按「画面上有没有在动的东西」回写：动画期
            // 60ms（菊花/shimmer/余晖不跳帧），空闲 200ms。sleep 前读最新值，
            // 节奏切换在下一个周期生效，不需要通知机制。
            tokio::time::sleep(Duration::from_millis(period.load(Ordering::Relaxed))).await;
            if tx.send(AppMsg::Tick).is_err() {
                break;
            }
        }
    });
}

async fn run_loop(
    terminal: &mut TerminalHost,
    input: &mut InputPump,
    app_rx: &mut mpsc::UnboundedReceiver<AppMsg>,
    app: &mut App,
    fullscreen_view: &mut FullscreenView,
    theme: &'static Theme,
    tick_period: &AtomicU64,
) -> Result<()> {
    // 已发布帧：只有真正 flush 成功的帧才会进来，鼠标事件只查它。
    let mut frames = FramePublisher::default();
    // `QAQH_HIT_PROBE=1|strict`（spec §8.1）；默认关闭。
    let probe = HitProbe::from_env();
    let mut draw_gate = DrawGate::default();
    loop {
        if app.quit {
            break;
        }
        // 分区节奏：内容区是消息驱动的（消息到即整帧重绘，不进这里）；这里调的
        // 是动画类区域的采样率——菊花 / shimmer 在动就把 tick 提到 60ms，全部
        // 静止则回到 200ms。
        tick_period.store(
            if app.is_animating() {
                TICK_ANIM_INTERVAL.as_millis() as u64
            } else {
                TICK_INTERVAL.as_millis() as u64
            },
            Ordering::Relaxed,
        );
        let route = route::resolve(app);
        if route != ScreenRoute::Agent {
            fullscreen_view.close_menu();
        }
        let size = terminal.terminal.size()?;
        if terminal.note_terminal_size(size.width, size.height) {
            draw_gate.dirty = true;
            fullscreen_view.close_menu();
            terminal.terminal.autoresize()?;
            // resize 后旧坐标不再对应屏幕上的任何东西。
            frames.invalidate();
            reset_pointer_state(app, fullscreen_view, PointerEvent::Resized);
        }

        // 普通状态变化只走 ratatui 差分，不能清屏再画（usage/team/compact 会高频到达）。
        // 真正的终端恢复由 resize / run_pager 生命周期路径负责。
        // 首轮必画（冷启动画面），此后按门控判定。
        if draw_gate.should_draw(app.needs_draw()) {
            draw_and_publish(
                &mut terminal.terminal,
                &mut frames,
                app,
                theme,
                &route,
                fullscreen_view,
                probe,
            )?;
            draw_gate.did_draw(app.is_animating());
            app.redraw_requested = false;
        }
        if route == ScreenRoute::Agent {
            fullscreen_view.clamp_scroll(app);
        }

        let Some(msg) = app_rx.recv().await else {
            break;
        };
        draw_gate.dirty |= handle_message(app, msg, &mut frames, fullscreen_view);
        while let Ok(msg) = app_rx.try_recv() {
            draw_gate.dirty |= handle_message(app, msg, &mut frames, fullscreen_view);
            if app.quit {
                break;
            }
        }
        if let Some(text) = app.pending_pager.take() {
            input.suspend().await;
            let result = terminal.run_pager(&text);
            input.resume();
            // pager 销毁并重建了 alternate screen，旧帧不再对应任何画面。
            frames.invalidate();
            clear_pointer_state(app, fullscreen_view);
            draw_gate.dirty = true;
            result?;
        }
    }
    Ok(())
}

/// 首帧必画；消息批次只累积 dirty。动画停止后补一帧，避免滚动/渐显停在半途。
struct DrawGate {
    dirty: bool,
    was_animating: bool,
}

impl Default for DrawGate {
    fn default() -> Self {
        Self {
            dirty: true,
            was_animating: false,
        }
    }
}

impl DrawGate {
    fn should_draw(&self, requested: bool) -> bool {
        self.dirty || requested || self.was_animating
    }

    fn did_draw(&mut self, animating: bool) {
        self.dirty = false;
        self.was_animating = animating;
    }
}

/// 已发布帧的持有者。
///
/// 只有**真正 flush 成功**的帧才会出现在 `current` 里；鼠标事件只查它。
/// 任何会让画面与 `current` 不一致的操作都必须 `invalidate()`，让后续鼠标
/// 等到下一次成功绘制（spec §3.3）。
#[derive(Debug, Default)]
struct FramePublisher {
    current: Option<FrameHitMap>,
    next_frame_id: FrameId,
}

impl FramePublisher {
    /// 开始收集下一帧。帧序号只在 `publish` 成功后才推进。
    fn begin(
        &self,
        route: ScreenRoute,
        terminal_size: Size,
        scroll_offset: usize,
    ) -> HitMapBuilder {
        HitMapBuilder::new(self.next_frame_id, route, terminal_size, scroll_offset)
    }

    /// 发布一帧；几何不自洽或探针失败的帧**不发布**（鼠标等下一帧重绘）。
    ///
    /// `probe` 关闭时只跑 `validate` 几何门禁；`Warn`/`Strict` 时对真实渲染
    /// buffer 跑 spec §8.2 的全套自检。
    fn publish(
        &mut self,
        map: FrameHitMap,
        buffer: &Buffer,
        probe: HitProbe,
        expected_route: &ScreenRoute,
    ) -> Result<(), Vec<ProbeFailure>> {
        let failures = if probe.enabled() {
            map.probe(buffer, self.next_frame_id, expected_route).err()
        } else {
            map.validate().err().map(|_| Vec::new())
        };
        if let Some(failures) = failures {
            self.current = None;
            return Err(failures);
        }
        self.next_frame_id = map.frame_id.next();
        self.current = Some(map);
        Ok(())
    }

    fn invalidate(&mut self) {
        self.current = None;
    }

    fn route(&self) -> Option<&ScreenRoute> {
        self.current.as_ref().map(|frame| &frame.route)
    }

    /// 当前已发布帧；指针状态机只读它，不重算布局。
    fn current(&self) -> Option<&FrameHitMap> {
        self.current.as_ref()
    }

    /// 在已发布帧里查坐标；测试用 helper。生产事件走 `PointerState::handle`。
    #[cfg(test)]
    fn resolve(
        &self,
        column: u16,
        row: u16,
        button: ratatui::crossterm::event::MouseButton,
    ) -> Option<PointerTarget> {
        let frame = self.current.as_ref()?;
        match frame.resolve(column, row, button) {
            Ok(Some(region)) => Some(region.target.clone()),
            _ => None,
        }
    }
}

fn draw_and_publish<B>(
    terminal: &mut ratatui::Terminal<B>,
    frames: &mut FramePublisher,
    app: &App,
    theme: &Theme,
    route: &ScreenRoute,
    fullscreen_view: &mut FullscreenView,
    probe: HitProbe,
) -> Result<()>
where
    B: ratatui::backend::Backend,
    B::Error: Send + Sync + 'static,
{
    let size = terminal.size()?;
    let mut hit_map = frames.begin(
        route.clone(),
        Size::new(size.width, size.height),
        frame_scroll_offset(app, route),
    );
    let completed =
        terminal.draw(|frame| draw(frame, app, theme, route, fullscreen_view, &mut hit_map))?;
    match frames.publish(hit_map.finish(), completed.buffer, probe, route) {
        Ok(()) => Ok(()),
        Err(failures) => {
            let report = failures
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            if probe == HitProbe::Strict {
                return Err(anyhow::anyhow!(
                    "QAQH_HIT_PROBE=strict 失败（本帧不发布）：\n{report}"
                ));
            }
            // `Warn`：写结构化诊断，但不打断 TUI；本帧不发布，鼠标等下一帧。
            eprintln!("{report}");
            Ok(())
        }
    }
}

/// 这一帧对应的滚动量；用于 stale 判定与诊断。命中图必须描述**屏幕上
/// 实际画出的**内容，所以取视觉偏移（平滑滚动进行中与正文同步滑行）。
fn frame_scroll_offset(app: &App, route: &ScreenRoute) -> usize {
    match route {
        ScreenRoute::Agent => app
            .active_session()
            .map_or(0, |session| session.scroll.visual_offset()),
        ScreenRoute::Modal(ModalRoute::Ask) => app
            .active_session()
            .and_then(|session| session.pending_ask.as_ref())
            .map_or(0, |panel| usize::from(panel.scroll)),
        _ => 0,
    }
}

fn handle_message(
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
fn clear_pointer_state(app: &mut App, fullscreen_view: &mut FullscreenView) {
    reset_pointer_state(app, fullscreen_view, PointerEvent::Leave);
}

fn reset_pointer_state(app: &mut App, fullscreen_view: &mut FullscreenView, event: PointerEvent) {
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
                app.sidebar_open(index);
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
        PointerAction::Scroll { up, .. } => {
            match route {
                ScreenRoute::Workspace(workspace_route) => {
                    handle_workspace_scroll(app, workspace_route, up)
                }
                ScreenRoute::Agent => {
                    if up {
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
        ModalHit::PermissionApprove => app.respond_permission(true),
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

struct TerminalHost {
    terminal: DefaultTerminal,
    last_terminal_size: (u16, u16),
    capture_enabled: bool,
}

impl TerminalHost {
    /// alternate-screen fullscreen shell.
    ///
    /// `ratatui::init()` enables raw mode, enters the alternate screen and installs
    /// the panic restore hook. This host is the only owner of mouse / paste /
    /// focus-change capture; every enable has an idempotent disable counterpart.
    fn init() -> Result<Self> {
        let terminal = ratatui::init();
        let terminal_size = ratatui::crossterm::terminal::size().unwrap_or((0, 0));
        let mut host = Self {
            terminal,
            last_terminal_size: terminal_size,
            capture_enabled: false,
        };
        if let Err(error) = host.enable_capture() {
            host.disable_capture();
            ratatui::restore();
            return Err(error).context("启用终端输入");
        }
        Ok(host)
    }

    fn enable_capture(&mut self) -> Result<()> {
        if self.capture_enabled {
            return Ok(());
        }
        if let Err(error) = execute!(
            stdout(),
            EnableMouseCapture,
            EnableBracketedPaste,
            EnableFocusChange
        ) {
            let _ = execute!(
                stdout(),
                DisableFocusChange,
                DisableBracketedPaste,
                DisableMouseCapture
            );
            return Err(error.into());
        }
        self.capture_enabled = true;
        Ok(())
    }

    fn disable_capture(&mut self) {
        if !self.capture_enabled {
            return;
        }
        let _ = execute!(
            stdout(),
            DisableFocusChange,
            DisableBracketedPaste,
            DisableMouseCapture
        );
        self.capture_enabled = false;
    }

    fn note_terminal_size(&mut self, width: u16, height: u16) -> bool {
        let next = (width, height);
        let changed = self.last_terminal_size != next;
        self.last_terminal_size = next;
        changed
    }

    /// Suspend TUI for `$PAGER`, then restore the fullscreen shell.
    ///
    /// 正文先剥离全部转义序列再落盘（审计 F2）：`less -R` 直通 SGR、`sh`
    /// 缺失时的 `cat` 回退原样输出，模型 thinking 里的 OSC/CSI 序列会被
    /// 真实终端解释。临时文件走独占创建（CWE-377），不覆盖既有文件/符号链接。
    fn run_pager(&mut self, text: &str) -> Result<()> {
        let body = crate::app::pager::sanitize_body(text);
        let path = match crate::app::pager::write_temp_file(&std::env::temp_dir(), &body) {
            Ok(path) => path,
            // 与旧实现一致：写不出来就跳过 pager，不中断主循环。
            Err(_) => return Ok(()),
        };

        self.disable_capture();
        ratatui::restore();
        let command = format!(
            "{} {}",
            crate::app::pager::pager_cmd(std::env::var("PAGER").ok().as_deref()),
            crate::app::pager::shell_quote(&path.to_string_lossy()),
        );
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .status();
        if matches!(status.map(|status| status.code()), Ok(Some(127))) {
            let _ = std::process::Command::new("cat").arg(&path).status();
        }

        self.terminal = ratatui::init();
        if let Err(error) = self.enable_capture() {
            ratatui::restore();
            return Err(error).context("恢复终端输入");
        }
        let _ = self.terminal.clear();
        let _ = std::fs::remove_file(&path);
        Ok(())
    }
}

impl Drop for TerminalHost {
    fn drop(&mut self) {
        self.disable_capture();
    }
}

fn draw(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    route: &ScreenRoute,
    fullscreen_view: &mut FullscreenView,
    hit_map: &mut HitMapBuilder,
) {
    let area = frame.area();
    match route {
        ScreenRoute::Agent => draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map),
        // 阻塞弹窗与设置卡片不再整屏清空：agent 视图继续做背景（Codex/Grok 的
        // 「对话始终可见」），上面压一层 DIM 遮罩，卡片居中悬浮。
        // 背景层不登记任何命中区（被卡片覆盖的锚点过不了 strict probe），
        // 所以背景绘制期间 builder 挂起，画完再解除、由卡片自己登记。
        ScreenRoute::Modal(modal_route) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            modal::draw(frame, app, area, theme, *modal_route, hit_map);
        }
        ScreenRoute::Workspace(route::WorkspaceRoute::Settings) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            workspace::draw_settings_card(frame, app, area, theme, hit_map);
        }
        ScreenRoute::Workspace(route::WorkspaceRoute::Account) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            workspace::draw_account_card(frame, app, area, theme, hit_map);
        }
        ScreenRoute::Workspace(workspace_route) => {
            clear_screen(frame, theme);
            workspace::draw(frame, app, workspace_route, theme, hit_map);
        }
    }
}

/// 阻塞卡片下的整屏压暗层：前景统一压到 muted 并加 DIM，`Reset` 背景保持
/// 原样（`terminal` 主题没有底色，塞 `Color::Reset` 会把颜色信息整个抹掉）。
/// `Frame` 的光标状态不在这里碰——背景绘制已跳过 `set_cursor_position`，
/// 前景卡片自己决定光标。
fn dim_screen(frame: &mut Frame, area: Rect, theme: &Theme) {
    for x in area.x..area.right() {
        for y in area.y..area.bottom() {
            let cell = &mut frame.buffer_mut()[(x, y)];
            if cell.fg != Color::Reset {
                cell.fg = theme.text.muted;
            }
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

fn clear_screen(frame: &mut Frame, theme: &Theme) {
    let area = frame.area();
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.render_widget(
        ratatui::widgets::Block::default()
            .style(Style::new().bg(theme.surface.base).fg(theme.text.primary)),
        area,
    );
}

struct AgentRender {
    lines: Vec<Line<'static>>,
    cursor: Option<Position>,
    /// 子代理预览条的命中矩形（**相对本块左上角**，高度恒为 1）；`None` = 这一帧
    /// 没画。渲染与命中登记共用这一份几何——各算一次就迟早错位。
    subagent_strip: Option<Rect>,
    /// 首页「继续上次」可点行的命中信息（相对本块左上角，高度恒为 1）。
    /// 渲染与命中登记共用同一份几何；只有品牌画面非空。
    home_rows: Vec<BrandRow>,
}

/// 首页最近会话行：渲染器写回，命中登记照着登记。
#[derive(Debug)]
struct BrandRow {
    /// 行在 `lines` 里的下标（被 truncate 裁掉的行不登记）。
    row: usize,
    session_id: String,
    /// 非空锚点列（行首的 ▸），strict probe 要求锚点 cell 非空。
    anchor_x: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AgentLayout {
    live_rows: usize,
    slash_rows: usize,
    stream_rows: usize,
    thinking_rows: usize,
    composer_rows: usize,
    /// 状态行（已并入快捷键提示）。
    status_rows: usize,
    /// 子代理预览条（0 = 没有运行中的子代理）。
    subagent_rows: usize,
    /// sticky 待办面板占的行数（0 = 不显示）。
    todo_rows: usize,
}

impl AgentLayout {
    fn height(self) -> usize {
        self.live_rows
            .saturating_add(self.slash_rows)
            .saturating_add(self.stream_rows)
            .saturating_add(self.thinking_rows)
            .saturating_add(self.composer_rows)
            .saturating_add(self.status_rows)
            .saturating_add(self.subagent_rows)
            .saturating_add(self.todo_rows)
    }
}

/// 稳定行数：未封口时最后一行始终留在 live tail；封口时才允许提交最后一行。
fn session_is_working(session: &SessionState) -> bool {
    session.streaming.is_some() || session.timeline.running_turn_id().is_some()
}

/// live transcript 是否需要占位。
///
/// 当前只有**运行中的工具**需要多行可变正文：进度、输出、状态会持续变化。
/// reasoning 走 thinking 行；assistant open block 的稳定行走流式提交，未完成
/// 尾行走单独的 stream 行，不再把整段 assistant 塞进 live transcript。
fn composer_visual_rows(
    session: &crate::app::session::SessionState,
    width: u16,
    theme: &Theme,
) -> usize {
    let prefix = format!("{} ", theme.glyph.user);
    let text_width = usize::from(width).saturating_sub(prefix.width()).max(1);
    build_composer_rows(&session.composer.input, session.composer.cursor, text_width)
        .0
        .len()
}

/// composer 上方的单行 thinking 状态。
///
/// - 始终保留 spinner：只要 turn/stream 仍在工作，即使当前没有 reasoning
///   正文，也不能把“正在工作”信号关掉。
/// - 文本只取 reasoning 当前行的尾部窗口；换行后只显示新行。
/// - 正文走 Codex 式节律扫光（见 [`shimmer_spans`]），不是每帧全亮。
fn thinking_line(app: &App, session: &SessionState, width: u16, theme: &Theme) -> Line<'static> {
    let frame = crate::app::anim::frame_now();
    let (spinner, spinner_style) = crate::app::anim::working_indicator(
        app.local_config.performance_mode,
        app.local_dot_dim,
        frame,
        theme.accent.thinking,
    );
    let prefix = format!("{spinner} ");
    let prefix_width = spinner.width() + 1;
    let budget = usize::from(width).saturating_sub(prefix_width).max(1);

    let text = latest_reasoning_line(session).unwrap_or_else(|| {
        session
            .streaming
            .as_ref()
            .map(|state| format!("{}…", state.phase.label()))
            .unwrap_or_else(|| "working…".to_string())
    });
    let shown = tail_cols(&text, budget);

    let mut spans = vec![Span::styled(prefix, spinner_style)];
    if crate::app::anim::enabled() && !app.local_config.performance_mode {
        spans.extend(shimmer_spans(&shown, frame, theme));
    } else {
        spans.push(Span::styled(shown, Style::new().fg(theme.text.dim)));
    }
    Line::from(spans)
}

/// 反闪烁窗口：流式刚 armed 且正文一个字都没有时，不显示思考行。
///
/// 快问快答的回合（<400ms 结束）菊花闪一下就消失，比不出现更扎眼——
/// opencode `startup-loading` 的同款哲学（延迟 500ms 才显示）。「在干活」
/// 仍由状态行活动文案与侧栏菊花表达；reasoning 正文一到立即恢复。
use crate::app::session::STREAM_ANTI_FLASH;

fn thinking_line_suppressed(session: &SessionState) -> bool {
    session
        .streaming
        .as_ref()
        .is_some_and(|stream| stream.armed_at.elapsed() < STREAM_ANTI_FLASH)
        && latest_reasoning_line(session).is_none()
}

/// 当前 running turn 中最后一个 reasoning block 的当前行。
///
/// 使用 `rsplit('\n')` 而不是 `lines().last()`：如果模型刚输出换行，
/// 新行即使暂时为空也必须立刻替换旧行，不能继续显示旧内容。
fn latest_reasoning_line(session: &SessionState) -> Option<String> {
    let turn_id = session.timeline.running_turn_id()?;
    let turn = session
        .timeline
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)?;
    for round in turn.rounds.iter().rev() {
        for block in round.blocks.iter().rev() {
            if block.kind == TimelineBlockKind::Reasoning {
                return Some(
                    block
                        .text
                        .rsplit('\n')
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
    }
    None
}

/// 取文本尾部、保证最右侧（最新字符）可见；宽字符要么完整保留、要么整体舍弃。
fn tail_cols(line: &str, max_width: usize) -> String {
    let max_width = max_width.max(1);
    let mut used = 0usize;
    let mut chars = Vec::new();
    for ch in line.chars().rev() {
        let width = ch.width().unwrap_or(0);
        if used + width > max_width {
            break;
        }
        used += width;
        chars.push(ch);
    }
    chars.reverse();
    chars.into_iter().collect()
}

/// shimmer 节律（对齐 Codex `summary_shimmer`）：600ms 起始延迟，每 4s 扫
/// 一次、单次 1s；其余时间文本停在「半沉入背景」的静止亮度——扫光是**事件**
/// 而非常亮状态，"活着"的信号由前缀菊花承担。
const SHIMMER_START_DELAY_MS: f64 = 600.0;
const SHIMMER_SWEEP_MS: f64 = 1000.0;
const SHIMMER_INTERVAL_MS: f64 = 4000.0;

/// thinking 行 shimmer：Codex 式的节律扫光带。
///
/// 旧版不对劲的根因：光带中心 = `frame % (文本长度 + 8)`。reasoning 尾窗在
/// 流式期间**每个 delta 都在变长/变短**，周期跟着漂移，光带中心逐帧乱跳，
/// 加上 3 档硬编码阶梯取色，读出来就是"字符随机闪"而不是"光带在扫"。
/// 现在按 Codex 的语义重来：
/// - 相位只由墙钟驱动（`frame_now × FRAME_MILLIS`），与文本长度**完全解耦**；
/// - 亮度用 fg↔bg 余弦混合成一条 ≥6 列的连续渐变带（`half_width = max(宽度
///   的 10%, 3)`），不再有阶梯跳变；
/// - 色深不足（token 解析成非 Rgb）时整行退成静态 dim——与 Codex 的
///   fallback 同款，光带的动态对比本来就依赖真彩混合。
fn shimmer_spans(text: &str, frame: u64, theme: &Theme) -> Vec<Span<'static>> {
    if text.is_empty() {
        return Vec::new();
    }
    let width = text.width() as f64;
    let half_width = (width * 0.1).max(3.0);
    let elapsed = frame.saturating_mul(crate::app::anim::FRAME_MILLIS) as f64;
    // 静止期 sweep 被钳在 SWEEP_MS：位置停在文本右缘之外，全体落在基准亮度。
    let sweep =
        ((elapsed - SHIMMER_START_DELAY_MS).max(0.0) % SHIMMER_INTERVAL_MS).min(SHIMMER_SWEEP_MS);
    let position = sweep / SHIMMER_SWEEP_MS * (width + 2.0 * half_width) - half_width;

    let mut column = 0.0;
    text.chars()
        .map(|ch| {
            let glyph_width = ch.width().unwrap_or(0) as f64;
            let center = column + glyph_width / 2.0;
            column += glyph_width;
            let distance = ((center - position).abs() / half_width).min(1.0);
            let intensity = 0.5 * (1.0 + (std::f64::consts::PI * distance).cos());
            let alpha = (0.5 + 0.5 * intensity) as f32;
            Span::styled(ch.to_string(), shimmer_style(theme, alpha))
        })
        .collect()
}

/// 带峰亮度 = 主题前景，基准亮度 = 前景向背景混合一半；token 不是真彩 Rgb
/// 时整体退成静态 dim。
fn shimmer_style(theme: &Theme, alpha: f32) -> Style {
    let mix = |fg: u8, bg: u8| (f32::from(bg) + (f32::from(fg) - f32::from(bg)) * alpha) as u8;
    match (theme.text.primary, theme.surface.base) {
        (Color::Rgb(fr, fgc, fb), Color::Rgb(br, bgc, bb)) => {
            Style::new().fg(Color::Rgb(mix(fr, br), mix(fgc, bgc), mix(fb, bb)))
        }
        _ => Style::new().fg(theme.text.dim),
    }
}

struct ComposerRender {
    lines: Vec<Line<'static>>,
    cursor_row: usize,
    cursor_x: u16,
}

fn composer_lines(
    input: &[char],
    cursor: usize,
    width: u16,
    theme: &Theme,
    max_rows: usize,
) -> ComposerRender {
    let prefix = format!("{} ", theme.glyph.user);
    let continuation = " ".repeat(prefix.width());
    let prefix_width = prefix.width();
    let text_width = usize::from(width).saturating_sub(prefix_width).max(1);
    let (rows, cursor_row, cursor_col) = build_composer_rows(input, cursor, text_width);
    let max_rows = max_rows.max(1);
    let start = if rows.len() <= max_rows {
        0
    } else {
        cursor_row
            .saturating_sub(max_rows - 1)
            .min(rows.len().saturating_sub(max_rows))
    };
    let end = start.saturating_add(max_rows).min(rows.len());
    let mut lines = Vec::with_capacity(end.saturating_sub(start));
    for (visible_idx, row) in rows[start..end].iter().enumerate() {
        let actual_idx = start + visible_idx;
        let row_prefix = if actual_idx == 0 {
            prefix.clone()
        } else {
            continuation.clone()
        };
        lines.push(Line::from(vec![
            Span::styled(row_prefix, Style::new().fg(theme.accent.user)),
            Span::styled(
                row.iter().collect::<String>(),
                Style::new().fg(theme.text.primary),
            ),
        ]));
    }
    let cursor_row = cursor_row
        .saturating_sub(start)
        .min(lines.len().saturating_sub(1));
    let cursor_x = prefix_width
        .saturating_add(cursor_col)
        .min(usize::from(width).saturating_sub(1)) as u16;
    ComposerRender {
        lines,
        cursor_row,
        cursor_x,
    }
}

/// 把 composer 字符流切成可视行，同时记录光标在其中的位置。
///
/// 这里不依赖终端写入光标；返回值只用于 `Frame::set_cursor_position`，因此
/// 中文、emoji 等宽字符可以按 `unicode-width` 正确计算列号。
fn build_composer_rows(
    input: &[char],
    cursor: usize,
    width: usize,
) -> (Vec<Vec<char>>, usize, usize) {
    let width = width.max(1);
    let cursor = cursor.min(input.len());
    let mut rows = vec![Vec::new()];
    let mut row_width = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;

    for (idx, ch) in input.iter().enumerate() {
        if idx == cursor {
            cursor_row = rows.len() - 1;
            cursor_col = row_width;
        }
        let ch = match ch {
            '\n' | '\r' => {
                rows.push(Vec::new());
                row_width = 0;
                continue;
            }
            value if value.is_control() => '�',
            value => *value,
        };
        let char_width = ch.width().unwrap_or(0);
        if char_width > 0 && row_width > 0 && row_width + char_width > width {
            rows.push(Vec::new());
            row_width = 0;
        }
        rows.last_mut().expect("composer row").push(ch);
        row_width = row_width.saturating_add(char_width);
    }
    if cursor == input.len() {
        cursor_row = rows.len() - 1;
        cursor_col = row_width;
    }
    (rows, cursor_row, cursor_col)
}

fn slash_menu_rows(app: &App) -> usize {
    if !app.overlays.is_empty() || app.inspecting() {
        return 0;
    }
    app.slash_candidates().len().min(MAX_SLASH_ROWS)
}

fn slash_menu_lines(app: &App, width: u16, theme: &Theme, capacity: usize) -> Vec<Line<'static>> {
    if capacity == 0 {
        return Vec::new();
    }
    let candidates = app.slash_candidates();
    if candidates.is_empty() {
        return Vec::new();
    }
    let selected = app.slash_selected.min(candidates.len().saturating_sub(1));
    let start = selected
        .saturating_sub(capacity.saturating_sub(1))
        .min(candidates.len().saturating_sub(capacity));
    candidates[start..start + capacity]
        .iter()
        .enumerate()
        .map(|(offset, candidate)| {
            let idx = start + offset;
            let marker = if idx == selected { "▸" } else { " " };
            let style = if idx == selected {
                Style::new().fg(theme.accent.assistant)
            } else {
                Style::new().fg(theme.text.dim)
            };
            let mut spans = vec![Span::styled(
                format!(" {marker} /{:<9}", candidate.name),
                style,
            )];
            if width >= 50 {
                spans.push(Span::styled(
                    candidate.desc.to_string(),
                    Style::new().fg(theme.text.dim),
                ));
            }
            Line::from(spans)
        })
        .collect()
}

fn status_line(app: &App, width: u16, theme: &Theme) -> Line<'static> {
    let (mark, label, color) = match app.conn_phase {
        ConnPhase::Opening => ("○", "opening", theme.semantic.warning),
        ConnPhase::Ready => ("●", "ready", theme.accent.success),
        ConnPhase::ReadyWithIssue => ("●", "degraded", theme.semantic.warning),
        ConnPhase::Lost => ("✗", "lost", theme.accent.error),
    };
    let mut spans = vec![Span::styled(
        format!(" {mark} {label}"),
        Style::new().fg(color),
    )];
    // V2 fullscreen 需要在底部状态区提供 toast 面。
    // status_line 只画连接相位与常驻信息，于是命令失败 / 应答超时 / 上传失败
    // 这类反馈在 Agent View 里**完全不可见**（后端 issue #41 第 2 项正是靠
    // `permission-hang` 把这个洞暴露出来的）。
    // 这里给 toast 最高优先级：有 toast 时让位掉 model / cwd / usage 这些常驻项，
    // 保证瞬时的错误提示一定画得出来。
    let toast = app.toasts.back();
    // 常驻可选项：**放得下才画**（额度在末尾统一分配）。底部两行合并成一行之后，
    // 这些项和快捷键提示抢同一行的空间，所以不再按终端宽度拍几个固定门槛——
    // 门槛看不出 `cwd` 比 `model` 长多少，合并行又没有第二行可以溢出。
    let mut optional: Vec<Span<'static>> = Vec::new();
    if let Some(session) = app.active_session() {
        spans.push(Span::styled(
            format!(" · {}", session.activity_label()),
            Style::new().fg(theme.text.secondary),
        ));
        if toast.is_none() {
            if let Some(model) = session.display_model() {
                optional.push(Span::styled(
                    format!(" · {model}"),
                    Style::new().fg(theme.text.dim),
                ));
            }
            optional.push(Span::styled(
                format!(
                    " · {}",
                    session.tool_mode.as_str()
                ),
                Style::new().fg(theme.text.dim),
            ));
            for span in usage_segments(session, app.context_limit(), theme) {
                optional.push(span);
            }
            // goal（ADR-0015）排在使用量之后、cwd 之前：目标比「我在哪个目录」
            // 更需要看见。放不下时按可选段统一丢弃，不单独截半。
            if let Some(goal) = &session.goal {
                let status = match goal.status {
                    GoalStatus::Active => "进行中",
                    GoalStatus::Paused => "已暂停",
                    GoalStatus::Blocked => "受阻",
                    GoalStatus::UsageLimited => "用量限额",
                    GoalStatus::BudgetLimited => "预算限额",
                    GoalStatus::Complete => "已完成",
                };
                let objective = crate::app::truncate_str(&goal.objective, 20);
                optional.push(Span::styled(
                    format!(" · ◎{status} {objective}"),
                    Style::new().fg(theme.accent.assistant),
                ));
            }
            // cwd 排在使用量之后：三项指标比"我在哪个目录"更需要看见（目录在
            // workspace 面板里另有出处）。
            if let Some(cwd) = app.effective_cwd(None) {
                optional.push(Span::styled(
                    format!(" · {}", crate::app::truncate_str(&cwd, 28)),
                    Style::new().fg(theme.text.dim),
                ));
            }
            if !session.composer.attachments.is_empty() {
                optional.push(Span::styled(
                    format!(" · ✎{}", session.composer.attachments.len()),
                    Style::new().fg(theme.semantic.warning),
                ));
            }
        }
    }
    // 组装：必需项（连接相位 + 活动状态）与行尾时钟是底线，快捷键提示先占额度
    // （最多吃半行），剩下的才轮到 model / mode / cwd / usage 这些常驻项——放不下
    // 就整块丢弃，不截半个词。连接诊断 / toast 出现时提示整块让路：它们比提示
    // 重要，而且各自都有按剩余宽度算的截断额度。
    let clock = Span::styled(
        format!(" {}", chrono::Local::now().format("%H:%M")),
        Style::new().fg(theme.text.dim),
    );
    let used =
        |spans: &[Span<'static>]| -> usize { spans.iter().map(|span| span.content.width()).sum() };
    let urgent = toast.is_some() || app.conn_error.is_some();
    let room = (width as usize).saturating_sub(used(&spans) + clock.content.width());
    let hint = (!urgent).then(|| shortcuts_hint(app, room)).flatten();
    let mut budget = room.saturating_sub(hint.map_or(0, |hint| hint.width() + 1));
    for span in optional {
        let span_width = span.content.width();
        if span_width <= budget {
            budget -= span_width;
            spans.push(span);
        }
    }
    if width >= 70
        && let Some(error) = app.conn_error.as_deref()
    {
        // 连接诊断（含 `reconnect_message` 的 lagged/终止流文案）此前写死
        // 截断 28 列，恰好把**原因**切掉：实测
        // `timeline[0ea0909d]服务端终止流（l…`——连 "lagged" 都看不到，
        // U-07 的 e2e 因此断言不到。改为按剩余宽度给额度（至少 28 列，
        // 保住原来窄屏时的下限）。
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let budget = rest.saturating_sub(8).max(28);
        spans.push(Span::styled(
            format!(" · {}", crate::app::truncate_str(error, budget)),
            Style::new().fg(theme.semantic.warning),
        ));
    }
    if let Some(toast) = toast {
        let color = match toast.level {
            NoticeLevel::Info => theme.text.secondary,
            NoticeLevel::Warn => theme.semantic.warning,
            NoticeLevel::Error => theme.accent.error,
        };
        // 宽度感知的截断（理由同诊断）：至少给 24 列，避免窄屏时把提示压成一个词。
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let budget = rest.saturating_sub(8).max(24);
        spans.push(Span::styled(
            format!(" · {}", crate::app::truncate_str(&toast.text, budget)),
            Style::new().fg(color),
        ));
    }
    // 提示右对齐到时钟**之前**：时钟保持行尾锚点。
    if let Some(hint) = hint {
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let gap = rest.saturating_sub(hint.width());
        if gap > 0 {
            spans.push(Span::styled(" ".repeat(gap), Style::new()));
            spans.push(Span::styled(hint, Style::new().fg(theme.text.dim)));
        }
    }
    spans.push(clock);
    Line::from(spans)
}

/// 用量三件套（v1 回归）：`↑12k ↓3k (6%) · 41 tok/s · cache 87%`。
///
/// 每一项都**只在数据存在时**出现——三个来源的可得性各不相同：
/// - **上下文占比**要 `context_limit`（provider 目录里当前生效模型的
///   `context_window`，
///   daemon 没给就不猜比例；v2 投影上的该字段已随后端 Info 面板一起删除）；
/// - **输出速率**要两端权威墙钟（`TurnStarted` / `TurnFinished` 的信封时间）；
/// - **缓存命中率**要 `cache_usage_reported == Some(true)`：真 0% 与「没上报」
///   必须可区分（协议里专门留了这个字段），不能把不上报画成 0%。
fn usage_segments(
    session: &SessionState,
    context_limit: Option<u32>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let dim = Style::new().fg(theme.text.dim);
    let Some(usage) = session.usage.as_ref() else {
        return Vec::new();
    };
    let mut spans = vec![Span::styled(
        format!(
            " · ↑{}k ↓{}k",
            usage.input_tokens / 1000,
            usage.output_tokens / 1000
        ),
        dim,
    )];
    // 上下文占用：`input_tokens` 是本次请求的输入（≈ 当前上下文），除以 daemon
    // 给的窗口上限。分母缺席时整段不画——不猜比例。
    if let Some(limit) = context_limit.filter(|limit| *limit > 0) {
        let pct = (usage.input_tokens * 100 / u64::from(limit)).min(999);
        spans.push(Span::styled(format!(" ({pct}%)"), dim));
    }
    if let Some(rate) = token_rate(session) {
        spans.push(Span::styled(format!(" · {rate:.0} tok/s"), dim));
    }
    // 缓存命中率取**会话累计**（`usage_totals`）：单次请求的命中率抖动过大。
    //
    // RingingV3 的 `UsageInfo` 只报 `cached_input_tokens`（命中数）而没有分母
    // 字段，分母就是同一笔 `input_tokens`：命中率 = 命中 / 输入。真实 0 与「没上报」
    // 靠 `Option` 区分——`None` 时整段不画，绝不把不上报画成 0%。
    if let Some(totals) = session.usage_totals.as_ref()
        && let Some(hit) = totals.cached_input_tokens
        && totals.input_tokens > 0
    {
        let pct = hit.saturating_mul(100) / totals.input_tokens;
        spans.push(Span::styled(format!(" · cache {pct}%"), dim));
    }
    spans
}

/// 输出速率（tok/s）= 本次请求的 `completion_tokens` / 回合墙钟时长。
///
/// 只在**回合已结束**时给数：流式途中 `usage` 还是上一轮请求的结果，拿它配本轮
/// 已用时长会得到一个虚高且随时间衰减的假数。两端都取信封 `ts_ms`（同源），不用
/// 本地时钟兜底——本仓对「猜出来的时间」一贯是这个纪律。
///
/// 多轮回合（中间夹工具调用）分母含工具执行时间，所以这是**端到端**速率：只会
/// 比模型瞬时生成速度低，不会虚高。
fn token_rate(session: &SessionState) -> Option<f64> {
    if session.streaming.is_some() {
        return None;
    }
    let (turn_id, finished_at_ms) = session.last_turn_finished.as_ref()?;
    let usage = session.usage.as_ref()?;
    if usage.output_tokens == 0 {
        return None;
    }
    let started_at_ms = session.timeline.turn_started_at_ms(turn_id)?;
    let elapsed_ms = finished_at_ms.saturating_sub(started_at_ms);
    // 亚秒回合除出来全是噪声。
    if elapsed_ms < 500 {
        return None;
    }
    Some(usage.output_tokens as f64 * 1000.0 / elapsed_ms as f64)
}

/// 底部快捷键提示的两个版本（完整 / 紧凑）。
///
/// 合并进状态行之后，给它的宽度是**算出来的剩余列**而不是固定的终端宽度阈值，
/// 所以这里只产出候选文本，选哪一个由 [`shortcuts_hint`] 按剩余空间决定。
fn shortcuts_variants(app: &App) -> (&'static str, &'static str) {
    let slash_open = app.overlays.is_empty() && !app.slash_candidates().is_empty();
    let waiting = app
        .active_session()
        .is_some_and(|session| session.is_waiting_user());
    let streaming = app
        .active_session()
        .is_some_and(|session| session.streaming.is_some());
    let has_attachment = app
        .active_session()
        .is_some_and(|session| !session.composer.attachments.is_empty());
    let text = if waiting {
        "Enter 应答 · Esc 取消 · F1 帮助"
    } else if slash_open {
        "↑↓ 选择 · Tab/Enter 补全 · Esc 关闭 · F1 帮助"
    } else if streaming {
        "Esc 中止 · Ctrl+Y 撤销 · Ctrl+E 压缩 · F1 帮助"
    } else if has_attachment {
        "Enter 发送 · Ctrl+A 附件 · Ctrl+Y 撤销 · F1 帮助"
    } else if app.active_session().is_some() {
        "Enter 发送 · Alt+T 展开思考 · Alt+E 展开工具 · Ctrl+P 模式 · F1 帮助"
    } else {
        "Ctrl+N 新建 · Ctrl+L 会话 · F1 帮助 · Ctrl+Q 退出"
    };
    let compact = if waiting {
        "Enter 应答 · Esc 取消"
    } else if slash_open {
        "↑↓ 选择 · Enter 补全"
    } else if streaming {
        "Esc 中止 · Ctrl+E 压缩"
    } else if has_attachment {
        "Enter 发送 · Ctrl+A 附件"
    } else if app.active_session().is_some() {
        "Enter 发送 · Alt+Enter 换行"
    } else {
        "Ctrl+N 新建 · Ctrl+L 会话"
    };
    (text, compact)
}

/// 这一行还能给的列数 → 画哪一版快捷键提示（都放不下就不画）。
///
/// 优先**紧凑版**：完整版约 60 列，在 80~120 列的终端上会把 model / mode / cwd /
/// usage 全挤掉——那些是状态，提示只是提示。只有剩余空间明显富余（完整版 +
/// 一屏常驻项）时才升级到完整版。提示是不可丢弃的吗？不是：宁可让它消失，也不
/// 让它把 `ready` / 模型 / 上下文挤没。
fn shortcuts_hint(app: &App, room: usize) -> Option<&'static str> {
    /// 升级到完整版需要额外富余的列数（留给常驻项）。
    const FULL_HINT_SLACK: usize = 30;
    let (full, compact) = shortcuts_variants(app);
    if room >= full.width() + FULL_HINT_SLACK {
        Some(full)
    } else if room > compact.width() {
        Some(compact)
    } else {
        None
    }
}

/// 子代理预览条的左缩进（与转录区正文同一档）。
const SUBAGENT_STRIP_INDENT: usize = 2;
/// 方框总宽（含左右竖边）。
///
/// 「大概 15 列」：`子代理 N ›` 加两侧内边距正好收在这个宽度里，再宽就是空白。
const SUBAGENT_STRIP_WIDTH: u16 = 14;

/// 子代理预览条：一个固定宽度的单行方框，**只画运行中的子代理**。
///
/// 子代理是会话内部的协作方，不是顶层会话——`session.list` 不区分父子（daemon
/// 侧 `list_sessions` 原样列出所有会话），所以它此前会作为一条独立会话混进侧栏
/// 对话列表。过滤在前端做（见 `sidebar_rows`），而它的存在感收敛到这一格：
/// 跑着的时候在，done 之后自然消失（数据源就是 roster 的 `Running` 状态，不需要
/// 额外的清理时机）。点它 = `Ctrl+↑`（进入 / 循环子代理视图）。
///
/// 单行方框只画左右两条竖边：上下边在单行里没有位置，画了反而像坏掉的框（与
/// `render_brand` 的多行框不同，那是真的占了三行）。
fn subagent_strip_line(app: &App, width: u16, theme: &Theme) -> Option<Line<'static>> {
    let running = app.running_child_agent_ids();
    if running.is_empty() {
        return None;
    }
    let total = usize::from(SUBAGENT_STRIP_WIDTH);
    if usize::from(width) < SUBAGENT_STRIP_INDENT + total {
        return None;
    }
    let label = format!("子代理 {} ›", running.len());
    let inner = total.saturating_sub(2);
    let label = crate::app::truncate_str(&label, inner.saturating_sub(1).max(1));
    let pad = inner.saturating_sub(1 + label.width());
    Some(Line::from(vec![
        Span::styled(" ".repeat(SUBAGENT_STRIP_INDENT), Style::new()),
        Span::styled("│".to_string(), Style::new().fg(theme.chrome.border)),
        Span::styled(format!(" {label}"), Style::new().fg(theme.text.secondary)),
        Span::styled(" ".repeat(pad), Style::new()),
        Span::styled("│".to_string(), Style::new().fg(theme.chrome.border)),
    ]))
}

/// 子代理预览条的命中宽度（与 [`subagent_strip_line`] 画的框同宽）。
fn subagent_strip_width() -> u16 {
    SUBAGENT_STRIP_WIDTH
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::v3_fixtures as fx;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// 状态栏用量段：V3 `UsageInfo` 的字段口径（input/output），上下文占比只在
    /// 有分母时出现，缓存命中率只在 `cached_input_tokens` 上报时出现。
    ///
    /// 反证：把 `input_tokens` 换成 `output_tokens`，第一条断言变红；把
    /// `cached_input_tokens` 的 `Option` 判断改成 0 兜底，第三条变红。
    #[test]
    fn usage_segments_render_v3_usage_fields() {
        let mut session = SessionState::new("s1".into());
        session.usage = Some(crate::protocol::UsageInfo {
            input_tokens: 12_000,
            output_tokens: 3_000,
            cached_input_tokens: None,
            reasoning_tokens: None,
        });
        let theme = Theme::current();
        let spans = usage_segments(&session, Some(200_000), &theme);
        let text: String = spans.iter().map(|span| span.content.to_string()).collect();
        assert!(text.contains("↑12k ↓3k"), "{text}");
        assert!(text.contains("(6%)"), "上下文占比必须按输入算：{text}");
        assert!(!text.contains("cache"), "未上报缓存时不得显示命中率：{text}");

        session.usage_totals = Some(crate::protocol::UsageInfo {
            input_tokens: 1_000,
            output_tokens: 100,
            cached_input_tokens: Some(250),
            reasoning_tokens: None,
        });
        let spans = usage_segments(&session, None, &theme);
        let text: String = spans.iter().map(|span| span.content.to_string()).collect();
        assert!(text.contains("cache 25%"), "{text}");
    }

    /// 空时间线也能画出一帧（不 panic、不依赖任何后端）：终端壳的最基本契约。
    #[test]
    fn renders_empty_session_without_panic() {
        let (mut app, _rx) = App::new_for_test();
        let session_id = fx::session_id().as_str().to_owned();
        app.sessions
            .insert(session_id.clone(), SessionState::new(session_id.clone()));
        app.tabs.push(session_id);
        let theme = Theme::current();
        let mut hit_map = HitMapBuilder::new(
            FrameId::new(1),
            route::ScreenRoute::Workspace(route::WorkspaceRoute::Sessions {
                selected: 0,
                show_archived: false,
                pick: None,
            }),
            ratatui::layout::Size::new(100, 30),
            0,
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| {
                crate::ui::v2::workspace::draw(
                    frame,
                    &app,
                    &route::WorkspaceRoute::Sessions {
                        selected: 0,
                        show_archived: false,
                        pick: None,
                    },
                    &theme,
                    &mut hit_map,
                )
            })
            .expect("绘制不得失败");
    }
}
