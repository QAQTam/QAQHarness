//! 渲染层无头反证：透明角 alpha 严格为 0、命中区排除透明区且有界、逻辑/物理尺度不漂移。

use std::time::Instant;

use super::*;
use crate::config::{PetConfig, PetLayer};
use crate::hit_region::{InputRect, MAX_RECTS};
use crate::menu::{MENU_ROW_H, Menu};

fn loaded_state() -> PetState {
    let config = PetConfig {
        scale: 1.0,
        layer: PetLayer::Top,
        ..PetConfig::default()
    };
    PetState::new(config, Instant::now())
}

fn alpha_at(pixels: &[u8], width: u32, x: u32, y: u32) -> u8 {
    pixels[(y as usize * width as usize + x as usize) * 4 + 3]
}

/// 四角必须绝对透明：桌面透明区依赖它，任何一个角不透明都会出现黑框。
#[test]
fn render_full_frame_keeps_transparent_corners() {
    let pack = LoadedPack::load("default");
    let mut renderer = PetRenderer::new();
    let mut state = loaded_state();
    let layout = renderer.render(&mut state, &pack, 1.0);

    let width = renderer.pixmap().width();
    let height = renderer.pixmap().height();
    assert_eq!((width, height), (WINDOW_W as u32, WINDOW_H as u32));

    let mut bgra = vec![0u8; (width * height * 4) as usize];
    renderer.blit_bgra(&mut bgra);
    for (cx, cy) in [
        (0u32, 0u32),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
        (0, height / 2),
        (width - 1, height / 2),
    ] {
        assert_eq!(
            alpha_at(&bgra, width, cx, cy),
            0,
            "角点 ({cx},{cy}) 必须全透明"
        );
    }

    // 宠物本体区域必须有可见像素（否则等于什么都没画）。
    let (px, py, pw, ph) = layout.pet;
    let center_x = (px + pw * 0.5) as u32;
    let center_y = (py + ph * 0.5) as u32;
    assert!(
        alpha_at(&bgra, width, center_x, center_y) > 0,
        "宠物中心必须不透明"
    );
    assert!(px >= 0.0 && py >= 0.0);
    assert!(px + pw <= WINDOW_W + 0.5 && py + ph <= WINDOW_H + 0.5);
}

/// 反证矩阵 #3：命中区不含四角透明区，且矩形数量有界。
#[test]
fn hit_region_excludes_transparent_corners_and_merges_rects() {
    let pack = LoadedPack::load("default");
    let mut renderer = PetRenderer::new();
    let mut state = loaded_state();
    renderer.render(&mut state, &pack, 1.0);
    let rects = renderer.input_rects(1.0, crate::hit_region::CELL, MAX_RECTS);
    assert!(!rects.is_empty(), "宠物必须可点击");
    assert!(
        rects.len() <= MAX_RECTS,
        "矩形数量必须有界: {}",
        rects.len()
    );

    let corner = |x: i32, y: i32| InputRect { x, y, w: 8, h: 8 };
    let corners = [
        corner(0, 0),
        corner(WINDOW_W as i32 - 8, 0),
        corner(0, WINDOW_H as i32 - 8),
        corner(WINDOW_W as i32 - 8, WINDOW_H as i32 - 8),
    ];
    for rect in &rects {
        assert!(rect.x >= 0 && rect.y >= 0, "命中矩形必须非负: {rect:?}");
        assert!(
            rect.x + rect.w <= WINDOW_W as i32 && rect.y + rect.h <= WINDOW_H as i32,
            "命中矩形不得越出窗口: {rect:?}"
        );
        for c in corners {
            let overlap_x = (rect.x + rect.w).min(c.x + c.w) - rect.x.max(c.x);
            let overlap_y = (rect.y + rect.h).min(c.y + c.h) - rect.y.max(c.y);
            assert!(
                overlap_x <= 0 || overlap_y <= 0,
                "命中矩形 {rect:?} 侵入了透明角 {c:?}"
            );
        }
    }
}

