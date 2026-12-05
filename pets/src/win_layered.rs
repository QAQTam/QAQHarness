use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use windows_sys::Win32::libloaderapi::GetModuleHandleW;
use windows_sys::Win32::windef::{HBITMAP, HDC, HWND, POINT, RECT, SIZE};
use windows_sys::Win32::wingdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows_sys::Win32::winuser::{
    AppendMenuW, CS_DBLCLKS, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetDC, GetMessageW,
    GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, ReleaseCapture, ReleaseDC, SPI_GETWORKAREA, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCapture, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::canvas::PetRenderer;
use crate::pack::LoadedPack;
use crate::state::{BackendCmd, Mood, PetConfig, PetEvent, PetState, Pose, PublicStatus};

const TIMER_FRAME: usize = 1;
const WM_PET_WAKE: u32 = WM_APP as u32 + 1;

const CMD_OPEN_SHELL: u32 = 100;
const CMD_REFRESH_BAL: u32 = 101;
const CMD_TOGGLE_BAL: u32 = 102;
const CMD_POSE_AUTO: u32 = 200;
const CMD_POSE_IDLE: u32 = 201;
const CMD_POSE_GAMING: u32 = 202;
const CMD_POSE_WORKING: u32 = 203;
const CMD_POSE_DOZE: u32 = 204;
const CMD_SCALE_80: u32 = 401;
const CMD_SCALE_100: u32 = 402;
const CMD_SCALE_125: u32 = 403;
const CMD_SCALE_150: u32 = 404;
const CMD_TOGGLE_TOPMOST: u32 = 410;
const CMD_RESET_POS: u32 = 411;
const CMD_RELOAD_PACK: u32 = 412;
const CMD_SHOW_STATUS: u32 = 490;
const CMD_QUIT: u32 = 499;

/// 可跨线程唤醒 Win32 主窗循环的轻量句柄。
#[derive(Clone)]
pub struct WindowWake {
    hwnd: Arc<Mutex<isize>>,
    queue: Arc<Mutex<Vec<PetEvent>>>,
}

impl WindowWake {
    pub fn new() -> Self {
        Self {
            hwnd: Arc::new(Mutex::new(0)),
            queue: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn bind_hwnd(&self, hwnd: HWND) {
        *self.hwnd.lock().unwrap() = hwnd as isize;
        unsafe {
            PostMessageW(hwnd, WM_PET_WAKE, 0, 0);
        }
    }

    pub fn push(&self, event: PetEvent) {
        self.queue.lock().unwrap().push(event);
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_PET_WAKE, 0, 0);
            }
        }
    }

    fn drain(&self) -> Vec<PetEvent> {
        std::mem::take(&mut *self.queue.lock().unwrap())
    }
}

/// 持久化 32-bit Top-Down DIBSection：按窗口尺寸复用，避免每帧创建/销毁 GDI 对象。
struct LayeredSurface {
    hdc_mem: HDC,
    hbitmap: HBITMAP,
    old_obj: *mut c_void,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl LayeredSurface {
    fn new(width: i32, height: i32) -> Self {
        unsafe {
            let hdc_screen = GetDC(null_mut());
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let (hbitmap, bits) = create_dib(hdc_screen, width, height);
            let old_obj = SelectObject(hdc_mem, hbitmap as *mut c_void);
            ReleaseDC(null_mut(), hdc_screen);
            Self {
                hdc_mem,
                hbitmap,
                old_obj,
                bits,
                width,
                height,
            }
        }
    }

    fn ensure_size(&mut self, width: i32, height: i32) {
        if self.width == width && self.height == height {
            return;
        }
        unsafe {
            let hdc_screen = GetDC(null_mut());
            SelectObject(self.hdc_mem, self.old_obj);
            DeleteObject(self.hbitmap as *mut c_void);
            let (hbitmap, bits) = create_dib(hdc_screen, width, height);
            self.old_obj = SelectObject(self.hdc_mem, hbitmap as *mut c_void);
            self.hbitmap = hbitmap;
            self.bits = bits;
            self.width = width;
            self.height = height;
            ReleaseDC(null_mut(), hdc_screen);
        }
    }

    fn buffer_mut(&mut self) -> &mut [u8] {
        let len = (self.width as usize) * (self.height as usize) * 4;
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }

    fn present(&self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let hdc_screen = GetDC(null_mut());
            let pt_dst = POINT { x, y };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                hdc_screen,
                &pt_dst,
                &size,
                self.hdc_mem,
                &pt_src,
                0,
                &blend,
                ULW_ALPHA as u32,
            );
            ReleaseDC(null_mut(), hdc_screen);
        }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc_mem, self.old_obj);
            DeleteObject(self.hbitmap as *mut c_void);
            DeleteDC(self.hdc_mem);
        }
    }
}

