//! 平台层反证：后端选择必须是确定性的 Fail-Closed（红→绿矩阵 #6）。

use super::*;

fn probe(wayland: Option<&str>, layer_shell: bool, x11: Option<&str>) -> EnvironmentProbe {
    EnvironmentProbe {
        wayland_display: wayland.map(str::to_string),
        has_layer_shell: layer_shell,
        x11_display: x11.map(str::to_string),
    }
}

/// 有 layer-shell 的 Wayland 必须首选主力后端。
#[test]
fn backend_selector_prefers_wayland_layer_shell() {
    let selected = select_backend(&probe(Some("wayland-1"), true, Some(":0"))).expect("可用后端");
    assert_eq!(selected, BackendKind::WaylandLayerShell);
}

/// 合成器没通告 zwlr_layer_shell_v1 时必须确定性降级到 X11。
#[test]
fn backend_selector_falls_back_from_missing_layer_shell_to_x11() {
    let selected = select_backend(&probe(Some("wayland-1"), false, Some(":0"))).expect("可用后端");
    assert_eq!(selected, BackendKind::X11);

    // GNOME/Wayland 常见形态：有 Wayland 会话但无 layer-shell，XWayland 兜底。
    let gnome = select_backend(&probe(Some("wayland-0"), false, Some(":1"))).expect("可用后端");
    assert_eq!(gnome, BackendKind::X11);

    // 纯 X11 会话。
    let x11_only = select_backend(&probe(None, false, Some(":0"))).expect("可用后端");
    assert_eq!(x11_only, BackendKind::X11);
}

/// 两者皆无时必须 Fail-Closed 报明确错误，绝不允许静默建普通窗口。
#[test]
fn backend_selector_fails_closed_when_nothing_available() {
    let error = select_backend(&probe(None, false, None)).expect_err("必须失败");
    assert!(matches!(error, BackendError::NoBackend));
    let message = error.to_string();
    assert!(
        message.contains("zwlr_layer_shell_v1"),
        "错误信息必须点名缺失能力: {message}"
    );
    assert!(
        message.contains("DISPLAY"),
        "错误信息必须点名 X11 兜底也缺失: {message}"
    );

    // 只有 WAYLAND_DISPLAY 但没有 layer-shell、也没有 X11：同样必须失败。
    assert!(select_backend(&probe(Some("wayland-1"), false, None)).is_err());
}
