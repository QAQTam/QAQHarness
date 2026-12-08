#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

//! qaqh-pet —— 跨平台原生桌宠（纯血 RingingV3 + tiny-skia 纯 CPU 软光栅）。
//!
//! 结构约定（docs/v27.0/PET_CROSS_PLATFORM_REWRITE_PLAN.md）：
//! * 渲染 / 状态 / 协议 100% 跨平台，只有 platform/ 隔离窗口系统差异；
//! * 所有无头可验证的逻辑（状态机、命中区、拖动、菜单几何、透明角）都能脱离
//!   Wayland/X11/Win32 直接单测，保证 CI 能对每条不变量做红→绿反证。

mod canvas;
mod config;
mod hit_region;
mod mascot;
mod mcp;
mod menu;
mod pack;
mod platform;
mod ringing;
mod state;

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::canvas::Layout;
use crate::config::{PetConfig, PetLayer};
use crate::hit_region::{DragFrame, DragState, InputRect};
use crate::menu::MenuAction;
use crate::platform::{BackendKind, OutputGeometry, WindowCommand};
use crate::state::{BackendCmd, PetEvent, PetState, Pose, PublicStatus};

const USAGE: &str = "\
qaqh-pet —— QAQ-Harness 桌宠

用法:
  qaqh-pet [选项]

选项:
  --pack <id>           皮肤包 id（默认 default）
  --scale <0.6-2.0>     缩放
  --mcp-port <port>     回环 MCP 端口（默认 47832）
  --mcp-token <token>   MCP Bearer 令牌
  --shell-exe <path>    打开主界面用的可执行文件
  --shell-arg <arg>     打开主界面时的附加参数
  --layer <top|overlay|bottom>
                        置顶层
  --probe <png>         无头渲染一帧并写 PNG（CI 冒烟，不开窗）
  --help                显示本帮助
";

fn main() {
    let mut config = PetConfig::load();
    let mut probe_path: Option<String> = None;
    let mut mcp_token: Option<String> = None;
    let mut config_dirty = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pack" => {
                if let Some(value) = args.next() {
                    config.pack_id = value;
                }
            }
            "--scale" => {
                if let Some(value) = args.next().and_then(|raw| raw.parse::<f32>().ok()) {
                    config.scale = value.clamp(0.6, 2.0);
                }
            }
            "--mcp-port" => {
                if let Some(value) = args.next().and_then(|raw| raw.parse::<u16>().ok()) {
                    config.mcp_port = value;
                }
            }
            "--mcp-token" => mcp_token = args.next(),
            "--shell-exe" => {
                if let Some(value) = args.next().filter(|value| !value.trim().is_empty()) {
                    config.shell_exe = Some(value);
                    config_dirty = true;
                }
            }
            "--shell-arg" => {
                if let Some(value) = args.next().filter(|value| !value.trim().is_empty()) {
                    config.shell_arg = Some(value);
                    config_dirty = true;
                }
            }
            "--layer" => {
                if let Some(value) = args.next() {
                    match PetLayer::parse(&value) {
                        Some(layer) => {
                            config.layer = layer;
                            config_dirty = true;
                        }
                        None => {
                            eprintln!("[qaqh-pet] 未知置顶层: {value}");
                            std::process::exit(2);
                        }
                    }
                }
            }
            "--probe" => probe_path = args.next(),
            "--help" | "-h" => {
                print!("{USAGE}");
                return;
            }
            other => {
                eprintln!("[qaqh-pet] 未知参数: {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if config_dirty && let Err(error) = config.save() {
        eprintln!("[qaqh-pet] 保存配置失败: {error}");
    }

    if let Some(path) = probe_path {
        probe(&config, &path);
        return;
    }

    if let Err(error) = run(config, mcp_token) {
        eprintln!("[qaqh-pet] 启动失败: {error}");
        std::process::exit(1);
    }
}

/// 装配：事件汇 → 后台 tokio（RingingV3 + MCP）→ 平台事件循环。
fn run(config: PetConfig, mcp_token: Option<String>) -> Result<(), platform::BackendError> {
    let bus = platform::event_bus();
    let (backend_tx, backend_rx) = tokio::sync::mpsc::unbounded_channel::<BackendCmd>();

    let ui = Ui::new(config.clone(), backend_tx.clone());
    let status = Arc::clone(&ui.status);
    spawn_backend(
        config, mcp_token, status, bus.sender, backend_tx, backend_rx,
    );
    run_backend(ui, bus.receiver)
}