unsafe fn create_dib(hdc_screen: HDC, width: i32, height: i32) -> (HBITMAP, *mut u8) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB as u32,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };
    let mut bits: *mut c_void = null_mut();
    let hbm = unsafe {
        CreateDIBSection(
            hdc_screen,
            &bmi,
            DIB_RGB_COLORS as u32,
            &mut bits,
            null_mut(),
            0,
        )
    };
    assert!(!hbm.is_null() && !bits.is_null(), "CreateDIBSection failed");
    (hbm, bits as *mut u8)
}

struct WindowApp {
    hwnd: HWND,
    x: i32,
    y: i32,
    state: PetState,
    pack: LoadedPack,
    renderer: PetRenderer,
    surface: LayeredSurface,
    wake: WindowWake,
    public_status: Arc<RwLock<PublicStatus>>,
    backend_tx: mpsc::UnboundedSender<BackendCmd>,
    current_timer_ms: u32,
    dragging: bool,
    drag_moved: bool,
    press_started: Option<Instant>,
    press_screen: (i32, i32),
    drag_origin_win: (i32, i32),
    pre_pick_pose: Option<Pose>,
}

impl WindowApp {
    fn desired_size(&self) -> (i32, i32) {
        let s = self.state.config.scale.clamp(0.6, 2.0);
        let w = (256.0 * s).round() as i32;
        let h = (316.0 * s).round() as i32;
        (w.max(168), h.max(200))
    }

    fn sync_layout_and_present(&mut self) {
        let (want_w, want_h) = self.desired_size();
        let old_h = self.surface.height;
        if want_h != old_h {
            self.y += old_h - want_h;
        }
        self.clamp_to_work_area(want_w, want_h);
        self.surface.ensure_size(want_w, want_h);
        self.renderer.ensure_size(want_w as u32, want_h as u32);
        self.renderer
            .render_into_bgra(&self.state, &self.pack, self.surface.buffer_mut());
        self.surface.present(self.hwnd, self.x, self.y);
        *self.public_status.write().unwrap() = self.state.to_public_status();
        self.update_timer_cadence();
    }

    fn update_timer_cadence(&mut self) {
        // 弹跳/拖拽/待审批 30 FPS；平时柔和呼吸与眨眼仅 8 FPS（125ms），极致省电
        let want_ms = if self.dragging || self.state.needs_active_fps() {
            33
        } else {
            125
        };
        if want_ms != self.current_timer_ms {
            self.current_timer_ms = want_ms;
            unsafe {
                KillTimer(self.hwnd, TIMER_FRAME);
                SetTimer(self.hwnd, TIMER_FRAME, want_ms, None);
            }
        }
    }

    fn clamp_to_work_area(&mut self, w: i32, h: i32) {
        let wa = get_work_area();
        let max_x = (wa.right - w).max(wa.left);
        let max_y = (wa.bottom - h).max(wa.top);
        self.x = self.x.clamp(wa.left, max_x);
        self.y = self.y.clamp(wa.top, max_y);
    }

    fn move_to_bottom_right(&mut self) {
        let (w, h) = self.desired_size();
        let wa = get_work_area();
        self.x = (wa.right - w - 24).max(wa.left);
        self.y = (wa.bottom - h - 16).max(wa.top);
        self.persist_pos();
    }

    fn persist_pos(&mut self) {
        self.state.config.x = Some(self.x);
        self.state.config.y = Some(self.y);
        self.state.config.save();
    }

    fn apply_topmost(&self) {
        let insert_after = if self.state.config.always_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        unsafe {
            SetWindowPos(
                self.hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                (SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) as u32,
            );
        }
    }

    fn process_events(&mut self) {
        let events = self.wake.drain();
        for ev in events {
            self.handle_event(ev);
        }
    }

