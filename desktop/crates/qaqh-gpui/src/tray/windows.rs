//! Windows 系统托盘（`Shell_NotifyIconW` + `TrackPopupMenuEx`）与原生系统退出弹窗（`TaskDialogIndirect`）。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc;

use futures::channel::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TDF_ALLOW_DIALOG_CANCELLATION,
    TD_WARNING_ICON, TaskDialogIndirect,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICONDATAW, NOTIFYICONDATAW_0, NOTIFYICON_VERSION_4, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    HICON, IDCANCEL, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadImageW, MB_ICONWARNING,
    MB_SETFOREGROUND, MB_TOPMOST, MB_YESNOCANCEL, MF_SEPARATOR, MF_STRING, MSG, MessageBoxW,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage,
    WINDOW_STYLE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_USER,
    WNDCLASSEXW, WS_EX_TOOLWINDOW,
};
use windows_core::{HSTRING, PCWSTR};

use super::{
    APP_NAME, BTN_CANCEL, BTN_KEEP_BACKEND, BTN_STOP_ALL, DIALOG_BODY, DIALOG_HEADER,
    DIALOG_TITLE, ExitDecision, MENU_QUIT_LABEL, MENU_SHOW_LABEL, TrayCommand,
};

const WM_TRAY_CALLBACK: u32 = WM_USER + 0x401;
const WM_TRAY_SHUTDOWN: u32 = WM_USER + 0x402;
const TRAY_ICON_ID: u32 = 1;
const MENU_CMD_SHOW: usize = 1001;
const MENU_CMD_QUIT: usize = 1002;
const DIALOG_BTN_KEEP: i32 = 1001;
const DIALOG_BTN_STOP: i32 = 1002;
const NIN_KEYSELECT: u32 = 1025;
const IDYES_CODE: i32 = 6;
const IDNO_CODE: i32 = 7;

pub(super) struct WindowsTrayHandle {
    hwnd_raw: usize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for WindowsTrayHandle {
    fn drop(&mut self) {
        let hwnd = HWND(self.hwnd_raw as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_TRAY_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct TrayWindowState {
    sender: UnboundedSender<TrayCommand>,
    icon: HICON,
    taskbar_created_msg: u32,
}

fn to_wide_null(text: &str) -> Vec<u16> {
    OsStr::new(&text.replace('\0', " "))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub(super) fn start(sender: UnboundedSender<TrayCommand>) -> Option<WindowsTrayHandle> {
    let (ready_tx, ready_rx) = mpsc::channel::<Option<usize>>();
    let thread = std::thread::Builder::new()
        .name("qaqh-tray-win32".into())
        .spawn(move || run_tray_loop(sender, ready_tx))
        .ok()?;
    match ready_rx.recv() {
        Ok(Some(hwnd_raw)) => Some(WindowsTrayHandle {
            hwnd_raw,
            thread: Some(thread),
        }),
        _ => {
            let _ = thread.join();
            None
        }
    }
}

fn run_tray_loop(sender: UnboundedSender<TrayCommand>, ready_tx: mpsc::Sender<Option<usize>>) {
    unsafe {
        let Ok(hmodule) = GetModuleHandleW(None) else {
            let _ = ready_tx.send(None);
            return;
        };
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = to_wide_null("QAQHarnessTrayWindow");
        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wnd_class);

        let title = to_wide_null("QAQHarness Tray");
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        ) else {
            let _ = ready_tx.send(None);
            return;
        };

        let icon = load_app_icon(hinstance);
        let taskbar_msg_name = to_wide_null("TaskbarCreated");
        let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr()));
        let state = Box::new(TrayWindowState {
            sender,
            icon,
            taskbar_created_msg,
        });
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        if !add_tray_icon(hwnd, icon) {
            let _ = DestroyWindow(hwnd);
            let _ = Box::from_raw(state_ptr);
            if !icon.is_invalid() {
                let _ = DestroyIcon(icon);
            }
            let _ = ready_tx.send(None);
            return;
        }

        let _ = ready_tx.send(Some(hwnd.0 as usize));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let state = Box::from_raw(state_ptr);
        if !state.icon.is_invalid() {
            let _ = DestroyIcon(state.icon);
        }
    }
}

unsafe fn load_app_icon(hinstance: HINSTANCE) -> HICON {
    // app.rc 将 packaging/app.ico 嵌入资源 ID 1。
    let resource_id = PCWSTR(1usize as *const u16);
    if let Ok(handle) =
        unsafe { LoadImageW(Some(hinstance), resource_id, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED) }
    {
        return HICON(handle.0);
    }
    HICON(core::ptr::null_mut())
}

unsafe fn build_notify_icon_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | if icon.is_invalid() { Default::default() } else { NIF_ICON },
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..Default::default()
    };
    let tip = to_wide_null(APP_NAME);
    let len = tip.len().min(data.szTip.len());
    data.szTip[..len].copy_from_slice(&tip[..len]);
    data
}

