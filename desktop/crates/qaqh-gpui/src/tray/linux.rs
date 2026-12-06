//! Linux 系统托盘（D-Bus StatusNotifierItem + com.canonical.dbusmenu）与原生系统退出弹窗。

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::channel::mpsc::UnboundedSender;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};

use super::{
    APP_NAME, BTN_CANCEL, BTN_KEEP_BACKEND, BTN_STOP_ALL, DIALOG_BODY, DIALOG_HEADER,
    DIALOG_TITLE, ExitDecision, MENU_QUIT_LABEL, MENU_SHOW_LABEL, TrayCommand,
};

const APP_ICO: &[u8] = include_bytes!("../../../../packaging/app.ico");
const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

const MENU_ID_SHOW: i32 = 1;
const MENU_ID_SEPARATOR: i32 = 2;
const MENU_ID_QUIT: i32 = 3;

pub(super) struct LinuxTrayHandle {
    stop: Arc<AtomicBool>,
    connection: Option<Connection>,
}

impl Drop for LinuxTrayHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(connection) = self.connection.take() {
            let _ = connection.close();
        }
    }
}

type SniPixmap = (i32, i32, Vec<u8>);
type SniToolTip = (String, Vec<SniPixmap>, String, String);

struct StatusNotifierItem {
    sender: UnboundedSender<TrayCommand>,
    icon_pixmap: Vec<SniPixmap>,
    menu_path: OwnedObjectPath,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "qaqh-gpui"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        APP_NAME
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        self.icon_pixmap.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> SniToolTip {
        (String::new(), Vec::new(), APP_NAME.to_owned(), String::new())
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        self.menu_path.clone()
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.sender.unbounded_send(TrayCommand::ShowWindow);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.sender.unbounded_send(TrayCommand::ShowWindow);
    }

