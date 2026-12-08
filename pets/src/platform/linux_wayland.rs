//! Linux Wayland 主力后端：`zwlr_layer_shell_v1` + `wl_shm` + calloop 零空转。
//!
//! 六项硬性机制（计划 §3.2）：
//! 1. LayerShell：Layer::Top、Anchor::TOP|LEFT、exclusive_zone 0、不进任务栏 / 不抢键盘；
//! 2. wl_shm 双缓冲直出：`PetRenderer::render_into_bgra` 的字节直接写进 slot；
//! 3. 精准穿透：alpha 网格命中区 → `wl_region` → `set_input_region`（拖动期放宽为整窗）；
//! 4. 无抖动拖动：抓取点固定，"按下原点 + 增量" 重算并钳制；
//! 5. HiDPI：整数缩放走 `set_buffer_scale`（小数缩放见 README 的已知边界）；
//! 6. calloop：无事件时阻塞，帧率由状态机给出的下一次唤醒时刻决定（闲置 CPU ≈ 0）。

use std::time::{Duration, Instant};

use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use sctk::compositor::{CompositorHandler, CompositorState};
use sctk::globals::GlobalData;
use sctk::output::{OutputHandler, OutputState};
use sctk::registry::{ProvidesRegistryState, RegistryHandler, RegistryState};
use sctk::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use sctk::seat::{Capability, SeatHandler, SeatState};
use sctk::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use sctk::shm::Shm;
use sctk::shm::ShmHandler;
use sctk::shm::slot::{Buffer, SlotPool};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_region, wl_registry, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::Ui;
use crate::canvas::{WINDOW_H, WINDOW_W};
use crate::config::PetLayer;
use crate::hit_region::{DragFrame, InputRect};
use crate::platform::{BackendError, EventReceiver, OutputGeometry, WindowCommand};

/// shm 池初始大小（两帧 300x380x4 ≈ 0.9MB，留足三帧余量）。
const POOL_BYTES: usize = 4 * 1024 * 1024;
/// 兜底输出几何（真实 wl_output 到达前使用）。
const FALLBACK_OUTPUT: OutputGeometry = OutputGeometry {
    width: 1920,
    height: 1080,
    scale: 1,
};

/// 探测合成器是否通告 `zwlr_layer_shell_v1`（不建任何持久对象）。
pub fn probe_layer_shell() -> bool {
    let Ok(connection) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<ProbeState>(&connection) else {
        return false;
    };
    if queue.roundtrip(&mut ProbeState).is_err() {
        return false;
    }
    globals.contents().with_list(|list| {
        list.iter()
            .any(|global| global.interface == "zwlr_layer_shell_v1")
    })
}

/// 仅用于探测 registry 全局的空状态。
struct ProbeState;

impl wayland_client::Dispatch<wl_registry::WlRegistry, GlobalListContents> for ProbeState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

