//! 内置矢量形象与轻特效（纯 tiny-skia 路径，无 GPU、无外部资源）。
//!
//! 所有坐标均由调用方按物理像素算好传入，本模块只负责“画得像”，不碰布局。

use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

use crate::state::{Mood, Pose};

/// 按目标框等比缩放贴图（底部对齐，保持立绘比例不拉伸）。
pub fn draw_scaled_sprite(
    pixmap: &mut Pixmap,
    sprite: &Pixmap,
    x: f32,
    y: f32,
    target_w: f32,
    target_h: f32,
) {
    let sx = target_w / sprite.width() as f32;
    let sy = target_h / sprite.height() as f32;
    let scale = sx.min(sy);
    let draw_w = sprite.width() as f32 * scale;
    let draw_h = sprite.height() as f32 * scale;
    let origin_x = x + (target_w - draw_w) * 0.5;
    let origin_y = y + (target_h - draw_h);
    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: tiny_skia::BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    pixmap.draw_pixmap(
        0,
        0,
        sprite.as_ref(),
        &paint,
        Transform::from_scale(scale, scale).post_translate(origin_x, origin_y),
        None,
    );
}

/// 内置双子星形象（皮肤包缺图时的兜底，永远可用）。
#[allow(clippy::too_many_arguments)]
pub fn draw_star_mascot(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    pose: Pose,
    mood: Mood,
    blinking: bool,
    t: f32,
) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.54;
    let r = w.min(h) * 0.42;

    // 落地阴影。
    if let Some(shadow_rect) = Rect::from_xywh(cx - r * 0.65, y + h * 0.88, r * 1.3, r * 0.2)
        && let Some(shadow) = PathBuilder::from_oval(shadow_rect)
    {
        let mut paint = Paint::default();
        paint.set_color_rgba8(18, 22, 48, 68);
        paint.anti_alias = true;
        pixmap.fill_path(
            &shadow,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // 绕飞的小星（干活时转得更快）。
    let orbit = t * if pose == Pose::Working { 4.2 } else { 1.6 };
    let sat_x = cx + orbit.cos() * r * 0.92;
    let sat_y = cy - r * 0.45 + orbit.sin() * r * 0.22;
    if let Some(mini_star) = four_point_star(sat_x, sat_y, r * 0.24) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(152, 232, 255, 240);
        paint.anti_alias = true;
        pixmap.fill_path(
            &mini_star,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // 主体四角星 + 渐变 + 描边。
    if let Some(star) = four_point_star(cx, cy, r) {
        let mut body = Paint::default();
        body.anti_alias = true;
        body.shader = LinearGradient::new(
            Point::from_xy(cx - r * 0.6, cy - r * 0.8),
            Point::from_xy(cx + r * 0.6, cy + r * 0.8),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(122, 220, 255, 255)),
                GradientStop::new(0.55, Color::from_rgba8(118, 134, 255, 255)),
                GradientStop::new(1.0, Color::from_rgba8(156, 108, 244, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .expect("线性渐变参数恒定合法");
        pixmap.fill_path(&star, &body, FillRule::Winding, Transform::identity(), None);

        let mut outline = Paint::default();
        outline.set_color_rgba8(32, 36, 86, 230);
        outline.anti_alias = true;
        pixmap.stroke_path(
            &star,
            &outline,
            &Stroke {
                width: (r * 0.055).max(1.8),
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    // 眼睛。
    let eye_y = cy - r * 0.06;
    let eye_dx = r * 0.22;
    let mut dark = Paint::default();
    dark.set_color_rgba8(24, 28, 62, 255);
    dark.anti_alias = true;
    for side in [-1.0f32, 1.0] {
        let ex = cx + side * eye_dx;
        if blinking || pose == Pose::Doze || mood == Mood::Sleepy {
            let mut pb = PathBuilder::new();
            pb.move_to(ex - r * 0.09, eye_y);
            pb.quad_to(ex, eye_y + r * 0.07, ex + r * 0.09, eye_y);
            if let Some(arc) = pb.finish() {
                pixmap.stroke_path(
                    &arc,
                    &dark,
                    &Stroke {
                        width: 2.0,
                        ..Stroke::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
        } else if mood == Mood::Happy {
            let mut pb = PathBuilder::new();
            pb.move_to(ex - r * 0.09, eye_y + r * 0.03);
            pb.quad_to(ex, eye_y - r * 0.09, ex + r * 0.09, eye_y + r * 0.03);
            if let Some(arc) = pb.finish() {
                pixmap.stroke_path(
                    &arc,
                    &dark,
                    &Stroke {
                        width: 2.2,
                        ..Stroke::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
        } else {
            let eye_r = r * 0.095;
            if let Some(eye) = PathBuilder::from_circle(ex, eye_y, eye_r) {
                pixmap.fill_path(&eye, &dark, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(highlight) =
                PathBuilder::from_circle(ex - eye_r * 0.3, eye_y - eye_r * 0.3, eye_r * 0.36)
            {
                let mut white = Paint::default();
                white.set_color_rgba8(255, 255, 255, 255);
                white.anti_alias = true;
                pixmap.fill_path(
                    &highlight,
                    &white,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    // 嘴巴。
    let mouth_y = cy + r * 0.12;
    let mut mouth = PathBuilder::new();
    match (pose, mood) {
        (_, Mood::Worry) | (Pose::WaitingApproval | Pose::Startled | Pose::Picked, _) => {
            mouth.move_to(cx - r * 0.09, mouth_y + r * 0.04);
            mouth.quad_to(cx, mouth_y - r * 0.04, cx + r * 0.09, mouth_y + r * 0.04);
        }
        _ => {
            mouth.move_to(cx - r * 0.1, mouth_y);
            mouth.quad_to(cx, mouth_y + r * 0.09, cx + r * 0.1, mouth_y);
        }
    }
    if let Some(path) = mouth.finish() {
        pixmap.stroke_path(
            &path,
            &dark,
            &Stroke {
                width: 1.8,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }
}

/// 四角星路径。
pub fn four_point_star(cx: f32, cy: f32, r: f32) -> Option<Path> {
    let k = r * 0.28;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.quad_to(cx + k, cy - k, cx + r, cy);
    pb.quad_to(cx + k, cy + k, cx, cy + r);
    pb.quad_to(cx - k, cy + k, cx - r, cy);
    pb.quad_to(cx - k, cy - k, cx, cy - r);
    pb.close();
    pb.finish()
}

/// 点击星星闪光（progress 1 → 0 渐隐上飘）。
pub fn draw_sparkles(pixmap: &mut Pixmap, cx: f32, cy: f32, scale: f32, progress: f32) {
    let alpha = (progress * 255.0).clamp(0.0, 255.0) as u8;
    let offsets = [
        (-22.0f32, -6.0f32, 7.0f32),
        (0.0, -18.0, 9.0),
        (22.0, -4.0, 6.5),
    ];
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 232, 118, alpha);
    paint.anti_alias = true;
    for (dx, dy, radius) in offsets {
        let sx = cx + dx * scale;
        let sy = cy + dy * scale - (1.0 - progress) * 14.0 * scale;
        let sr = radius * scale;
        let mut pb = PathBuilder::new();
        pb.move_to(sx, sy - sr);
        pb.line_to(sx + sr * 0.28, sy - sr * 0.28);
        pb.line_to(sx + sr, sy);
        pb.line_to(sx + sr * 0.28, sy + sr * 0.28);
        pb.line_to(sx, sy + sr);
        pb.line_to(sx - sr * 0.28, sy + sr * 0.28);
        pb.line_to(sx - sr, sy);
        pb.line_to(sx - sr * 0.28, sy - sr * 0.28);
        pb.close();
        if let Some(star) = pb.finish() {
            pixmap.fill_path(
                &star,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// 打瞌睡 Zzz（周期漂移渐隐）。
pub fn draw_zzz(pixmap: &mut Pixmap, x: f32, y: f32, scale: f32, t: f32) {
    let drift = (t * 0.9).fract();
    let alpha = ((1.0 - drift) * 210.0) as u8;
    let mut paint = Paint::default();
    paint.set_color_rgba8(178, 212, 255, alpha);
    paint.anti_alias = true;
    let size = 8.0 * scale;
    let zx = x + drift * 10.0 * scale;
    let zy = y - drift * 18.0 * scale;
    let mut pb = PathBuilder::new();
    pb.move_to(zx, zy);
    pb.line_to(zx + size, zy);
    pb.line_to(zx, zy + size);
    pb.line_to(zx + size, zy + size);
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(
            &path,
            &paint,
            &Stroke {
                width: (2.0 * scale).max(1.5),
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }
}
