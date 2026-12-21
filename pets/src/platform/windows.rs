//! Windows 后端：Win32 分层透明窗（`UpdateLayeredWindow` + 32-bit Top-Down DIB）。
//!
//! 设计要点（与 Wayland 后端语义对齐）：
//! * `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE`：
//!   真透明、不进任务栏、不进 Alt+Tab、绝不抢键盘焦点；
//! * 预乘 BGRA 直接写进持久 DIB，每帧一次 `UpdateLayeredWindow`，零 GDI+ 抖动；
//! * 自适应 `SetTimer`：帧间隔来自状态机（静止时只保留长周期唤醒）；
//! * 拖动用 `GetCursorPos` 屏幕坐标（绝对模型，天然幂等）；
//! * 右键菜单是自绘的（与 Linux 完全同一份 UI 代码），不再有 `TrackPopupMenu` 样板。
//!
//! 说明：本文件已通过 `x86_64-pc-windows-gnu` 目标的类型检查，但**未在真机运行**
//! （宪法 #13：未验范围必须如实标注）。

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ,
    ReleaseDC, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, HTCLIENT, HTTRANSPARENT, HWND_NOTOPMOST,
    HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_DESTROY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::Ui;
use crate::canvas::{WINDOW_H, WINDOW_W};
use crate::hit_region::{DragFrame, InputRect};
use crate::platform::{BackendError, EventReceiver, OutputGeometry, WindowCommand};

/// 帧定时器 id。
const TIMER_FRAME: usize = 1;
/// 后台事件唤醒消息。
const WM_PET_WAKE: u32 = WM_APP + 1;
/// 指针离开窗口（windows-sys 把它放在 Win32_UI_Controls 下，单独引一个 feature 不值当）。
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 唤醒用窗口句柄（emit 线程通过 PostMessage 唤醒消息循环）。
static WAKE_HWND: AtomicIsize = AtomicIsize::new(0);

/// 从任意线程唤醒 UI 消息循环（Renderer 通知/协议事件到达时使用）。
pub fn wake() {
    let raw = WAKE_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        let hwnd = raw as HWND;
        // 刻意忽略返回值：窗口已销毁时唤醒失败属正常收尾。
        unsafe {
            PostMessageW(hwnd, WM_PET_WAKE, 0, 0);
        }
    }
}

/// 启动 Windows 后端（阻塞在消息循环里）。
pub fn run(mut ui: Ui, receiver: EventReceiver) -> Result<(), BackendError> {
    let output = work_area();
    let origin = ui.reflow(output);

    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err(BackendError::init("win32", "GetModuleHandleW 失败"));
        }
        let class_name = wide("QaqhPetWindow");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return Err(BackendError::init("win32", "RegisterClassW 失败"));
        }

        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            wide("qaqh-pet").as_ptr(),
            WS_POPUP,
            origin.0,
            origin.1,
            WINDOW_W as i32,
            WINDOW_H as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(BackendError::init("win32", "CreateWindowExW 失败"));
        }

        let dib = match DibSection::new(WINDOW_W as i32, WINDOW_H as i32) {
            Some(dib) => dib,
            None => return Err(BackendError::init("win32", "CreateDIBSection 失败")),
        };

        let mut ctx = Box::new(WinCtx {
            ui,
            hwnd,
            dib,
            receiver,
            origin,
            dirty: true,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *ctx as *mut WinCtx) as isize);
        WAKE_HWND.store(hwnd as isize, Ordering::Relaxed);

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        ctx.tick_and_draw(Instant::now());
        ctx.arm_timer();

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        WAKE_HWND.store(0, Ordering::Relaxed);
    }
    Ok(())
}

/// 运行期状态（挂在 GWLP_USERDATA 上，单线程独占）。
struct WinCtx {
    ui: Ui,
    hwnd: HWND,
    dib: DibSection,
    receiver: EventReceiver,
    origin: (i32, i32),
    dirty: bool,
}