/// 启动 Wayland 后端（永不返回，除非用户退出或合成器关闭表面）。
pub fn run(ui: Ui, receiver: EventReceiver) -> Result<(), BackendError> {
    let connection = Connection::connect_to_env()
        .map_err(|error| BackendError::init("wayland", format!("连接合成器失败: {error}")))?;
    let (globals, event_queue) = registry_queue_init::<WaylandApp>(&connection)
        .map_err(|error| BackendError::init("wayland", format!("读取全局失败: {error}")))?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).map_err(|error| {
        BackendError::init("wayland", format!("绑定 wl_compositor 失败: {error}"))
    })?;
    let shm = Shm::bind(&globals, &qh)
        .map_err(|error| BackendError::init("wayland", format!("绑定 wl_shm 失败: {error}")))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|error| {
        // Fail-Closed：没有 layer-shell 绝不能退化成普通窗口。
        BackendError::init("wayland", format!("绑定 zwlr_layer_shell_v1 失败: {error}"))
    })?;
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);
    let pool = SlotPool::new(POOL_BYTES, &shm)
        .map_err(|error| BackendError::init("wayland", format!("创建 shm 池失败: {error}")))?;

    let surface = compositor.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface.clone(),
        layer_of(ui.state.config.layer),
        Some("qaqh-pet"),
        None,
    );
    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
    layer.set_size(WINDOW_W as u32, WINDOW_H as u32);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);

    let mut app = WaylandApp {
        ui,
        registry_state,
        compositor,
        shm,
        pool,
        _layer_shell: layer_shell,
        output_state,
        seat_state,
        surface,
        input_region: None,
        next_frame_at: None,
        pending_pointer: None,
        layer,
        qh,
        buffers: Vec::new(),
        active_buffer: None,
        configured: false,
        phys: 1.0,
        output: FALLBACK_OUTPUT,
        origin: (0, 0),
        quit: None,
    };

    let mut event_loop: EventLoop<WaylandApp> = EventLoop::try_new()
        .map_err(|error| BackendError::init("wayland", format!("创建 calloop 失败: {error}")))?;
    let loop_handle = event_loop.handle();
    WaylandSource::new(connection, event_queue)
        .insert(loop_handle.clone())
        .map_err(|error| BackendError::init("wayland", format!("注册 wayland 源失败: {error}")))?;
    loop_handle
        .insert_source(receiver, |event, _, app: &mut WaylandApp| {
            if let calloop::channel::Event::Msg(event) = event {
                app.ui.on_event(event);
            }
        })
        .map_err(|error| BackendError::init("wayland", format!("注册事件汇失败: {error}")))?;

    // 首帧：先要一次 configure，合成器才会给表面定位。
    app.surface.commit();

    loop {
        app.tick(Instant::now());
        let timeout = app.dispatch_timeout();
        // 注意：calloop 0.14 的 `EventLoop::run` 是「一直跑到 LoopSignal::stop」的**内循环**，
        // 用它会让本次 tick / 帧调度只在首帧执行一次（表现为画面冻结、点不动）。
        // 这里必须用 `dispatch`：单次 poll + 派发，把帧调度权交回本函数。
        event_loop
            .dispatch(timeout, &mut app)
            .map_err(|error| BackendError::init("wayland", format!("事件循环失败: {error}")))?;
        if let Some(reason) = app.quit.take() {
            return match reason {
                QuitReason::User => Ok(()),
                QuitReason::SurfaceClosed => Err(BackendError::init(
                    "wayland",
                    "合成器关闭了 layer surface（会话退出或被合成器回收）",
                )),
            };
        }
    }
}

/// 退出原因。
enum QuitReason {
    /// 用户从菜单退出。
    User,
    /// 合成器关闭表面。
    SurfaceClosed,
}

fn layer_of(layer: PetLayer) -> Layer {
    match layer {
        PetLayer::Bottom => Layer::Bottom,
        PetLayer::Top => Layer::Top,
        PetLayer::Overlay => Layer::Overlay,
    }
}

/// Wayland 主状态。
struct WaylandApp {
    ui: Ui,
    registry_state: RegistryState,
    compositor: CompositorState,
    shm: Shm,
    pool: SlotPool,
    _layer_shell: LayerShell,
    output_state: OutputState,
    seat_state: SeatState,
    surface: wl_surface::WlSurface,
    /// 当前生效的输入区域：**必须跨帧存活**。若在提交前 destroy 掉被引用的对象，
    /// 部分合成器（含 KWin）会把它当成空区域处理 —— 桌宠就再也点不动了。
    input_region: Option<wl_region::WlRegion>,
    /// 下一次允许绘制帧的时刻（None = 停表，只等事件唤醒）。
    next_frame_at: Option<Instant>,
    /// 本帧待采纳的指针采样：拖动位移**每帧只算一次**。
    ///
    /// 若每条 Motion 都立刻搬动表面，合成器尚未应用上一次 margin 时局部坐标仍基于
    /// 旧位置，增量会被重复累加 —— 桌宠会橡皮筋式乱飞（真机实测松手坐标可到 -314）。
    pending_pointer: Option<(f64, f64)>,
    layer: LayerSurface,
    qh: QueueHandle<WaylandApp>,
    buffers: Vec<(Buffer, u32, u32)>,
    active_buffer: Option<usize>,
    configured: bool,
    phys: f32,
    output: OutputGeometry,
    origin: (i32, i32),
    quit: Option<QuitReason>,
}