    // 右键菜单由 `Menu` 属性指向的 dbusmenu 提供（KDE Plasma / Waybar 都走这条），
    // 宿主不需要我们再弹一个自绘窗口；`ContextMenu` 按规范留空即可。
    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_title(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_icon(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_attention_icon(emitter: &zbus::object_server::SignalEmitter<'_>)
    -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_overlay_icon(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        status: &str,
    ) -> zbus::Result<()>;
}

struct DbusMenu {
    sender: UnboundedSender<TrayCommand>,
}

type RawMenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn owned_str(s: &str) -> OwnedValue {
    OwnedValue::try_from(Value::from(s)).expect("string Value -> OwnedValue")
}

fn owned_bool(b: bool) -> OwnedValue {
    OwnedValue::from(b)
}

fn filter_props(
    props: HashMap<String, OwnedValue>,
    requested: &[String],
) -> HashMap<String, OwnedValue> {
    if requested.is_empty() {
        return props;
    }
    props
        .into_iter()
        .filter(|(key, _)| requested.iter().any(|req| req == key))
        .collect()
}

fn menu_item_props(id: i32, requested: &[String]) -> Option<HashMap<String, OwnedValue>> {
    let mut props = HashMap::new();
    match id {
        0 => {
            props.insert("children-display".to_owned(), owned_str("submenu"));
        }
        MENU_ID_SHOW => {
            props.insert("label".to_owned(), owned_str(MENU_SHOW_LABEL));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_SEPARATOR => {
            props.insert("type".to_owned(), owned_str("separator"));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        MENU_ID_QUIT => {
            props.insert("label".to_owned(), owned_str(MENU_QUIT_LABEL));
            props.insert("enabled".to_owned(), owned_bool(true));
            props.insert("visible".to_owned(), owned_bool(true));
        }
        _ => return None,
    }
    Some(filter_props(props, requested))
}

fn encode_menu_child(id: i32, requested: &[String]) -> zbus::fdo::Result<OwnedValue> {
    let props = menu_item_props(id, requested)
        .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown menu item id {id}")))?;
    let structure = StructureBuilder::new()
        .add_field(id)
        .add_field(props)
        .add_field(Vec::<Value<'static>>::new())
        .build()
        .map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
    OwnedValue::try_from(Value::from(structure))
        .map_err(|err| zbus::fdo::Error::Failed(err.to_string()))
}

fn build_menu_layout(
    parent_id: i32,
    recursion_depth: i32,
    property_names: &[String],
) -> zbus::fdo::Result<RawMenuItem> {
    let props = menu_item_props(parent_id, property_names)
        .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown menu item id {parent_id}")))?;
    let children = if parent_id == 0 && recursion_depth != 0 {
        vec![
            encode_menu_child(MENU_ID_SHOW, property_names)?,
            encode_menu_child(MENU_ID_SEPARATOR, property_names)?,
            encode_menu_child(MENU_ID_QUIT, property_names)?,
        ]
    } else {
        Vec::new()
    };
    Ok((parent_id, props, children))
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, RawMenuItem)> {
        let layout = build_menu_layout(parent_id, recursion_depth, &property_names)?;
        Ok((1, layout))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        ids.into_iter()
            .filter_map(|id| menu_item_props(id, &property_names).map(|props| (id, props)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let mut props = menu_item_props(id, std::slice::from_ref(&name))
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown menu item id {id}")))?;
        props
            .remove(&name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown property {name}")))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked" {
            match id {
                MENU_ID_SHOW => {
                    let _ = self.sender.unbounded_send(TrayCommand::ShowWindow);
                }
                MENU_ID_QUIT => {
                    let _ = self.sender.unbounded_send(TrayCommand::QuitPrompt);
                }
                _ => {}
            }
        }
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, data, timestamp) in events {
            self.event(id, event_id, data, timestamp);
        }
        Vec::new()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }
}

pub(super) fn start(sender: UnboundedSender<TrayCommand>) -> Option<LinuxTrayHandle> {
    if !has_linux_display() {
        return None;
    }
    let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let menu_path = OwnedObjectPath::try_from(MENU_PATH).expect("static menu object path");
    let item = StatusNotifierItem {
        sender: sender.clone(),
        icon_pixmap: decode_ico_to_argb32(APP_ICO),
        menu_path,
    };
    let menu = DbusMenu { sender };

    let connection = match zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name(bus_name.as_str()))
        .and_then(|b| b.serve_at(SNI_PATH, item))
        .and_then(|b| b.serve_at(MENU_PATH, menu))
        .and_then(|b| b.build())
    {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("[qaqh-gpui] tray: failed to publish StatusNotifierItem on D-Bus: {error}");
            return None;
        }
    };

    register_with_watcher(&connection, &bus_name);

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread_conn = connection.clone();
    let _ = std::thread::Builder::new()
        .name("qaqh-tray-dbus".into())
        .spawn(move || watch_status_notifier_watcher(thread_conn, bus_name, thread_stop));

    Some(LinuxTrayHandle {
        stop,
        connection: Some(connection),
    })
}

fn register_with_watcher(connection: &Connection, bus_name: &str) {
    let Ok(proxy) = zbus::blocking::Proxy::new(
        connection,
        WATCHER_SERVICE,
        WATCHER_PATH,
        WATCHER_IFACE,
    ) else {
        return;
    };
    if let Err(error) = proxy.call::<_, _, ()>("RegisterStatusNotifierItem", &(bus_name,)) {
        eprintln!("[qaqh-gpui] tray: StatusNotifierWatcher registration deferred: {error}");
    }
}

fn watch_status_notifier_watcher(
    connection: Connection,
    bus_name: String,
    stop: Arc<AtomicBool>,
) {
    let Ok(dbus_proxy) = zbus::blocking::fdo::DBusProxy::new(&connection) else {
        return;
    };
    let Ok(signals) = dbus_proxy.receive_name_owner_changed_with_args(&[(0, WATCHER_SERVICE)]) else {
        return;
    };
    for signal in signals {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Ok(args) = signal.args()
            && args.new_owner().is_some()
        {
            register_with_watcher(&connection, &bus_name);
        }
    }
}

/// 从 `app.ico` 内嵌 PNG 帧提取 SNI 所需的 big-endian ARGB32 像素图。
fn decode_ico_to_argb32(ico: &[u8]) -> Vec<(i32, i32, Vec<u8>)> {
    if ico.len() < 6 {
        return Vec::new();
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if reserved != 0 || kind != 1 || ico.len() < 6 + count * 16 {
        return Vec::new();
    }

    let mut frames = Vec::new();
    for idx in 0..count {
        let entry = &ico[6 + idx * 16..6 + (idx + 1) * 16];
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let Some(slice) = ico.get(offset..offset.saturating_add(size)) else {
            continue;
        };
        if !slice.starts_with(b"\x89PNG\r\n\x1a\n") {
            continue;
        }
        let Some((w, h, argb)) = decode_png_to_argb32(slice) else {
            continue;
        };
        if w <= 64 && h <= 64 {
            frames.push((w, h, argb));
        }
    }
    frames
}

fn decode_png_to_argb32(png_bytes: &[u8]) -> Option<(i32, i32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND
            | png::Transformations::STRIP_16
            | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut rgba = vec![0u8; buf_size];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let byte_len = info.buffer_size();
    let rgba = &rgba[..byte_len];
    let (pixels, _) = rgba.as_chunks::<4>();
    let mut argb = Vec::with_capacity(byte_len);
    for px in pixels {
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    let width = i32::try_from(info.width).ok()?;
    let height = i32::try_from(info.height).ok()?;
    Some((width, height, argb))
}

fn has_linux_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogBackend {
    Kdialog,
    Zenity,
    Yad,
}

pub(super) fn prompt_exit_choice() -> ExitDecision {
    if !has_linux_display() {
        return ExitDecision::Cancel;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut launched = false;
    for backend in dialog_order(&desktop) {
        match run_dialog_backend(backend) {
            Ok(Some(decision)) => return decision,
            // 组件在、但自己报告打不开显示/不认参数:换下一个后端。
            Ok(None) => launched = true,
            Err(error) => eprintln!(
                "[qaqh-gpui] tray: cannot launch {}: {error}",
                backend_program(backend)
            ),
        }
    }
    if launched {
        ExitDecision::Cancel
    } else {
        // 三件套全缺:这不是"用户取消",静默返回会让托盘「退出」变成点了没反应。
        eprintln!(
            "[qaqh-gpui] tray: no native dialog helper (kdialog/zenity/yad) found; \
             install one to use the tray quit prompt"
        );
        ExitDecision::DialogUnavailable
    }
}

fn dialog_order(desktop: &str) -> [DialogBackend; 3] {
    if desktop.to_ascii_lowercase().contains("kde") {
        [DialogBackend::Kdialog, DialogBackend::Zenity, DialogBackend::Yad]
    } else {
        [DialogBackend::Zenity, DialogBackend::Kdialog, DialogBackend::Yad]
    }
}

fn backend_program(backend: DialogBackend) -> &'static str {
    match backend {
        DialogBackend::Kdialog => "kdialog",
        DialogBackend::Zenity => "zenity",
        DialogBackend::Yad => "yad",
    }
}

fn dialog_args(backend: DialogBackend) -> (&'static str, Vec<String>) {
    let body = format!("{DIALOG_HEADER}\n\n{DIALOG_BODY}");
    match backend {
        DialogBackend::Kdialog => (
            "kdialog",
            vec![
                "--title".into(),
                DIALOG_TITLE.into(),
                "--warningyesnocancel".into(),
                body,
                "--yes-label".into(),
                BTN_KEEP_BACKEND.into(),
                "--no-label".into(),
                BTN_STOP_ALL.into(),
                "--cancel-label".into(),
                BTN_CANCEL.into(),
            ],
        ),
        DialogBackend::Zenity => (
            "zenity",
            vec![
                "--question".into(),
                "--no-markup".into(),
                "--title".into(),
                DIALOG_TITLE.into(),
                "--text".into(),
                body,
                "--ok-label".into(),
                BTN_KEEP_BACKEND.into(),
                "--cancel-label".into(),
                BTN_CANCEL.into(),
                "--extra-button".into(),
                BTN_STOP_ALL.into(),
                "--width=440".into(),
            ],
        ),
        DialogBackend::Yad => (
            "yad",
            vec![
                "--question".into(),
                "--title".into(),
                DIALOG_TITLE.into(),
                "--text".into(),
                body,
                "--button".into(),
                format!("{BTN_KEEP_BACKEND}:10"),
                "--button".into(),
                format!("{BTN_STOP_ALL}:11"),
                "--button".into(),
                format!("{BTN_CANCEL}:12"),
                "--width=440".into(),
            ],
        ),
    }
}

fn run_dialog_backend(backend: DialogBackend) -> std::io::Result<Option<ExitDecision>> {
    let (program, args) = dialog_args(backend);
    let output = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(parse_dialog_outcome(
        backend,
        output.status.code(),
        &stdout,
        &stderr,
    ))
}

fn is_launch_failure(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("cannot open display")
        || lower.contains("can't open display")
        || lower.contains("cannot connect to")
        || lower.contains("could not connect to")
        || lower.contains("failed to open display")
        || lower.contains("no display")
        || lower.contains("unknown option")
        || lower.contains("unrecognized option")
}

fn parse_dialog_outcome(
    backend: DialogBackend,
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Option<ExitDecision> {
    if is_launch_failure(stderr) {
        return None;
    }
    match backend {
        DialogBackend::Kdialog => match exit_code {
            Some(0) => Some(ExitDecision::KeepBackend),
            Some(1) => Some(ExitDecision::StopAll),
            Some(2) | Some(255) | None => Some(ExitDecision::Cancel),
            Some(_) => Some(ExitDecision::Cancel),
        },
        DialogBackend::Zenity => match exit_code {
            Some(0) => Some(ExitDecision::KeepBackend),
            Some(1) if stdout.trim() == BTN_STOP_ALL => Some(ExitDecision::StopAll),
            Some(_) | None => Some(ExitDecision::Cancel),
        },
        DialogBackend::Yad => match exit_code {
            Some(10) => Some(ExitDecision::KeepBackend),
            Some(11) => Some(ExitDecision::StopAll),
            Some(_) | None => Some(ExitDecision::Cancel),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ico_decodes_into_nonempty_sni_argb32_frames() {
        let frames = decode_ico_to_argb32(APP_ICO);
        assert!(!frames.is_empty(), "app.ico 必须包含可解码的 PNG 图标帧");
        for (w, h, bytes) in frames {
            assert!(w > 0 && h > 0 && w <= 64 && h <= 64);
            assert_eq!(bytes.len(), (w as usize) * (h as usize) * 4);
        }
    }

    #[test]
    fn dbus_menu_layout_exposes_show_and_quit_items() {
        let layout = build_menu_layout(0, -1, &[]).expect("root menu layout");
        assert_eq!(layout.0, 0);
        assert_eq!(layout.2.len(), 3);
    }

    #[test]
    fn dialog_order_prefers_kdialog_on_kde_and_zenity_elsewhere() {
        assert_eq!(dialog_order("KDE")[0], DialogBackend::Kdialog);
        assert_eq!(dialog_order("ubuntu:GNOME")[0], DialogBackend::Zenity);
    }

    #[test]
    fn parse_dialog_outcome_maps_all_three_choices_and_launch_failures() {
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Kdialog, Some(0), "", ""),
            Some(ExitDecision::KeepBackend)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Kdialog, Some(1), "", ""),
            Some(ExitDecision::StopAll)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Kdialog, Some(2), "", ""),
            Some(ExitDecision::Cancel)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Zenity, Some(0), "", ""),
            Some(ExitDecision::KeepBackend)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Zenity, Some(1), "完全关闭 Harness\n", ""),
            Some(ExitDecision::StopAll)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Zenity, Some(1), "", ""),
            Some(ExitDecision::Cancel)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Yad, Some(10), "", ""),
            Some(ExitDecision::KeepBackend)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Yad, Some(11), "", ""),
            Some(ExitDecision::StopAll)
        );
        assert_eq!(
            parse_dialog_outcome(DialogBackend::Yad, Some(252), "", ""),
            Some(ExitDecision::Cancel)
        );
        assert_eq!(
            parse_dialog_outcome(
                DialogBackend::Zenity,
                Some(1),
                "",
                "Gtk-WARNING **: cannot open display: :0"
            ),
            None
        );
    }
}
