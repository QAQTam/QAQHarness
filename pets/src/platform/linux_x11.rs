//! Linux X11 兜底后端：32-bit ARGB TrueColor 窗口 + SHAPE 输入穿透。
//!
//! 适用场景：纯 X11 会话，以及 GNOME 这类不透传 `zwlr_layer_shell_v1` 的
//! XWayland 环境（后端选择器见 `platform::select_backend`）。
//!
//! 关键实现点：
//! * 深度 32 的 TrueColor visual + `override_redirect`：无边框、不进任务栏、不抢焦点；
//! * `_NET_WM_STATE_ABOVE`：置顶（与 Wayland `Layer::Top` 语义对齐）；
//! * SHAPE 输入区域：与 Wayland `wl_region` 用同一份 alpha 命中矩形；
//! * 拖动用 **根坐标**（`root_x/root_y`）：窗口移动不改变根坐标，绝对公式天然幂等。

use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{ConnectionExt as ShapeExt, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as XprotoExt,
    CreateGCAux, CreateWindowAux, EventMask, Gcontext, ImageFormat, PropMode, Rectangle,
    VisualClass, Visualid, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

use crate::Ui;
use crate::canvas::{WINDOW_H, WINDOW_W};
use crate::hit_region::{DragFrame, DragState, InputRect};
use crate::platform::{BackendError, EventReceiver, OutputGeometry, WindowCommand};

/// X11 后端主循环。
pub fn run(mut ui: Ui, receiver: EventReceiver) -> Result<(), BackendError> {
    let (connection, screen_num) = RustConnection::connect(None)
        .map_err(|error| BackendError::init("x11", format!("连接 X 服务器失败: {error}")))?;
    let screen = connection.setup().roots[screen_num].clone();
    let (visual, depth) = find_argb_visual(&connection, screen_num).ok_or_else(|| {
        BackendError::init(
            "x11",
            "当前 X 服务器没有 depth 32 的 TrueColor visual（无法做真透明窗口）",
        )
    })?;

    let output = OutputGeometry {
        width: u32::from(screen.width_in_pixels),
        height: u32::from(screen.height_in_pixels),
        scale: 1,
    };
    let origin = ui.reflow(output);

    let colormap = connection
        .generate_id()
        .map_err(|error| BackendError::init("x11", error))?;
    connection
        .create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual)
        .map_err(|error| BackendError::init("x11", error))?;

    let window = connection
        .generate_id()
        .map_err(|error| BackendError::init("x11", error))?;
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .border_pixel(0)
        .colormap(colormap)
        .override_redirect(1)
        .event_mask(
            EventMask::EXPOSURE
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::POINTER_MOTION
                | EventMask::LEAVE_WINDOW
                | EventMask::STRUCTURE_NOTIFY,
        );
    connection
        .create_window(
            depth,
            window,
            screen.root,
            origin.0 as i16,
            origin.1 as i16,
            WINDOW_W as u16,
            WINDOW_H as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &aux,
        )
        .map_err(|error| BackendError::init("x11", format!("创建窗口失败: {error}")))?;

    let gc: Gcontext = connection
        .generate_id()
        .map_err(|error| BackendError::init("x11", error))?;
    connection
        .create_gc(gc, window, &CreateGCAux::new().foreground(0).background(0))
        .map_err(|error| BackendError::init("x11", error))?;

    set_window_metadata(&connection, window)?;
    connection
        .map_window(window)
        .map_err(|error| BackendError::init("x11", format!("映射窗口失败: {error}")))?;
    connection
        .flush()
        .map_err(|error| BackendError::init("x11", format!("flush 失败: {error}")))?;

    let mut app = X11App {
        ui,
        connection,
        window,
        gc,
        output,
        origin,
        drag_frame: DragFrame::Root,
        next_frame_at: None,
        quit: false,
    };
    app.refresh_input_shape();
    app.draw_frame();

    let mut event_loop: EventLoop<X11App> =
        EventLoop::try_new().map_err(|error| BackendError::init("x11", error))?;
    let loop_handle = event_loop.handle();
    let fd = app
        .connection
        .stream()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|error| BackendError::init("x11", format!("复制 X 连接 fd 失败: {error}")))?;
    loop_handle
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, _, app: &mut X11App| {
                app.drain_events();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| BackendError::init("x11", format!("注册 X fd 事件源失败: {error}")))?;
    loop_handle
        .insert_source(receiver, |event, _, app: &mut X11App| {
            if let calloop::channel::Event::Msg(event) = event {
                app.ui.on_event(event);
            }
        })
        .map_err(|error| BackendError::init("x11", format!("注册事件汇失败: {error}")))?;

    loop {
        app.tick(Instant::now());
        let timeout = app.dispatch_timeout();
        // 同 Wayland 后端：用 dispatch 而不是 run（run 是内循环，会导致帧调度只跑一次）。
        event_loop
            .dispatch(timeout, &mut app)
            .map_err(|error| BackendError::init("x11", format!("事件循环失败: {error}")))?;
        if app.quit {
            return Ok(());
        }
    }
}