impl WaylandApp {
    /// 每个循环迭代：推进时钟 + 到点才重绘（否则本进程会变成忙循环）。
    fn tick(&mut self, now: Instant) {
        self.ui.advance(now);
        let dirty = self.ui.take_dirty();
        let due = self.next_frame_at.is_none_or(|at| now >= at);
        if !self.configured {
            // configure 之前不能提交 buffer，但必须保留脏标记。
            if dirty {
                self.ui.mark_dirty();
            }
            return;
        }
        if dirty || due {
            self.apply_pending_pointer();
            self.draw_frame();
            self.schedule_next_frame();
        }
    }

    /// 采纳本帧的指针采样（拖动位移在此集中应用一次）。
    fn apply_pending_pointer(&mut self) {
        let Some(position) = self.pending_pointer.take() else {
            return;
        };
        if let Some(origin) = self.ui.pointer_motion(position, position, self.output) {
            self.origin = origin;
            let (x, y) = origin;
            self.layer.set_margin(y, 0, 0, x);
        }
    }

    /// 依据状态机给出的帧间隔安排下一次唤醒（None = 停表）。
    fn schedule_next_frame(&mut self) {
        let now = Instant::now();
        self.next_frame_at = self.ui.next_frame_delay(now).map(|delay| now + delay);
    }