    fn handle_event(&mut self, ev: PetEvent) {
        match ev {
            PetEvent::DaemonConnected(ok) => {
                let was = self.state.daemon_connected;
                self.state.daemon_connected = ok;
                if ok && !was {
                    self.state.activity_label = "待机".into();
                    self.state.say("已连上 QAQH daemon✦ 随时播报状态与余额。", 5);
                } else if !ok {
                    self.state.activity_label = "离线".into();
                }
            }
            PetEvent::WatchedSession(seed) => {
                self.state.watched_session = seed;
            }
            PetEvent::BalanceUpdated(snap) => {
                let became_low = snap.low_balance && !self.state.balance.low_balance;
                self.state.balance = snap;
                if self.state.balance.low_balance {
                    self.state.mood = Mood::Worry;
                    if became_low {
                        let idx = self.state.next_idx();
                        let line = self
                            .pack
                            .pick_line(&self.pack.manifest.lines.low_balance, idx, "余额低于阈值啦！")
                            .to_string();
                        self.state.say(line, 10);
                    }
                } else if self.state.mood == Mood::Worry && self.state.effective_pose() != Pose::WaitingApproval {
                    self.state.mood = Mood::Normal;
                }
            }
            PetEvent::WorkStarted { by_user } => {
                self.state.activity_label = "干活中".into();
                if self.state.locked_pose.is_none() {
                    if by_user && self.state.pose == Pose::Gaming {
                        self.state.pose = Pose::Startled;
                        self.state.startled_until = Some(Instant::now() + Duration::from_millis(1400));
                        self.state.trigger_bounce(false);
                        let idx = self.state.next_idx();
                        let line = self
                            .pack
                            .pick_line(&self.pack.manifest.lines.work_start, idx, "呀！老板派活了，掌机先收起来！")
                            .to_string();
                        self.state.say(line, 6);
                    } else {
                        self.state.pose = Pose::Working;
                    }
                }
            }
            PetEvent::ActivityChanged {
                waiting_user,
                running,
                label,
            } => {
                self.state.activity_label = label;
                if self.state.locked_pose.is_none() {
                    if waiting_user {
                        let was_waiting = self.state.pose == Pose::WaitingApproval;
                        self.state.pose = Pose::WaitingApproval;
                        self.state.mood = Mood::Worry;
                        if !was_waiting {
                            self.state.trigger_bounce(false);
                            let idx = self.state.next_idx();
                            let line = self
                                .pack
                                .pick_line(&self.pack.manifest.lines.waiting_user, idx, "有待处理的审批或提问哦！")
                                .to_string();
                            self.state.say(line, 12);
                        }
                    } else if running {
                        if self.state.pose != Pose::Startled {
                            self.state.pose = Pose::Working;
                        }
                    } else if matches!(self.state.pose, Pose::Working | Pose::WaitingApproval | Pose::Startled) {
                        self.state.pose = Pose::Idle;
                        self.state.idle_since = Instant::now();
                        if !self.state.balance.low_balance && self.state.mood == Mood::Worry {
                            self.state.mood = Mood::Normal;
                        }
                    }
                }
            }
            PetEvent::WorkEnded { is_error, summary } => {
                self.state.activity_label = "待机".into();
                self.state.idle_since = Instant::now();
                if self.state.locked_pose.is_none() {
                    self.state.pose = Pose::Idle;
                }
                if is_error {
                    self.state.mood = Mood::Worry;
                    let idx = self.state.next_idx();
                    let fallback = self
                        .pack
                        .pick_line(&self.pack.manifest.lines.work_error, idx, "刚刚的回合好像报错了！")
                        .to_string();
                    let msg = match summary {
                        Some(s) if !s.trim().is_empty() => {
                            let short: String = s.trim().chars().take(36).collect();
                            format!("回合报错：{short}")
                        }
                        _ => fallback,
                    };
                    self.state.say(msg, 10);
                } else {
                    self.state.mood = Mood::Happy;
                    self.state.happy_until = Some(Instant::now() + Duration::from_secs(4));
                    self.state.trigger_bounce(true);
                    let idx = self.state.next_idx();
                    let line = self
                        .pack
                        .pick_line(&self.pack.manifest.lines.work_end, idx, "回合完成啦✦")
                        .to_string();
                    self.state.say(line, 6);
                }
            }
            PetEvent::HandoffSealed { work_summary } => {
                if self.state.locked_pose.is_none() {
                    self.state.pose = Pose::Handoff;
                    self.state.handoff_until = Some(Instant::now() + Duration::from_secs(8));
                }
                self.state.trigger_bounce(true);
                let msg = if work_summary.trim().is_empty() {
                    let idx = self.state.next_idx();
                    self.pack
                        .pick_line(&self.pack.manifest.lines.handoff, idx, "已封箱交接✦")
                        .to_string()
                } else {
                    let short: String = work_summary.trim().chars().take(34).collect();
                    format!("已封箱交接：{short}")
                };
                self.state.say(msg, 10);
            }
            PetEvent::ProviderRetrying { attempt, max_attempts } => {
                self.state.mood = Mood::Worry;
                self.state.activity_label = format!("重试 {attempt}/{max_attempts}");
                self.state.say(format!("模型响应有点慢，正在第 {attempt}/{max_attempts} 次重试…"), 6);
            }
            PetEvent::StreamPhase { label } => {
                self.state.activity_label = label;
                if self.state.locked_pose.is_none() && self.state.pose != Pose::Startled {
                    self.state.pose = Pose::Working;
                }
            }
            PetEvent::ToolActivity { tool_name } => {
                let lower = tool_name.to_ascii_lowercase();
                let label = if lower.contains("shell") || lower.contains("exec") || lower.contains("bash") || lower.contains("pwsh") {
                    "跑命令中"
                } else if lower.contains("edit") || lower.contains("write") || lower.contains("patch") {
                    "写代码中"
                } else if lower.contains("read") || lower.contains("search") || lower.contains("grep") {
                    "翻代码中"
                } else if lower.contains("web") || lower.contains("browser") {
                    "查资料中"
                } else {
                    "调工具中"
                };
                self.state.activity_label = label.to_string();
            }
            PetEvent::Say { text, seconds } => {
                self.state.trigger_bounce(false);
                self.state.say(text, seconds);
            }
            PetEvent::SetPose { pose } => {
                self.state.locked_pose = pose;
                if let Some(p) = pose {
                    self.state.pose = p;
                }
            }
            PetEvent::Quit => unsafe {
                DestroyWindow(self.hwnd);
            },
        }
    }