/// 找 depth 32 的 TrueColor visual（ARGB）。
fn find_argb_visual(connection: &RustConnection, screen_num: usize) -> Option<(Visualid, u8)> {
    let screen = &connection.setup().roots[screen_num];
    for depth in &screen.allowed_depths {
        if depth.depth != 32 {
            continue;
        }
        for visual in &depth.visuals {
            if visual.class == VisualClass::TRUE_COLOR {
                return Some((visual.visual_id, 32));
            }
        }
    }
    None
}

/// 设置窗口元数据（名称 / 类名 / 置顶 / 不抢焦点）。
fn set_window_metadata(connection: &RustConnection, window: Window) -> Result<(), BackendError> {
    let title = "qaqh-pet";
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )
        .map_err(|error| BackendError::init("x11", error))?;
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"qaqh-pet\0qaqh-pet\0",
        )
        .map_err(|error| BackendError::init("x11", error))?;
    let state_atom = connection
        .intern_atom(false, b"_NET_WM_STATE")
        .map_err(|error| BackendError::init("x11", error))?
        .reply()
        .map_err(|error| BackendError::init("x11", error))?
        .atom;
    let above_atom = connection
        .intern_atom(false, b"_NET_WM_STATE_ABOVE")
        .map_err(|error| BackendError::init("x11", error))?
        .reply()
        .map_err(|error| BackendError::init("x11", error))?
        .atom;
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            state_atom,
            AtomEnum::ATOM,
            &[above_atom],
        )
        .map_err(|error| BackendError::init("x11", error))?;
    Ok(())
}

/// X11 主状态。
struct X11App {
    ui: Ui,
    connection: RustConnection,
    window: Window,
    gc: Gcontext,
    output: OutputGeometry,
    origin: (i32, i32),
    drag_frame: DragFrame,
    /// 下一次允许绘制帧的时刻（None = 停表）。
    next_frame_at: Option<Instant>,
    quit: bool,
}

impl X11App {
    fn tick(&mut self, now: Instant) {
        self.ui.advance(now);
        let dirty = self.ui.take_dirty();
        let due = self.next_frame_at.is_none_or(|at| now >= at);
        if dirty || due {
            self.draw_frame();
            self.schedule_next_frame();
        }
    }

    fn schedule_next_frame(&mut self) {
        let now = Instant::now();
        self.next_frame_at = self.ui.next_frame_delay(now).map(|delay| now + delay);
    }