/// 后台 tokio 运行时：RingingV3 + 回环 MCP（两条任务常驻）。
fn spawn_backend(
    config: PetConfig,
    mcp_token: Option<String>,
    status: Arc<RwLock<PublicStatus>>,
    bus: platform::EventSender,
    backend_tx: tokio::sync::mpsc::UnboundedSender<BackendCmd>,
    backend_rx: tokio::sync::mpsc::UnboundedReceiver<BackendCmd>,
) {
    let emit: ringing::Emitter = Arc::new(move |event| {
        // UI 线程已退出时发送失败属正常收尾。
        let _ = bus.send(event);
    });
    let mcp_port = config.mcp_port;
    std::thread::Builder::new()
        .name("qaqh-pet-runtime".to_string())
        .spawn(move || {
            // 单 worker 足够：RingingV3 订阅与回环 MCP 都是 IO 等待型，
            // 多开一个线程只会多一份 arena/栈占用（RSS 红线 25MB）。
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("构造 tokio 运行时");
            runtime.block_on(async move {
                let emit_mcp = Arc::clone(&emit);
                let ringing_task = ringing::run_ringing_loop(config, emit, backend_rx);
                let mcp_task =
                    mcp::run_mcp_server(mcp_port, mcp_token, status, emit_mcp, backend_tx);
                tokio::join!(ringing_task, mcp_task);
            });
        })
        .expect("启动后台运行时线程");
}