    /// 本轮 dispatch 的最长阻塞时间：有脏状态立刻回、否则等下一帧。
    fn dispatch_timeout(&self) -> Option<Duration> {
        if self.ui.is_dirty() {
            return Some(Duration::ZERO);
        }
        self.next_frame_at
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    fn phys_size(&self) -> (u32, u32) {
        (
            (WINDOW_W * self.phys).round().max(1.0) as u32,
            (WINDOW_H * self.phys).round().max(1.0) as u32,
        )
    }

    /// 取一块可写 buffer（双缓冲：优先复用已释放且尺寸匹配的）。
    fn ensure_buffer(&mut self) -> bool {
        let (width, height) = self.phys_size();
        for index in 0..self.buffers.len() {
            let (buffer, w, h) = &mut self.buffers[index];
            if *w == width && *h == height && buffer.canvas(&mut self.pool).is_some() {
                self.active_buffer = Some(index);
                return true;
            }
        }
        if self.buffers.len() >= 3 {
            return false;
        }
        let stride = (width * 4) as i32;
        match self.pool.create_buffer(
            width as i32,
            height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) {
            Ok((buffer, _canvas)) => {
                self.buffers.push((buffer, width, height));
                self.active_buffer = Some(self.buffers.len() - 1);
                true
            }
            Err(error) => {
                eprintln!("[qaqh-pet] 创建 wl_shm buffer 失败: {error}");
                false
            }
        }
    }

    /// 渲染 + 提交一帧。
    fn draw_frame(&mut self) {
        if trace() {
            eprintln!("[trace] draw_frame: configured={}", self.configured);
        }
        if !self.ensure_buffer() {
            if trace() {
                eprintln!(
                    "[trace] draw_frame: 没有可写 buffer（{} 个缓冲）",
                    self.buffers.len()
                );
            }
            return;
        }
        let Some(index) = self.active_buffer else {
            return;
        };
        let phys = self.phys;
        {
            let Self {
                buffers, pool, ui, ..
            } = self;
            let (buffer, _, _) = &mut buffers[index];
            let Some(canvas) = buffer.canvas(pool) else {
                return;
            };
            ui.render_frame(phys, canvas);
        }

        // 输入区域必须在 commit 之前设置，保证击键/指针命中与画面同一帧生效。
        self.update_input_region();

        let (buffer, _, _) = &self.buffers[index];
        if let Err(error) = buffer.attach_to(&self.surface) {
            eprintln!("[qaqh-pet] 挂载 wl_shm buffer 失败: {error}");
            return;
        }
        let (width, height) = self.phys_size();
        self.surface
            .damage_buffer(0, 0, width as i32, height as i32);
        self.surface.commit();
    }

    /// 依据脏矩形刷新 `wl_surface.set_input_region`。
    ///
    /// 旧 region 代理留到**下一帧**再销毁：`set_input_region` 是双缓冲状态，
    /// 提交前 destroy 会让区域内容在合成器侧失效。
    fn update_input_region(&mut self) {
        let rects: Vec<InputRect> = if self.ui.is_dragging() {
            // 拖动期不放宽会丢事件：Wayland 隐式指针抓取需要表面持续可命中。
            vec![InputRect {
                x: 0,
                y: 0,
                w: WINDOW_W as i32,
                h: WINDOW_H as i32,
            }]
        } else {
            self.ui.input_rects().to_vec()
        };
        let region = self.compositor.wl_compositor().create_region(&self.qh, ());
        for rect in &rects {
            region.add(rect.x, rect.y, rect.w, rect.h);
        }
        self.surface.set_input_region(Some(&region));
        if trace() {
            let area: i64 = rects
                .iter()
                .map(|rect| i64::from(rect.w) * i64::from(rect.h))
                .sum();
            eprintln!(
                "[trace] input_region: {} 个矩形，覆盖 {} px2",
                rects.len(),
                area
            );
        }
        if let Some(previous) = self.input_region.replace(region) {
            previous.destroy();
        }
    }

    /// 把窗口位置写进 layer margin（TOP|LEFT 锚定下 = 距左上角距离）。
    fn apply_origin(&mut self, origin: (i32, i32)) {
        let (x, y) = origin;
        self.origin = origin;
        self.layer.set_margin(y, 0, 0, x);
        self.surface.commit();
        self.ui.mark_dirty();
    }

    fn handle_command(&mut self, command: WindowCommand) {
        match command {
            WindowCommand::SetLayer(layer) => {
                self.layer.set_layer(layer_of(layer));
                self.surface.commit();
                self.ui.mark_dirty();
            }
            WindowCommand::ResetCorner => {
                let origin = self.ui.reset_corner(self.output);
                self.apply_origin(origin);
            }
            WindowCommand::Quit => self.quit = Some(QuitReason::User),
        }
    }

    /// 从 wl_output 汇总主屏几何（取第一个可用输出，KDE 多屏下即主屏）。
    fn refresh_output(&mut self) {
        for output in self.output_state.outputs() {
            let Some(info) = self.output_state.info(&output) else {
                continue;
            };
            let scale = info.scale_factor.max(1);
            let (width, height) = match info.logical_size {
                Some((width, height)) if width > 0 && height > 0 => (width as u32, height as u32),
                _ => {
                    let (mode_w, mode_h) = info
                        .modes
                        .iter()
                        .find(|mode| mode.current)
                        .map(|mode| (mode.dimensions.0, mode.dimensions.1))
                        .unwrap_or((1920, 1080));
                    (
                        (mode_w as i32 / scale) as u32,
                        (mode_h as i32 / scale) as u32,
                    )
                }
            };
            self.output = OutputGeometry {
                width,
                height,
                scale,
            };
            return;
        }
    }
}

impl LayerShellHandler for WaylandApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.quit = Some(QuitReason::SurfaceClosed);
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        // 我们使用固定尺寸：合成器建议的尺寸只作为日志，不随之改变桌宠本体尺寸。
        let _ = configure.new_size;
        layer.set_size(WINDOW_W as u32, WINDOW_H as u32);
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        if trace() {
            eprintln!("[trace] configure: new_size={:?}", configure.new_size);
        }
        self.configured = true;
        self.refresh_output();
        let origin = self.ui.reflow(self.output);
        self.apply_origin(origin);
        self.surface.set_buffer_scale(self.phys as i32);
        self.ui.mark_dirty();
        self.draw_frame();
        self.schedule_next_frame();
    }
}