/// 菜单展开后必须把菜单区域并入命中集（否则点不到菜单项）。
#[test]
fn render_with_menu_open_adds_menu_hit_area() {
    let pack = LoadedPack::load("default");
    let mut renderer = PetRenderer::new();
    let mut state = loaded_state();
    let mut menu = Menu::build(&state.config, None);
    menu.anchor = (40.0, 40.0);
    state.menu = Some(menu);
    renderer.render(&mut state, &pack, 1.0);

    let frame = state
        .menu
        .as_ref()
        .and_then(|menu| menu.frame)
        .expect("菜单已排版");
    let rects = renderer.input_rects(1.0, crate::hit_region::CELL, MAX_RECTS);
    let (mx, my) = (frame.0 + frame.2 * 0.5, frame.1 + MENU_ROW_H * 0.5);
    let covered = rects.iter().any(|rect| {
        mx >= rect.x as f32
            && mx < (rect.x + rect.w) as f32
            && my >= rect.y as f32
            && my < (rect.y + rect.h) as f32
    });
    assert!(covered, "菜单中心必须被命中区覆盖: {rects:?}");
}

/// 物理缩放只改分辨率，不改逻辑布局（点击位置与视觉必须一致）。
#[test]
fn render_at_fractional_scale_keeps_logical_layout() {
    let pack = LoadedPack::load("default");
    let mut renderer = PetRenderer::new();
    let mut state_a = loaded_state();
    let layout_1x = renderer.render(&mut state_a, &pack, 1.0);
    let mut state_b = loaded_state();
    let layout_150 = renderer.render(&mut state_b, &pack, 1.5);

    assert_eq!(
        (renderer.pixmap().width(), renderer.pixmap().height()),
        (450, 570),
        "1.5 倍缩放必须渲染成物理 450x570"
    );
    let diff = |a: f32, b: f32| (a - b).abs();
    assert!(diff(layout_1x.pet.0, layout_150.pet.0) < 0.5, "x 不得漂移");
    assert!(diff(layout_1x.pet.1, layout_150.pet.1) < 1.0, "y 不得漂移");
    assert!(diff(layout_1x.pet.2, layout_150.pet.2) < 0.5, "宽不得漂移");

    // 缩放后命中区仍然是逻辑像素尺度，不得越出逻辑窗口。
    let rects = renderer.input_rects(1.5, crate::hit_region::CELL, MAX_RECTS);
    assert!(!rects.is_empty());
    for rect in &rects {
        assert!(
            rect.x + rect.w <= WINDOW_W as i32 + 1,
            "命中区越界: {rect:?}"
        );
        assert!(
            rect.y + rect.h <= WINDOW_H as i32 + 1,
            "命中区越界: {rect:?}"
        );
    }
}

/// BGRA 输出必须与画布 RGB 通道互换、alpha 原样（Wayland/wl_shm 与 DIB 共用）。
#[test]
fn blit_bgra_swaps_channels_and_keeps_alpha() {
    let pack = LoadedPack::load("default");
    let mut renderer = PetRenderer::new();
    let mut state = loaded_state();
    renderer.render(&mut state, &pack, 1.0);
    let width = renderer.pixmap().width();
    let height = renderer.pixmap().height();
    let src = renderer.pixmap().data().to_vec();
    let mut bgra = vec![0u8; src.len()];
    renderer.blit_bgra(&mut bgra);
    assert_eq!(bgra.len(), (width * height * 4) as usize);
    for (rgba, out) in src.chunks_exact(4).zip(bgra.chunks_exact(4)) {
        assert_eq!(out[0], rgba[2], "B 通道必须来自 R");
        assert_eq!(out[1], rgba[1], "G 通道原样");
        assert_eq!(out[2], rgba[0], "R 通道必须来自 B");
        assert_eq!(out[3], rgba[3], "alpha 原样");
    }
}

/// 空皮肤包必须回退到内置矢量形象，绝不渲染成空白窗。
#[test]
fn render_falls_back_to_vector_mascot_without_sprites() {
    let empty_pack = LoadedPack {
        manifest: crate::pack::PackManifest::default(),
        sprites: std::collections::HashMap::new(),
    };
    let mut renderer = PetRenderer::new();
    let mut state = loaded_state();
    state.bubble = None;
    renderer.render(&mut state, &empty_pack, 1.0);
    let width = renderer.pixmap().width();
    let mut bgra = vec![0u8; (width * renderer.pixmap().height() * 4) as usize];
    renderer.blit_bgra(&mut bgra);
    let opaque = bgra.chunks_exact(4).filter(|px| px[3] > 0).count();
    assert!(opaque > 1000, "内置形象必须画出可见像素: {opaque}");
}