/// 无头冒烟：渲染一帧并写 PNG（透明角必须是真透明）。
fn probe(config: &PetConfig, path: &str) {
    let pack = pack::LoadedPack::load(&config.pack_id);
    let mut renderer = canvas::PetRenderer::new();
    let mut state = PetState::new(config.clone(), Instant::now());
    let layout = renderer.render(&mut state, &pack, 1.0);
    let pixmap = renderer.pixmap();
    let (width, height) = (pixmap.width(), pixmap.height());

    // tiny-skia 输出即预乘 RGBA；PNG 需要非预乘，逐像素还原。
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for pixel in pixmap.data().chunks_exact(4) {
        let alpha = pixel[3] as u32;
        if alpha == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        for channel in &pixel[..3] {
            rgba.push(((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8);
        }
        rgba.push(pixel[3]);
    }

    let file = std::fs::File::create(path).expect("创建 PNG");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("写 PNG 头");
    writer.write_image_data(&rgba).expect("写 PNG 数据");
    writer.finish().expect("收尾 PNG");

    let rects = renderer.input_rects(1.0, hit_region::CELL, hit_region::MAX_RECTS);
    println!(
        "[qaqh-pet] probe ok: {} ({}x{}), pet=({:.0},{:.0},{:.0}x{:.0}), 命中矩形 {} 个",
        path,
        width,
        height,
        layout.pet.0,
        layout.pet.1,
        layout.pet.2,
        layout.pet.3,
        rects.len()
    );
}

use crate::history::ClickHistory;

/// UI 侧装配：状态 + 渲染 + 交互（跨平台；平台后端只负责窗口与输入事件分发）。
pub(crate) struct Ui {
    /// 桌宠完整运行态。
    pub state: PetState,
    /// 回环 MCP 读取的投影。
    pub status: Arc<RwLock<PublicStatus>>,
    backend_tx: tokio::sync::mpsc::UnboundedSender<BackendCmd>,
    pack: pack::LoadedPack,
    renderer: canvas::PetRenderer,
    layout: Layout,
    input_rects: Vec<InputRect>,
    win_origin: (i32, i32),
    drag: Option<DragState>,
    clicks: ClickHistory,
    dragging_pose: Option<Pose>,
    dirty: bool,
}

impl Ui {
    /// 新建 UI（配置里的坐标先落地，输出尺寸到达后由 reflow 钳制）。
    pub fn new(
        config: PetConfig,
        backend_tx: tokio::sync::mpsc::UnboundedSender<BackendCmd>,
    ) -> Self {
        let pack = pack::LoadedPack::load(&config.pack_id);
        let win_origin = (config.x.unwrap_or(0), config.y.unwrap_or(0));
        let state = PetState::new(config, Instant::now());
        let status = Arc::new(RwLock::new(state.to_public_status()));
        Self {
            state,
            status,
            backend_tx,
            pack,
            renderer: canvas::PetRenderer::new(),
            layout: Layout {
                pet: (0.0, 0.0, 0.0, 0.0),
                bubble: None,
                badge: None,
            },
            input_rects: Vec::new(),
            win_origin,
            drag: None,
            clicks: ClickHistory::default(),
            dragging_pose: None,
            dirty: true,
        }
    }

    /// 消费一条跨线程信号。
    pub fn on_event(&mut self, event: PetEvent) {
        self.state.apply(event, Instant::now());
        self.dirty = true;
        self.publish();
    }

    /// 状态推进（时钟）。
    pub fn advance(&mut self, now: Instant) {
        self.state.tick(now);
        self.publish();
    }

    /// 把运行态投影给回环 MCP。
    fn publish(&self) {
        let mut guard = self.status.write().expect("状态锁");
        *guard = self.state.to_public_status();
    }

    /// 帧间隔（None = 停表，只等事件唤醒）。
    pub fn next_frame_delay(&self, now: Instant) -> Option<Duration> {
        if self.state.menu.is_some() {
            return Some(state::FRAME_CALM);
        }
        self.state.next_frame_delay(now)
    }

    /// 当前是否有待绘制的脏状态（不清除）。
    ///
    /// Linux 事件循环用它算 `dispatch` 超时；Windows 走 SetTimer，无需查询。
    #[cfg_attr(windows, allow(dead_code))]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// 取脏标记（消费式）。
    pub fn take_dirty(&mut self) -> bool {
        let dirty = self.dirty;
        self.dirty = false;
        dirty
    }

    /// 标记需要重绘。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 渲染一帧到 BGRA 缓冲，并刷新命中区缓存。
    pub fn render_frame(&mut self, phys: f32, dst: &mut [u8]) -> Vec<InputRect> {
        self.layout = self.renderer.render(&mut self.state, &self.pack, phys);
        self.renderer.blit_bgra(dst);
        self.input_rects = self
            .renderer
            .input_rects(phys, hit_region::CELL, hit_region::MAX_RECTS);
        self.input_rects.clone()
    }

    /// 上一次渲染得到的逻辑命中矩形。
    pub fn input_rects(&self) -> &[InputRect] {
        &self.input_rects
    }

    /// 拖动中（Wayland 隐式抓取期间窗口需保持整窗可命中）。
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some_and(|drag| drag.moved())
    }

    /// 输出几何变化后重新钳制窗口位置（多屏 / 改分辨率）。
    pub fn reflow(&mut self, output: OutputGeometry) -> (i32, i32) {
        let (w, h) = (canvas::WINDOW_W as u32, canvas::WINDOW_H as u32);
        let origin = match (self.state.config.x, self.state.config.y) {
            (Some(x), Some(y)) => hit_region::clamp_pos(x, y, w, h, output.width, output.height),
            _ => hit_region::default_corner(w, h, output.width, output.height, 48),
        };
        self.win_origin = origin;
        self.save_position(origin);
        origin
    }

    /// 复位到主屏右下角（同时清掉配置里的固定坐标并落盘）。
    pub fn reset_corner(&mut self, output: OutputGeometry) -> (i32, i32) {
        self.state.config.x = None;
        self.state.config.y = None;
        let (w, h) = (canvas::WINDOW_W as u32, canvas::WINDOW_H as u32);
        let origin = hit_region::default_corner(w, h, output.width, output.height, 48);
        self.win_origin = origin;
        if let Err(error) = self.state.config.save() {
            eprintln!("[qaqh-pet] 保存配置失败: {error}");
        }
        self.mark_dirty();
        origin
    }

    fn save_position(&mut self, origin: (i32, i32)) {
        self.state.config.x = Some(origin.0);
        self.state.config.y = Some(origin.1);
        if let Err(error) = self.state.config.save() {
            eprintln!("[qaqh-pet] 保存坐标失败: {error}");
        }
    }

    /// 指针按下（返回需要平台执行的窗口命令）。
    pub fn pointer_press(
        &mut self,
        button: u32,
        local: (f64, f64),
        drag_position: (f64, f64),
        frame: DragFrame,
        _now: Instant,
    ) -> Option<WindowCommand> {
        self.mark_dirty();
        const BTN_LEFT: u32 = 0x110;
        const BTN_RIGHT: u32 = 0x111;
        match button {
            BTN_RIGHT => {
                let mut menu = crate::menu::Menu::build(&self.state.config, self.state.locked_pose);
                menu.anchor = (local.0 as f32, local.1 as f32);
                self.state.menu = Some(menu);
                None
            }
            BTN_LEFT => {
                if self.state.menu.is_some() {
                    let action = self
                        .state
                        .menu
                        .as_ref()
                        .and_then(|menu| menu.action_at(local.0 as f32, local.1 as f32));
                    self.state.menu = None;
                    return match action {
                        Some(action) => self.dispatch(action),
                        None => None,
                    };
                }
                let (px, py, pw, ph) = self.layout.pet;
                let inside_pet = local.0 >= f64::from(px)
                    && local.0 < f64::from(px + pw)
                    && local.1 >= f64::from(py)
                    && local.1 < f64::from(py + ph);
                if inside_pet {
                    self.drag = Some(DragState::begin(frame, drag_position, self.win_origin));
                }
                None
            }
            _ => None,
        }
    }

    /// 指针移动：返回新的窗口左上角（仅拖动中）。
    pub fn pointer_motion(
        &mut self,
        local: (f64, f64),
        drag_position: (f64, f64),
        output: OutputGeometry,
    ) -> Option<(i32, i32)> {
        if let Some(menu) = self.state.menu.as_mut() {
            let hovered = menu.hit(local.0 as f32, local.1 as f32);
            if menu.hovered != hovered {
                menu.hovered = hovered;
                self.mark_dirty();
            }
        }
        let mut drag = self.drag?;
        let was_moved = drag.moved();
        let origin = drag.update(
            drag_position,
            canvas::WINDOW_W as u32,
            canvas::WINDOW_H as u32,
            output.width,
            output.height,
        );
        self.drag = Some(drag);
        if drag.moved() && !was_moved {
            self.dragging_pose = Some(self.state.pose);
            self.state.pose = Pose::Picked;
            self.mark_dirty();
        }
        if drag.moved() && origin != self.win_origin {
            self.win_origin = origin;
            self.mark_dirty();
            return Some(origin);
        }
        None
    }

    /// 指针松开：拖动落盘坐标，未拖动判定单击 / 双击。
    pub fn pointer_release(&mut self, local: (f64, f64), now: Instant) -> Option<(i32, i32)> {
        let Some(drag) = self.drag.take() else {
            return None;
        };
        if let Some(pose) = self.dragging_pose.take() {
            self.state.pose = pose;
        }
        self.mark_dirty();
        if drag.moved() {
            let origin = drag.origin();
            self.save_position(origin);
            return Some(origin);
        }
        let double = self.clicks.record(local, now);
        let index = self.state.next_idx();
        let text = if double {
            self.pack
                .pick_line(&self.pack.manifest.lines.double_click, index, "收到指令✦")
                .to_string()
        } else {
            self.pack
                .pick_line(&self.pack.manifest.lines.click, index, "星轨在线✦")
                .to_string()
        };
        self.state.say(text, 4, now);
        self.state.trigger_bounce(true, now);
        None
    }

    /// 指针离开表面（拖动中保留状态，避免甩太快丢帧）。
    pub fn pointer_leave(&mut self) {
        if let Some(menu) = self.state.menu.as_mut()
            && menu.hovered.take().is_some()
        {
            self.mark_dirty();
        }
    }

    /// 执行菜单动作。
    pub fn dispatch(&mut self, action: MenuAction) -> Option<WindowCommand> {
        match action {
            MenuAction::OpenDesktop => {
                if let Err(error) = open_desktop(&self.state.config) {
                    let now = Instant::now();
                    self.state.say(format!("打不开主界面：{error}"), 6, now);
                }
                None
            }
            MenuAction::RefreshBalance => {
                let _ = self.backend_tx.send(BackendCmd::RefreshBalance);
                None
            }
            MenuAction::ToggleBalance => {
                self.state.config.show_balance = !self.state.config.show_balance;
                self.persist();
                None
            }
            MenuAction::SetPose(pose) => {
                self.state.apply(PetEvent::SetPose(pose), Instant::now());
                self.mark_dirty();
                None
            }
            MenuAction::CycleScale => {
                const STEPS: [f32; 4] = [0.8, 1.0, 1.25, 1.5];
                let current = self.state.config.clamped_scale();
                let next = STEPS
                    .iter()
                    .copied()
                    .find(|step| *step > current + f32::EPSILON)
                    .unwrap_or(STEPS[0]);
                self.state.config.scale = next;
                self.persist();
                None
            }
            MenuAction::CycleLayer => {
                let next = self.state.config.layer.next();
                self.state.config.layer = next;
                self.persist();
                Some(WindowCommand::SetLayer(next))
            }
            MenuAction::ResetCorner => Some(WindowCommand::ResetCorner),
            MenuAction::ReloadPack => {
                self.pack = pack::LoadedPack::load(&self.state.config.pack_id);
                self.mark_dirty();
                None
            }
            MenuAction::Quit => Some(WindowCommand::Quit),
        }
    }

    fn persist(&mut self) {
        if let Err(error) = self.state.config.save() {
            eprintln!("[qaqh-pet] 保存配置失败: {error}");
        }
        self.mark_dirty();
    }
}

/// 打开主界面（qaqh --desktop 或用户自定义可执行文件）。
fn open_desktop(config: &PetConfig) -> std::io::Result<()> {
    let mut command = match &config.shell_exe {
        Some(exe) if !exe.trim().is_empty() => std::process::Command::new(exe),
        _ => std::process::Command::new("qaqh"),
    };
    if let Some(arg) = &config.shell_arg
        && !arg.trim().is_empty()
    {
        command.arg(arg);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// 平台后端分派（Linux 双后端 + Windows 后端）。
pub(crate) fn run_backend(
    ui: Ui,
    receiver: platform::EventReceiver,
) -> Result<(), platform::BackendError> {
    let probe = detect_environment();
    let backend = platform::select_backend(&probe)?;
    eprintln!("[qaqh-pet] 后端: {}", backend.label());
    match backend {
        #[cfg(target_os = "linux")]
        BackendKind::WaylandLayerShell => platform::linux_wayland::run(ui, receiver),
        #[cfg(target_os = "linux")]
        BackendKind::X11 => platform::linux_x11::run(ui, receiver),
        #[cfg(windows)]
        BackendKind::Windows => platform::windows::run(ui, receiver),
        #[allow(unreachable_patterns)]
        _ => Err(platform::BackendError::NoBackend),
    }
}

/// 环境探测：读环境变量 + （Linux）实际连一次 Wayland 查全局。
pub(crate) fn detect_environment() -> platform::EnvironmentProbe {
    let wayland_display = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let x11_display = std::env::var("DISPLAY")
        .ok()
        .filter(|value| !value.trim().is_empty());
    #[cfg(target_os = "linux")]
    let has_layer_shell = wayland_display
        .as_ref()
        .is_some_and(|_| platform::linux_wayland::probe_layer_shell());
    #[cfg(not(target_os = "linux"))]
    let has_layer_shell = false;
    platform::EnvironmentProbe {
        wayland_display,
        has_layer_shell,
        x11_display,
    }
}

/// 单击 / 双击判定。
mod history {
    use std::time::Instant;

    /// 最近一次点击记录。
    #[derive(Debug, Default)]
    pub struct ClickHistory {
        last: Option<(Instant, (f64, f64))>,
    }

    impl ClickHistory {
        /// 记录一次点击，返回是否构成双击（320ms / 12px 内）。
        pub fn record(&mut self, position: (f64, f64), now: Instant) -> bool {
            let double = match self.last {
                Some((at, previous)) => {
                    now.saturating_duration_since(at) <= crate::platform::CLICK_WINDOW
                        && (previous.0 - position.0).abs() <= 12.0
                        && (previous.1 - position.1).abs() <= 12.0
                }
                None => false,
            };
            self.last = if double { None } else { Some((now, position)) };
            double
        }
    }
}