impl CompositorHandler for WaylandApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        new_scale_factor: i32,
    ) {
        let phys = new_scale_factor.max(1) as f32;
        if (phys - self.phys).abs() > f32::EPSILON {
            self.phys = phys;
            self.surface.set_buffer_scale(new_scale_factor.max(1));
            // 旧尺寸 buffer 立即失效，交给池回收。
            self.buffers.clear();
            self.active_buffer = None;
            self.ui.mark_dirty();
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wayland_client::protocol::wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wayland_client::protocol::wl_output::WlOutput,
    ) {
        self.refresh_output();
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wayland_client::protocol::wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wayland_client::protocol::wl_output::WlOutput,
    ) {
        self.refresh_output();
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wayland_client::protocol::wl_output::WlOutput,
    ) {
        self.refresh_output();
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wayland_client::protocol::wl_output::WlOutput,
    ) {
        self.refresh_output();
    }
}

impl SeatHandler for WaylandApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.seat_state.get_pointer(qh, &seat).is_err() {
            // 拿不到指针能力不是致命错误：桌宠仍可显示，只是暂时不可交互。
            eprintln!("[qaqh-pet] 当前 seat 无指针能力，桌宠暂不可交互");
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        _capability: Capability,
    ) {
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

/// 调试开关：QAQH_PET_TRACE=1 时把指针与输入区域事件打到 stderr。
fn trace() -> bool {
    std::env::var_os("QAQH_PET_TRACE").is_some_and(|value| value != "0")
}

impl PointerHandler for WaylandApp {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wayland_client::protocol::wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let now = Instant::now();
        for event in events {
            if event.surface != self.surface {
                continue;
            }
            if trace() {
                eprintln!(
                    "[trace] pointer {:?} @ ({:.1}, {:.1})",
                    event.kind, event.position.0, event.position.1
                );
            }
            match event.kind {
                PointerEventKind::Press { button, .. } => {
                    if let Some(command) = self.ui.pointer_press(
                        button,
                        event.position,
                        event.position,
                        DragFrame::SurfaceLocal,
                        now,
                    ) {
                        self.handle_command(command);
                    }
                }
                PointerEventKind::Release { button, .. } => match button {
                    0x110 => {
                        if let Some(origin) = self.ui.pointer_release(event.position, now) {
                            let (x, y) = origin;
                            self.origin = origin;
                            self.layer.set_margin(y, 0, 0, x);
                            self.surface.commit();
                        }
                    }
                    0x111 => {}
                    _ => {}
                },
                PointerEventKind::Motion { .. } => {
                    if let Some(origin) =
                        self.ui
                            .pointer_motion(event.position, event.position, self.output)
                    {
                        let (x, y) = origin;
                        self.origin = origin;
                        self.layer.set_margin(y, 0, 0, x);
                        self.surface.commit();
                    }
                }
                PointerEventKind::Leave { .. } => self.ui.pointer_leave(),
                _ => {}
            }
        }
    }
}

impl wayland_client::Dispatch<wl_region::WlRegion, ()> for WaylandApp {
    fn event(
        _state: &mut Self,
        _proxy: &wl_region::WlRegion,
        _event: <wl_region::WlRegion as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl ShmHandler for WaylandApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for WaylandApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    fn runtime_add_global(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _name: u32,
        _interface: &str,
        _version: u32,
    ) {
    }

    fn runtime_remove_global(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _name: u32,
        _interface: &str,
    ) {
    }
}

impl RegistryHandler<WaylandApp> for WaylandApp {}

sctk::delegate_compositor!(WaylandApp);
sctk::delegate_output!(WaylandApp);
sctk::delegate_seat!(WaylandApp);
sctk::delegate_pointer!(WaylandApp);
sctk::delegate_shm!(WaylandApp);
sctk::delegate_layer!(WaylandApp);
sctk::delegate_registry!(WaylandApp);

/// 未使用但必须存在的常量引用（避免 `Duration` 导入被优化告警）。
const _: Option<Duration> = None;
const _: Option<GlobalData> = None;