    fn wake_shell(&mut self) -> bool {
        let Some(exe) = self.state.config.shell_exe.clone() else {
            self.state.say("请先从 QAQH 设置页启动一次桌宠，以自动绑定主窗路径。", 6);
            return false;
        };
        let mut cmd = std::process::Command::new(&exe);
        if let Some(arg) = &self.state.config.shell_arg {
            cmd.arg(arg);
        }
        match cmd.spawn() {
            Ok(_) => {
                self.state.trigger_bounce(true);
                self.state.say("正在唤回 QAQH 主窗口✦", 3);
                true
            }
            Err(err) => {
                self.state.say(format!("唤起主窗口失败：{err}"), 6);
                false
            }
        }
    }

    fn on_click(&mut self) {
        // 待审批/等待回答态下，单击桌宠直接跳回 Electron 主窗处理审批
        if self.state.effective_pose() == Pose::WaitingApproval && self.state.config.shell_exe.is_some() {
            self.wake_shell();
            return;
        }
        self.state.trigger_bounce(true);
        let idx = self.state.next_idx();
        let line = self
            .pack
            .pick_line(&self.pack.manifest.lines.click, idx, "星轨在线✦")
            .to_string();
        self.state.say(line, 5);
    }

    fn on_double_click(&mut self) {
        if self.state.config.shell_exe.is_some() {
            self.wake_shell();
            return;
        }
        self.state.mood = Mood::Happy;
        self.state.happy_until = Some(Instant::now() + Duration::from_secs(4));
        self.state.trigger_bounce(true);
        let idx = self.state.next_idx();
        let line = self
            .pack
            .pick_line(&self.pack.manifest.lines.double_click, idx, "活力全开✦")
            .to_string();
        self.state.say(line, 5);
    }

    fn on_wheel(&mut self, delta: i16) {
        let step = if delta > 0 { 0.1 } else { -0.1 };
        let next = (self.state.config.scale + step).clamp(0.6, 2.0);
        self.state.config.scale = (next * 10.0).round() / 10.0;
        self.state.config.save();
        self.sync_layout_and_present();
    }

    fn show_context_menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu();
            let pose_sub = CreatePopupMenu();
            let size_sub = CreatePopupMenu();

            append_item(menu, CMD_OPEN_SHELL, "打开 QAQH 主窗口", false);
            AppendMenuW(menu, MF_SEPARATOR as u32, 0, null());
            append_item(menu, CMD_REFRESH_BAL, "立即刷新余额", false);
            append_item(menu, CMD_TOGGLE_BAL, "显示余额徽章", self.state.config.show_balance);
            AppendMenuW(menu, MF_SEPARATOR as u32, 0, null());