impl WinCtx {
    /// 推进时钟 + 抽干事件 + 按需重绘。
    fn tick_and_draw(&mut self, now: Instant) {
        while let Some(event) = self.receiver.try_next() {
            self.ui.on_event(event);
        }
        self.ui.advance(now);
        if self.dirty || self.ui.take_dirty() {
            self.draw();
        }
    }

    /// 渲染一帧并 UpdateLayeredWindow。
    fn draw(&mut self) {
        self.dirty = false;
        // Win32 后端按 1:1 物理像素呈现（DIB 尺寸 = 逻辑尺寸）。
        self.ui.render_frame(1.0, self.dib.buffer_mut());
        if !self.dib.present(self.hwnd, self.origin) {
            eprintln!("[qaqh-pet] UpdateLayeredWindow 失败");
        }
    }

    /// 按状态机给出的帧间隔重设定时器（静止时退到长周期）。
    fn arm_timer(&self) {
        let delay = self
            .ui
            .next_frame_delay(Instant::now())
            .map_or(1000, |delay| delay.as_millis().max(16) as u32);
        unsafe {
            KillTimer(self.hwnd, TIMER_FRAME);
            SetTimer(self.hwnd, TIMER_FRAME, delay, None);
        }
    }

    fn move_window(&mut self, origin: (i32, i32)) {
        self.origin = origin;
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                origin.0,
                origin.1,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.dirty = true;
    }

    fn handle_command(&mut self, command: WindowCommand) {
        match command {
            WindowCommand::SetLayer(layer) => {
                let topmost = layer != crate::config::PetLayer::Bottom;
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        if topmost {
                            HWND_TOPMOST
                        } else {
                            HWND_NOTOPMOST
                        },
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            WindowCommand::ResetCorner => {
                let origin = self.ui.reset_corner(work_area());
                self.move_window(origin);
            }
            WindowCommand::Quit => unsafe {
                DestroyWindow(self.hwnd);
            },
        }
    }
}

/// 32-bit Top-Down DIB（预乘 BGRA，复用到尺寸变化）。
struct DibSection {
    bitmap: isize,
    bits: *mut u8,
    width: i32,
    height: i32,
    len: usize,
}

impl DibSection {
    fn new(width: i32, height: i32) -> Option<Self> {
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // 负数 = Top-Down，行序与我们的缓冲区一致
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = header;
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                screen,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            ReleaseDC(std::ptr::null_mut(), screen);
            if bitmap.is_null() || bits.is_null() {
                return None;
            }
            Some(Self {
                bitmap: bitmap as isize,
                bits: bits as *mut u8,
                width,
                height,
                len: (width as usize) * (height as usize) * 4,
            })
        }
    }

    fn buffer_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }

    /// 一次 UpdateLayeredWindow 完成提交。
    fn present(&self, hwnd: HWND, origin: (i32, i32)) -> bool {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return false;
            }
            let memory = CreateCompatibleDC(screen);
            if memory.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
                return false;
            }
            let previous = SelectObject(memory, self.bitmap as HGDIOBJ);
            let destination = POINT {
                x: origin.0,
                y: origin.1,
            };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let source = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(
                hwnd,
                screen,
                &destination,
                &size,
                memory,
                &source,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(memory, previous);
            DeleteDC(memory);
            ReleaseDC(std::ptr::null_mut(), screen);
            ok != 0
        }
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.bitmap as HGDIOBJ);
        }
    }
}