    fn dispatch_timeout(&self) -> Option<Duration> {
        if self.ui.is_dirty() {
            return Some(Duration::ZERO);
        }
        self.next_frame_at
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// 渲染并 put_image 到窗口。
    fn draw_frame(&mut self) {
        let (width, height) = (WINDOW_W as u32, WINDOW_H as u32);
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        let rects = self.ui.render_frame(self.output.scale as f32, &mut bgra);
        self.apply_input_shape(&rects);
        if let Err(error) = self.connection.put_image(
            ImageFormat::Z_PIXMAP,
            self.window,
            self.gc,
            width as u16,
            height as u16,
            0,
            0,
            0,
            32,
            &bgra,
        ) {
            eprintln!("[qaqh-pet] put_image 失败: {error}");
            return;
        }
        if let Err(error) = self.connection.flush() {
            eprintln!("[qaqh-pet] flush 失败: {error}");
        }
    }

    /// 用 alpha 命中矩形裁剪输入区域（SHAPE）。
    fn refresh_input_shape(&mut self) {
        let rects = self.ui.input_rects().to_vec();
        self.apply_input_shape(&rects);
    }

    fn apply_input_shape(&self, rects: &[InputRect]) {
        let rectangles: Vec<Rectangle> = if self.ui.is_dragging() {
            vec![Rectangle {
                x: 0,
                y: 0,
                width: WINDOW_W as u16,
                height: WINDOW_H as u16,
            }]
        } else {
            rects
                .iter()
                .filter_map(|rect| {
                    let width = u16::try_from(rect.w).ok()?;
                    let height = u16::try_from(rect.h).ok()?;
                    let x = i16::try_from(rect.x).ok()?;
                    let y = i16::try_from(rect.y).ok()?;
                    Some(Rectangle {
                        x,
                        y,
                        width,
                        height,
                    })
                })
                .collect()
        };
        if let Err(error) = self.connection.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.window,
            0,
            0,
            &rectangles,
        ) {
            eprintln!("[qaqh-pet] 设置 SHAPE 输入区域失败: {error}");
        }
    }

    /// 抽干 X 事件队列。
    fn drain_events(&mut self) {
        loop {
            match self.connection.poll_for_event() {
                Ok(Some(event)) => self.handle_event(event),
                Ok(None) => return,
                Err(error) => {
                    eprintln!("[qaqh-pet] 读取 X 事件失败: {error}");
                    return;
                }
            }
        }
    }

    fn handle_event(&mut self, event: Event) {
        let now = Instant::now();
        match event {
            Event::ButtonPress(press) => {
                let button = match press.detail {
                    1 => 0x110,
                    3 => 0x111,
                    _ => return,
                };
                let local = (f64::from(press.event_x), f64::from(press.event_y));
                let root = (f64::from(press.root_x), f64::from(press.root_y));
                if let Some(command) =
                    self.ui
                        .pointer_press(button, local, root, self.drag_frame, now)
                {
                    self.handle_command(command);
                }
            }
            Event::ButtonRelease(release) => {
                if release.detail == 1 {
                    let local = (f64::from(release.event_x), f64::from(release.event_y));
                    if let Some(origin) = self.ui.pointer_release(local, now) {
                        self.move_window(origin);
                    }
                }
            }
            Event::MotionNotify(motion) => {
                let local = (f64::from(motion.event_x), f64::from(motion.event_y));
                let root = (f64::from(motion.root_x), f64::from(motion.root_y));
                if let Some(origin) = self.ui.pointer_motion(local, root, self.output) {
                    self.move_window(origin);
                }
            }
            Event::LeaveNotify(_) => self.ui.pointer_leave(),
            Event::Expose(_) => self.ui.mark_dirty(),
            Event::ConfigureNotify(configure) => {
                // 外部（WM / 屏变）改了位置：同步进状态，避免下次拖动跳变。
                if configure.window == self.window {
                    self.origin = (i32::from(configure.x), i32::from(configure.y));
                }
            }
            _ => {}
        }
    }

    fn move_window(&mut self, origin: (i32, i32)) {
        self.origin = origin;
        let aux = ConfigureWindowAux::new().x(origin.0).y(origin.1);
        if let Err(error) = self.connection.configure_window(self.window, &aux) {
            eprintln!("[qaqh-pet] 移动窗口失败: {error}");
        }
        if let Err(error) = self.connection.flush() {
            eprintln!("[qaqh-pet] flush 失败: {error}");
        }
    }

    fn handle_command(&mut self, command: WindowCommand) {
        match command {
            WindowCommand::SetLayer(_layer) => {
                // X11 侧置顶由 _NET_WM_STATE_ABOVE 保证；层级切换只影响 Wayland。
                eprintln!("[qaqh-pet] X11 后端不支持层级切换（已保持 _NET_WM_STATE_ABOVE）");
            }
            WindowCommand::ResetCorner => {
                let origin = self.ui.reset_corner(self.output);
                self.move_window(origin);
            }
            WindowCommand::Quit => self.quit = true,
        }
    }
}

const _: Option<DragState> = None;