            append_item(pose_sub, CMD_POSE_AUTO, "自动跟随 RingingV2", self.state.locked_pose.is_none());
            append_item(pose_sub, CMD_POSE_IDLE, "站立待机", self.state.locked_pose == Some(Pose::Idle));
            append_item(pose_sub, CMD_POSE_GAMING, "捧掌机摸鱼", self.state.locked_pose == Some(Pose::Gaming));
            append_item(pose_sub, CMD_POSE_WORKING, "认真写代码", self.state.locked_pose == Some(Pose::Working));
            append_item(pose_sub, CMD_POSE_DOZE, "闭眼打瞌睡", self.state.locked_pose == Some(Pose::Doze));
            append_submenu(menu, pose_sub, "姿态");

            let sc = (self.state.config.scale * 100.0).round() as i32;
            append_item(size_sub, CMD_SCALE_80, "80%", (sc - 80).abs() <= 5);
            append_item(size_sub, CMD_SCALE_100, "100%（默认）", (sc - 100).abs() <= 5);
            append_item(size_sub, CMD_SCALE_125, "125%", (sc - 125).abs() <= 5);
            append_item(size_sub, CMD_SCALE_150, "150%", (sc - 150).abs() <= 5);
            append_submenu(menu, size_sub, "大小");

            append_item(menu, CMD_TOGGLE_TOPMOST, "总在最前", self.state.config.always_on_top);
            append_item(menu, CMD_RESET_POS, "回到右下角", false);
            append_item(menu, CMD_RELOAD_PACK, "热重载皮肤包", false);
            AppendMenuW(menu, MF_SEPARATOR as u32, 0, null());
            append_item(menu, CMD_SHOW_STATUS, "查看连接与 MCP 端口", false);
            append_item(menu, CMD_QUIT, "退出桌宠", false);

            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY) as u32,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            ) as u32;
            DestroyMenu(menu);

            match cmd {
                CMD_OPEN_SHELL => {
                    self.wake_shell();
                }
                CMD_REFRESH_BAL => {
                    let _ = self.backend_tx.send(BackendCmd::RefreshBalance);
                    self.state.say("正在刷新账户余额…", 4);
                }
                CMD_TOGGLE_BAL => {
                    self.state.config.show_balance = !self.state.config.show_balance;
                    self.state.config.save();
                }
                CMD_POSE_AUTO => self.handle_event(PetEvent::SetPose { pose: None }),
                CMD_POSE_IDLE => self.handle_event(PetEvent::SetPose { pose: Some(Pose::Idle) }),
                CMD_POSE_GAMING => self.handle_event(PetEvent::SetPose { pose: Some(Pose::Gaming) }),
                CMD_POSE_WORKING => self.handle_event(PetEvent::SetPose { pose: Some(Pose::Working) }),
                CMD_POSE_DOZE => self.handle_event(PetEvent::SetPose { pose: Some(Pose::Doze) }),
                CMD_SCALE_80 => { self.state.config.scale = 0.8; self.state.config.save(); }
                CMD_SCALE_100 => { self.state.config.scale = 1.0; self.state.config.save(); }
                CMD_SCALE_125 => { self.state.config.scale = 1.25; self.state.config.save(); }
                CMD_SCALE_150 => { self.state.config.scale = 1.5; self.state.config.save(); }
                CMD_TOGGLE_TOPMOST => {
                    self.state.config.always_on_top = !self.state.config.always_on_top;
                    self.state.config.save();
                    self.apply_topmost();
                }
                CMD_RESET_POS => self.move_to_bottom_right(),
                CMD_RELOAD_PACK => {
                    self.pack = LoadedPack::load(&self.state.config.pack_id);
                    self.state.say(format!("皮肤包已重载：{}", self.pack.manifest.name), 5);
                }
                CMD_SHOW_STATUS => {
                    let st = if self.state.daemon_connected { "已连 daemon" } else { "daemon 离线" };
                    self.state.say(
                        format!("{} · MCP 127.0.0.1:{}/mcp", st, self.state.config.mcp_port),
                        8,
                    );
                }
                CMD_QUIT => {
                    DestroyWindow(self.hwnd);
                    return;
                }
                _ => {}
            }
            self.sync_layout_and_present();
        }
    }
}

