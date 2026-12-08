//! 命中区与拖动反证（纯函数，无窗口系统依赖）。

use super::*;

fn canvas(width: u32, height: u32) -> Vec<u8> {
    vec![0u8; width as usize * height as usize * 4]
}

fn paint(pixels: &mut [u8], width: u32, x: i32, y: i32, w: u32, h: u32) {
    for row in y..y + h as i32 {
        for col in x..x + w as i32 {
            let index = (row as usize * width as usize + col as usize) * 4;
            pixels[index + 3] = 255;
        }
    }
}

/// 全透明画布必须产出空命中区（否则四角会挡住背后窗口的点击）。
#[test]
fn transparent_canvas_yields_no_rects() {
    let pixels = canvas(64, 64);
    assert!(extract_input_rects(&pixels, 64, 64, CELL, ALPHA_THRESHOLD, MAX_RECTS).is_empty());
    // 长度不符必须返回空集而不是越界猜读。
    assert!(
        extract_input_rects(&pixels[..10], 64, 64, CELL, ALPHA_THRESHOLD, MAX_RECTS).is_empty()
    );
}

/// 一个实心方块必须合并成单个矩形，而不是 64 个碎片。
#[test]
fn hit_region_merges_solid_block_into_single_rect() {
    let (width, height) = (64u32, 64u32);
    let mut pixels = canvas(width, height);
    paint(&mut pixels, width, 16, 24, 32, 16);
    let rects = extract_input_rects(&pixels, width, height, CELL, ALPHA_THRESHOLD, MAX_RECTS);
    assert_eq!(rects.len(), 1, "实心块必须合并为单矩形: {rects:?}");
    assert_eq!(rects[0], InputRect { x: 16, y: 24, w: 32, h: 16 });
}

/// 碎片化图案必须被有界合并（整流器不接受上千个 wl_region 矩形）。
#[test]
fn hit_region_rect_count_is_bounded() {
    let (width, height) = (128u32, 128u32);
    let mut pixels = canvas(width, height);
    for cell_y in 0..16 {
        for cell_x in 0..16 {
            if (cell_x + cell_y) % 2 == 0 {
                paint(&mut pixels, width, cell_x * 8, cell_y * 8, 8, 8);
            }
        }
    }
    let rects = extract_input_rects(&pixels, width, height, CELL, ALPHA_THRESHOLD, 8);
    assert!(!rects.is_empty(), "棋盘格必须仍有命中区");
    assert!(rects.len() <= 8, "矩形数量必须被压到上限内: {}", rects.len());
}

/// 反证矩阵 #4：Wayland 局部坐标增量模型，同向拖动单调收敛且绝不越界。
#[test]
fn wayland_drag_delta_clamps_to_output_without_oscillation() {
    let (win_w, win_h) = (300u32, 380u32);
    let (out_w, out_h) = (1920u32, 1080u32);
    let origin = (800, 400);
    let grab = (120.0, 300.0);
    let mut drag = DragState::begin(DragFrame::SurfaceLocal, grab, origin);

    // 阈值内的抖动不得移动窗口（单击容差）。
    let jitter = drag.update((122.0, 301.0), win_w, win_h, out_w, out_h);
    assert_eq!(jitter, origin);
    assert!(!drag.moved());

    // 连续同向增量：每一步都等于"上一原点 + 本步增量"，且严格单调。
    let mut last_x = origin.0;
    for step in 1..=20 {
        let local = (grab.0 + 9.0, grab.1 + 4.0);
        let (x, y) = drag.update(local, win_w, win_h, out_w, out_h);
        assert!(x >= last_x, "同向拖动必须单调不回头: {x} < {last_x}");
        assert_eq!(x, last_x + 9);
        assert_eq!(y, origin.1 + 4 * step);
        last_x = x;
    }
    assert!(drag.moved());

    // 表面移动后局部坐标回落到抓取点：不得再产生位移（否则会剧烈震荡）。
    let settled = drag.update(grab, win_w, win_h, out_w, out_h);
    assert_eq!(settled, (last_x, origin.1 + 80), "回落必须原地不动");
    let repeat = drag.update(grab, win_w, win_h, out_w, out_h);
    assert_eq!(settled, repeat, "同一坐标必须幂等");

    // 甩出屏幕必须钳制在 [0, out - win]。
    let flung = drag.update((grab.0 + 99_999.0, grab.1 + 99_999.0), win_w, win_h, out_w, out_h);
    assert_eq!(flung, (out_w as i32 - win_w as i32, out_h as i32 - win_h as i32));
    let back = drag.update((grab.0 - 99_999.0, grab.1 - 99_999.0), win_w, win_h, out_w, out_h);
    assert_eq!(back, (0, 0));
}

/// X11 根坐标绝对模型：窗口移动不影响根坐标，因此必须幂等、不漂移。
#[test]
fn x11_drag_uses_root_coordinates_idempotently() {
    let (win_w, win_h) = (300u32, 380u32);
    let (out_w, out_h) = (1920u32, 1080u32);
    let press_origin = (500, 300);
    let grab_root = (640.0, 600.0);
    let mut drag = DragState::begin(DragFrame::Root, grab_root, press_origin);

    let first = drag.update((700.0, 700.0), win_w, win_h, out_w, out_h);
    assert_eq!(first, (560, 400));
    // 同一个根坐标重复上报必须完全一致（绝对模型天然幂等）。
    let again = drag.update((700.0, 700.0), win_w, win_h, out_w, out_h);
    assert_eq!(first, again);

    // 回到按下点必须回到按下原点。
    let home = drag.update(grab_root, win_w, win_h, out_w, out_h);
    assert_eq!(home, press_origin);
}

/// 默认落位必须贴右下角且不越过输出边界。
#[test]
fn default_corner_sits_bottom_right_with_margin() {
    let corner = default_corner(300, 380, 1920, 1080, 48);
    assert_eq!(corner, (1920 - 300 - 48, 1080 - 380 - 48));
    let clamped = clamp_pos(50_000, 50_000, 300, 380, 1920, 1080);
    assert_eq!(clamped, (1920 - 300, 1080 - 380));
    // 窗口比输出还大时贴左上，不产生负坐标。
    assert_eq!(clamp_pos(10, 10, 3000, 4000, 1920, 1080), (0, 0));
}