unsafe fn add_tray_icon(hwnd: HWND, icon: HICON) -> bool {
    let data = unsafe { build_notify_icon_data(hwnd, icon) };
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
        return false;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
    true
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
}

unsafe fn show_context_menu(hwnd: HWND, sender: &UnboundedSender<TrayCommand>) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let show_label = to_wide_null(MENU_SHOW_LABEL);
    let quit_label = to_wide_null(MENU_QUIT_LABEL);
    let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_CMD_SHOW, PCWSTR(show_label.as_ptr())) };
    let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
    let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_CMD_QUIT, PCWSTR(quit_label.as_ptr())) };

    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let _ = unsafe { SetForegroundWindow(hwnd) };
    let cmd = unsafe {
        TrackPopupMenuEx(
            menu,
            (TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        )
    };
    let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
    let _ = unsafe { DestroyMenu(menu) };

    match cmd.0 as usize {
        MENU_CMD_SHOW => {
            let _ = sender.unbounded_send(TrayCommand::ShowWindow);
        }
        MENU_CMD_QUIT => {
            let _ = sender.unbounded_send(TrayCommand::QuitPrompt);
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayWindowState;
    if !state_ptr.is_null() {
        let state = unsafe { &*state_ptr };
        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            let _ = unsafe { add_tray_icon(hwnd, state.icon) };
            return LRESULT(0);
        }
        if msg == WM_TRAY_CALLBACK {
            let event = (lparam.0 as u32) & 0xFFFF;
            match event {
                // NOTIFYICON_VERSION_4 下单击左键会同时发送 WM_LBUTTONUP 和 NIN_SELECT；只监听 NIN_SELECT 避免连发两次 ShowWindow。
                WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT => {
                    let _ = state.sender.unbounded_send(TrayCommand::ShowWindow);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    unsafe { show_context_menu(hwnd, &state.sender) };
                }
                _ => {}
            }
            return LRESULT(0);
        }
    }
    match msg {
        WM_TRAY_SHUTDOWN => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) fn prompt_exit_choice() -> ExitDecision {
    let title = HSTRING::from(DIALOG_TITLE);
    let header = HSTRING::from(DIALOG_HEADER);
    let body = HSTRING::from(DIALOG_BODY);
    let keep_label = HSTRING::from(BTN_KEEP_BACKEND);
    let stop_label = HSTRING::from(BTN_STOP_ALL);
    let cancel_label = HSTRING::from(BTN_CANCEL);

    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: DIALOG_BTN_KEEP,
            pszButtonText: PCWSTR::from_raw(keep_label.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: DIALOG_BTN_STOP,
            pszButtonText: PCWSTR::from_raw(stop_label.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: IDCANCEL.0,
            pszButtonText: PCWSTR::from_raw(cancel_label.as_ptr()),
        },
    ];

    let config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: PCWSTR::from_raw(title.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_WARNING_ICON,
        },
        pszMainInstruction: PCWSTR::from_raw(header.as_ptr()),
        pszContent: PCWSTR::from_raw(body.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL.0,
        ..Default::default()
    };

    let mut clicked: i32 = IDCANCEL.0;
    let hr = unsafe { TaskDialogIndirect(&config, Some(&mut clicked), None, None) };
    if hr.is_ok() {
        return match clicked {
            DIALOG_BTN_KEEP => ExitDecision::KeepBackend,
            DIALOG_BTN_STOP => ExitDecision::StopAll,
            _ => ExitDecision::Cancel,
        };
    }

    // 极少数未启用 ComCtl32 v6 环境下回退到标准系统 MessageBoxW。
    let fallback_text = HSTRING::from(
        "请选择退出方式：\n\n「是」：保留后端（仅退出桌面界面）\n「否」：完全关闭 Harness（停止后台服务并退出）\n「取消」：继续运行",
    );
    let code = unsafe {
        MessageBoxW(
            None,
            PCWSTR::from_raw(fallback_text.as_ptr()),
            PCWSTR::from_raw(title.as_ptr()),
            MB_YESNOCANCEL | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    match code.0 {
        IDYES_CODE => ExitDecision::KeepBackend,
        IDNO_CODE => ExitDecision::StopAll,
        _ => ExitDecision::Cancel,
    }
}