pub fn run_window_loop(
    config: PetConfig,
    wake: WindowWake,
    public_status: Arc<RwLock<PublicStatus>>,
    backend_tx: mpsc::UnboundedSender<BackendCmd>,
) {
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name = wide("QAQHPetLayeredWindow");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS as u32,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW as *const u16),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let ex_style = (WS_EX_LAYERED | WS_EX_TOOLWINDOW
            | if config.always_on_top { WS_EX_TOPMOST } else { 0 }) as u32;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            wide("QAQ-Harness Pet").as_ptr(),
            WS_POPUP as u32,
            0,
            0,
            256,
            316,
            null_mut(),
            null_mut(),
            hinstance,
            null_mut(),
        );
        assert!(!hwnd.is_null(), "CreateWindowExW failed");

        let pack = LoadedPack::load(&config.pack_id);
        let state = PetState::new(config);
        let mut app = Box::new(WindowApp {
            hwnd,
            x: state.config.x.unwrap_or(0),
            y: state.config.y.unwrap_or(0),
            state,
            pack,
            renderer: PetRenderer::new(256, 316),
            surface: LayeredSurface::new(256, 316),
            wake: wake.clone(),
            public_status,
            backend_tx,
            current_timer_ms: 0,
            dragging: false,
            drag_moved: false,
            press_started: None,
            press_screen: (0, 0),
            drag_origin_win: (0, 0),
            pre_pick_pose: None,
        });

        if app.state.config.x.is_none() || app.state.config.y.is_none() {
            app.move_to_bottom_right();
        }
        app.sync_layout_and_present();

        let app_ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        wake.bind_hwnd(hwnd);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowApp;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowApp };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = unsafe { &mut *ptr };

    match msg {
        WM_PET_WAKE => {
            app.process_events();
            app.sync_layout_and_present();
            0
        }
        x if x == WM_TIMER as u32 => {
            app.process_events();
            app.state.tick_timers();
            app.sync_layout_and_present();
            0
        }
        x if x == WM_LBUTTONDOWN as u32 => {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
                SetCapture(hwnd);
            }
            app.dragging = true;
            app.drag_moved = false;
            app.press_started = Some(Instant::now());
            app.press_screen = (pt.x, pt.y);
            app.drag_origin_win = (app.x, app.y);
            0
        }
        x if x == WM_MOUSEMOVE as u32 => {
            if app.dragging {
                let mut pt = POINT { x: 0, y: 0 };
                unsafe { GetCursorPos(&mut pt) };
                let dx = pt.x - app.press_screen.0;
                let dy = pt.y - app.press_screen.1;
                if !app.drag_moved && (dx.abs() >= 5 || dy.abs() >= 5) {
                    app.drag_moved = true;
                    if app.state.pose == Pose::Idle {
                        app.pre_pick_pose = Some(app.state.pose);
                        app.state.pose = Pose::Picked;
                    }
                }
                if app.drag_moved {
                    app.x = app.drag_origin_win.0 + dx;
                    app.y = app.drag_origin_win.1 + dy;
                    app.sync_layout_and_present();
                }
            }
            0
        }
        x if x == WM_LBUTTONUP as u32 => {
            if app.dragging {
                app.dragging = false;
                unsafe { ReleaseCapture() };
                if let Some(prev) = app.pre_pick_pose.take() {
                    app.state.pose = prev;
                }
                let short = app
                    .press_started
                    .take()
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(220));
                if app.drag_moved {
                    app.persist_pos();
                } else if short {
                    app.on_click();
                }
                app.sync_layout_and_present();
            }
            0
        }
        x if x == WM_LBUTTONDBLCLK as u32 => {
            app.on_double_click();
            app.sync_layout_and_present();
            0
        }
        x if x == WM_MOUSEWHEEL as u32 => {
            let delta = ((wparam >> 16) & 0xffff) as i16;
            app.on_wheel(delta);
            0
        }
        x if x == WM_RBUTTONUP as u32 => {
            app.show_context_menu();
            0
        }
        x if x == WM_DESTROY as u32 => {
            unsafe {
                KillTimer(hwnd, TIMER_FRAME);
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn get_work_area() -> RECT {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA as u32, 0, &mut rc as *mut RECT as *mut c_void, 0);
    }
    rc
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn append_item(menu: windows_sys::Win32::windef::HMENU, id: u32, label: &str, checked: bool) {
    let flags = MF_STRING as u32 | if checked { MF_CHECKED as u32 } else { 0 };
    let text = wide(label);
    unsafe {
        AppendMenuW(menu, flags, id as usize, text.as_ptr());
    }
}

unsafe fn append_submenu(
    menu: windows_sys::Win32::windef::HMENU,
    sub: windows_sys::Win32::windef::HMENU,
    label: &str,
) {
    let text = wide(label);
    unsafe {
        AppendMenuW(menu, (MF_STRING | MF_POPUP) as u32, sub as usize, text.as_ptr());
    }
}