/// 窗口过程。
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    let ctx = raw as *mut WinCtx;
    if ctx.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let ctx = unsafe { &mut *ctx };
    match message {
        WM_PET_WAKE => {
            ctx.tick_and_draw(Instant::now());
            ctx.arm_timer();
            0
        }
        WM_TIMER => {
            if wparam == TIMER_FRAME {
                ctx.tick_and_draw(Instant::now());
                ctx.arm_timer();
            }
            0
        }
        WM_LBUTTONDOWN => {
            let local = point_from_lparam(lparam);
            let cursor = cursor_position();
            if let Some(command) =
                ctx.ui
                    .pointer_press(0x110, local, cursor, DragFrame::Root, Instant::now())
            {
                ctx.handle_command(command);
            } else {
                unsafe {
                    SetCapture(hwnd);
                }
            }
            ctx.dirty = true;
            ctx.tick_and_draw(Instant::now());
            ctx.arm_timer();
            0
        }
        WM_MOUSEMOVE => {
            track_mouse_leave(hwnd);
            let local = point_from_lparam(lparam);
            let cursor = cursor_position();
            if let Some(origin) = ctx.ui.pointer_motion(local, cursor, work_area()) {
                ctx.move_window(origin);
                ctx.tick_and_draw(Instant::now());
                ctx.arm_timer();
            }
            0
        }
        WM_MOUSELEAVE => {
            ctx.ui.pointer_leave();
            0
        }
        WM_LBUTTONUP => {
            unsafe {
                ReleaseCapture();
            }
            let local = point_from_lparam(lparam);
            if let Some(origin) = ctx.ui.pointer_release(local, Instant::now()) {
                ctx.move_window(origin);
            }
            ctx.dirty = true;
            ctx.tick_and_draw(Instant::now());
            ctx.arm_timer();
            0
        }
        WM_RBUTTONUP => {
            let local = point_from_lparam(lparam);
            let cursor = cursor_position();
            if let Some(command) =
                ctx.ui
                    .pointer_press(0x111, local, cursor, DragFrame::Root, Instant::now())
            {
                ctx.handle_command(command);
            }
            ctx.dirty = true;
            ctx.tick_and_draw(Instant::now());
            ctx.arm_timer();
            0
        }
        WM_SETCURSOR => {
            // 明确重置为普通箭头，避免启动时 Explorer 的 IDC_APPSTARTING 圆圈残留。
            if (lparam & 0xFFFF) as u16 == HTCLIENT as u16 {
                unsafe {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
                }
                1
            } else {
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        WM_NCHITTEST => {
            // 与 Wayland set_input_region 语义对齐：透明区域一律穿透到背后窗口。
            let packed_x = (lparam & 0xFFFF) as i16 as i32;
            let packed_y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut origin = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut origin) } == 0 {
                return HTTRANSPARENT as isize;
            }
            let local = (
                f64::from(origin.x - ctx.origin.0),
                f64::from(origin.y - ctx.origin.1),
            );
            let _ = (packed_x, packed_y);
            if ctx.ui.is_dragging() || hit_input(&ctx.ui, local) {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            }
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// 请求一次 WM_MOUSELEAVE（进入/离开表面的悬停态清理）。
fn track_mouse_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // 失败无副作用（重复注册或窗口即将销毁），刻意不当作错误处理。
    unsafe {
        TrackMouseEvent(&mut track);
    }
}

/// 命中测试：坐标落在任一 alpha 命中矩形内才算点中桌宠。
fn hit_input(ui: &Ui, local: (f64, f64)) -> bool {
    let rects: &[InputRect] = ui.input_rects();
    rects.iter().any(|rect| {
        local.0 >= f64::from(rect.x)
            && local.0 < f64::from(rect.x + rect.w)
            && local.1 >= f64::from(rect.y)
            && local.1 < f64::from(rect.y + rect.h)
    })
}

fn point_from_lparam(lparam: LPARAM) -> (f64, f64) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (f64::from(x), f64::from(y))
}

fn cursor_position() -> (f64, f64) {
    let mut point = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut point) };
    if ok == 0 {
        return (0.0, 0.0);
    }
    (f64::from(point.x), f64::from(point.y))
}

/// 工作区（不含任务栏）几何。
fn work_area() -> OutputGeometry {
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut rect as *mut RECT).cast::<c_void>(),
            0,
        )
    };
    if ok == 0 {
        return OutputGeometry::default();
    }
    OutputGeometry {
        width: (rect.right - rect.left).max(0) as u32,
        height: (rect.bottom - rect.top).max(0) as u32,
        scale: 1,
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
