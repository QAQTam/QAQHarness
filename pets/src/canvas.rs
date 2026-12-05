use std::time::Instant;

use cosmic_text::{Attrs, Buffer, Color as TextColor, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap};
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

use crate::pack::LoadedPack;
use crate::state::{Mood, PetState, Pose};

/// 文本光栅化缓存：文本/字号/最大宽度/颜色不变时直接零开销复用已预乘的 Pixmap。
struct CachedText {
    key: (String, u32, u32, [u8; 4]),
    measured_w: f32,
    measured_h: f32,
    pixmap: Pixmap,
}

pub struct PetRenderer {
    font_system: FontSystem,
    swash_cache: SwashCache,
    pixmap: Pixmap,
    bubble_cache: Option<CachedText>,
    badge_cache: Option<CachedText>,
}

impl PetRenderer {
    pub fn new(width: u32, height: u32) -> Self {
        let font_system = FontSystem::new();
        let swash_cache = SwashCache::new();
        let pixmap = Pixmap::new(width.max(1), height.max(1)).expect("allocate pixmap");
        Self {
            font_system,
            swash_cache,
            pixmap,
            bubble_cache: None,
            badge_cache: None,
        }
    }

    pub fn ensure_size(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.pixmap.width() != w || self.pixmap.height() != h {
            self.pixmap = Pixmap::new(w, h).expect("resize pixmap");
        }
    }

    /// 渲染完整桌宠帧并直接输出 Premultiplied BGRA 到 Win32 DIB 缓冲。
    pub fn render_into_bgra(
        &mut self,
        state: &PetState,
        pack: &LoadedPack,
        dst_bgra: &mut [u8],
    ) {
        let w = self.pixmap.width();
        let h = self.pixmap.height();
        let scale = state.config.scale.clamp(0.6, 2.0);
        self.pixmap.fill(Color::TRANSPARENT);

        let now = Instant::now();
        let t = now.duration_since(state.started_at).as_secs_f32();
        let pose = state.effective_pose();

        let badge_h = if state.config.show_balance { (28.0 * scale).round() } else { 0.0 };
        let pad = (10.0 * scale).round();
        let sprite_w = (180.0 * scale).round();
        let sprite_h = (180.0 * scale).round();

        let badge_y = h as f32 - pad - badge_h;
        let pet_bottom = badge_y - if state.config.show_balance { 6.0 * scale } else { 0.0 };
        let pet_x = ((w as f32 - sprite_w) * 0.5).round();
        let mut pet_y = (pet_bottom - sprite_h).round();

        // 弹跳与轻呼吸微动
        let bounce_y = if let Some(b) = state.bounce_started {
            let dt = now.duration_since(b).as_secs_f32();
            if dt < 0.45 {
                let p = dt / 0.45;
                -(p * std::f32::consts::PI).sin() * 18.0 * scale
            } else {
                0.0
            }
        } else {
            0.0
        };
        let sway_y = match pose {
            Pose::Picked => (t * 8.0).sin() * 2.5 * scale,
            Pose::Doze => (t * 1.4).sin() * 1.8 * scale,
            Pose::WaitingApproval => -((t * 6.5).sin().abs()) * 6.0 * scale,
            _ => (t * 2.0).sin() * 2.2 * scale,
        };
        pet_y += bounce_y + sway_y;

        // 1. 气泡台词（紧贴头顶，自动换行）
        if let Some(bubble) = &state.bubble {
            let max_bw = (w as f32 - pad * 2.0).max(120.0);
            let font_size = (13.0 * scale).clamp(11.0, 22.0);
            let line_h = (font_size * 1.38).round();
            let text_rgba = [238, 242, 250, 255];
            let (tw, th) = self.ensure_cached_text(
                true,
                &bubble.text,
                max_bw - 20.0 * scale,
                font_size,
                line_h,
                text_rgba,
            );
            let bw = (tw + 20.0 * scale).clamp(72.0 * scale, max_bw);
            let bh = (th + 14.0 * scale).max(28.0 * scale);
            let bx = ((w as f32 - bw) * 0.5).round();
            let by = (pet_y - bh - 10.0 * scale).max(pad);
            draw_speech_bubble(&mut self.pixmap, bx, by, bw, bh, scale, pose == Pose::WaitingApproval);
            self.blit_cached_text(
                true,
                (bx + 10.0 * scale).round() as i32,
                (by + 7.0 * scale).round() as i32,
            );
        }

        // 2. 桌宠主体（优先外部透明 PNG，缺省使用内置双子星精灵矢量）
        let blinking = state.blink_phase > 0.5;
        if let Some(sprite) = pack.sprite_for(pose, state.mood, blinking) {
            draw_scaled_sprite(&mut self.pixmap, sprite, pet_x, pet_y, sprite_w, sprite_h);
        } else {
            draw_star_mascot(
                &mut self.pixmap,
                pet_x,
                pet_y,
                sprite_w,
                sprite_h,
                pose,
                state.mood,
                blinking,
                t,
            );
        }

        // 3. 轻特效（点击星星闪光 / 睡眠 Zzz）
        if let Some(until) = state.sparkle_until
            && now < until
        {
            let rem = until.duration_since(now).as_secs_f32() / 0.9;
            draw_sparkles(&mut self.pixmap, pet_x + sprite_w * 0.5, pet_y + 12.0 * scale, scale, rem);
        }
        if pose == Pose::Doze {
            draw_zzz(&mut self.pixmap, pet_x + sprite_w * 0.78, pet_y + 18.0 * scale, scale, t);
        }

        // 4. 底部余额 + 状态徽章
        if state.config.show_balance {
            let badge_text = format_badge_text(state);
            let font_size = (12.0 * scale).clamp(10.5, 20.0);
            let line_h = (font_size * 1.25).round();
            let alert = state.balance.low_balance || pose == Pose::WaitingApproval;
            let active = pose == Pose::Working || pose == Pose::Startled;
            let text_rgba = if alert { [255, 224, 228, 255] } else { [235, 240, 248, 255] };
            let (tw, th) = self.ensure_cached_text(
                false,
                &badge_text,
                w as f32 - pad * 2.0 - 24.0 * scale,
                font_size,
                line_h,
                text_rgba,
            );
            let pill_w = (tw + 26.0 * scale).clamp(84.0 * scale, w as f32 - pad * 2.0);
            let pill_h = (th + 10.0 * scale).max(badge_h);
            let pill_x = ((w as f32 - pill_w) * 0.5).round();
            let pill_y = (h as f32 - pad - pill_h).round();
            draw_balance_badge(&mut self.pixmap, pill_x, pill_y, pill_w, pill_h, alert, active, state.daemon_connected);
            self.blit_cached_text(
                false,
                (pill_x + 17.0 * scale).round() as i32,
                (pill_y + (pill_h - th) * 0.5).round() as i32,
            );
        }

        // Premultiplied RGBA -> Premultiplied BGRA（UpdateLayeredWindow 唯一要求格式）
        let src = self.pixmap.data();
        let len = src.len().min(dst_bgra.len());
        for (dst, px) in dst_bgra[..len].chunks_exact_mut(4).zip(src[..len].chunks_exact(4)) {
            dst[0] = px[2]; // B
            dst[1] = px[1]; // G
            dst[2] = px[0]; // R
            dst[3] = px[3]; // A
        }
    }

    fn ensure_cached_text(
        &mut self,
        is_bubble: bool,
        text: &str,
        max_width: f32,
        font_size: f32,
        line_height: f32,
        rgba: [u8; 4],
    ) -> (f32, f32) {
        let key = (
            text.to_string(),
            (max_width.max(40.0) * 10.0).round() as u32,
            (font_size * 10.0).round() as u32,
            rgba,
        );
        let slot = if is_bubble { &self.bubble_cache } else { &self.badge_cache };
        if let Some(hit) = slot
            && hit.key == key
        {
            return (hit.measured_w, hit.measured_h);
        }

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_wrap(Wrap::WordOrGlyph);
        buffer.set_size(Some(max_width.max(40.0)), None);
        let attrs = Attrs::new().family(Family::SansSerif);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut measured_w: f32 = 0.0;
        let mut lines = 0usize;
        for run in buffer.layout_runs() {
            measured_w = measured_w.max(run.line_w);
            lines += 1;
        }
        let measured_w = measured_w.ceil();
        let measured_h = ((lines.max(1) as f32) * line_height).ceil();

        let pw = (measured_w as u32 + 4).max(1);
        let ph = (measured_h as u32 + 4).max(1);
        let mut pix = Pixmap::new(pw, ph).expect("allocate text cache pixmap");
        let data = pix.data_mut();
        let color = TextColor::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        buffer.draw(&mut self.font_system, &mut self.swash_cache, color, |x, y, _w, _h, c| {
            if x < 0 || y < 0 || x >= pw as i32 || y >= ph as i32 {
                return;
            }
            let sa = c.a() as u32;
            if sa == 0 {
                return;
            }
            let idx = (y as usize * pw as usize + x as usize) * 4;
            let sr = (c.r() as u32 * sa + 127) / 255;
            let sg = (c.g() as u32 * sa + 127) / 255;
            let sb = (c.b() as u32 * sa + 127) / 255;
            let inv = 255 - sa;
            data[idx] = (sr + (data[idx] as u32 * inv + 127) / 255).min(255) as u8;
            data[idx + 1] = (sg + (data[idx + 1] as u32 * inv + 127) / 255).min(255) as u8;
            data[idx + 2] = (sb + (data[idx + 2] as u32 * inv + 127) / 255).min(255) as u8;
            data[idx + 3] = (sa + (data[idx + 3] as u32 * inv + 127) / 255).min(255) as u8;
        });

        let cached = CachedText {
            key,
            measured_w,
            measured_h,
            pixmap: pix,
        };
        if is_bubble {
            self.bubble_cache = Some(cached);
        } else {
            self.badge_cache = Some(cached);
        }
        (measured_w, measured_h)
    }

    fn blit_cached_text(&mut self, is_bubble: bool, ox: i32, oy: i32) {
        let cached = if is_bubble { &self.bubble_cache } else { &self.badge_cache };
        let Some(cached) = cached else { return };
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        };
        self.pixmap
            .draw_pixmap(ox, oy, cached.pixmap.as_ref(), &paint, Transform::identity(), None);
    }
}

fn format_badge_text(state: &PetState) -> String {
    let status_tag = if !state.daemon_connected {
        "离线".to_string()
    } else if state.effective_pose() == Pose::WaitingApproval {
        "待审批!".to_string()
    } else if !state.activity_label.is_empty() && state.activity_label != "待机" && state.activity_label != "离线" {
        state.activity_label.clone()
    } else {
        state.effective_pose().label().to_string()
    };

    if state.balance.signed_in && !state.balance.total_display.is_empty() {
        format!("{status_tag} · {}", state.balance.total_display)
    } else if state.daemon_connected {
        format!("{status_tag} · 未登录余额")
    } else {
        format!("{status_tag} · 等待 daemon")
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.5);
    let k = r * 0.5522848;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn draw_speech_bubble(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, scale: f32, urgent: bool) {
    if let Some(bg) = rounded_rect_path(x, y, w, h, 10.0 * scale) {
        let mut p = Paint::default();
        if urgent {
            p.set_color_rgba8(78, 24, 34, 240);
        } else {
            p.set_color_rgba8(22, 26, 38, 236);
        }
        p.anti_alias = true;
        pixmap.fill_path(&bg, &p, FillRule::Winding, Transform::identity(), None);

        let mut border = Paint::default();
        if urgent {
            border.set_color_rgba8(255, 120, 134, 230);
        } else {
            border.set_color_rgba8(118, 178, 255, 175);
        }
        border.anti_alias = true;
        pixmap.stroke_path(
            &bg,
            &border,
            &Stroke { width: 1.3 * scale, ..Stroke::default() },
            Transform::identity(),
            None,
        );
    }
    let cx = x + w * 0.5;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 6.0 * scale, y + h - 0.5);
    pb.line_to(cx + 6.0 * scale, y + h - 0.5);
    pb.line_to(cx, y + h + 6.5 * scale);
    pb.close();
    if let Some(tail) = pb.finish() {
        let mut p = Paint::default();
        if urgent {
            p.set_color_rgba8(78, 24, 34, 240);
        } else {
            p.set_color_rgba8(22, 26, 38, 236);
        }
        p.anti_alias = true;
        pixmap.fill_path(&tail, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_balance_badge(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    alert: bool,
    active: bool,
    connected: bool,
) {
    if let Some(pill) = rounded_rect_path(x, y, w, h, h * 0.5) {
        let mut bg = Paint::default();
        if alert {
            bg.set_color_rgba8(96, 26, 36, 238);
        } else if active {
            bg.set_color_rgba8(20, 46, 78, 236);
        } else {
            bg.set_color_rgba8(20, 24, 34, 228);
        }
        bg.anti_alias = true;
        pixmap.fill_path(&pill, &bg, FillRule::Winding, Transform::identity(), None);

        let mut border = Paint::default();
        if alert {
            border.set_color_rgba8(255, 114, 128, 220);
        } else if active {
            border.set_color_rgba8(96, 198, 255, 210);
        } else {
            border.set_color_rgba8(140, 156, 184, 120);
        }
        border.anti_alias = true;
        pixmap.stroke_path(
            &pill,
            &border,
            &Stroke { width: 1.2, ..Stroke::default() },
            Transform::identity(),
            None,
        );
    }
    let dot_r = (h * 0.16).clamp(3.0, 6.0);
    if let Some(dot) = PathBuilder::from_circle(x + dot_r * 2.5, y + h * 0.5, dot_r) {
        let mut p = Paint::default();
        if alert {
            p.set_color_rgba8(255, 98, 114, 255);
        } else if !connected {
            p.set_color_rgba8(148, 158, 174, 255);
        } else if active {
            p.set_color_rgba8(78, 218, 255, 255);
        } else {
            p.set_color_rgba8(82, 224, 146, 255);
        }
        p.anti_alias = true;
        pixmap.fill_path(&dot, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_scaled_sprite(pixmap: &mut Pixmap, sprite: &Pixmap, x: f32, y: f32, target_w: f32, target_h: f32) {
    let sx = target_w / sprite.width() as f32;
    let sy = target_h / sprite.height() as f32;
    let s = sx.min(sy);
    let draw_w = sprite.width() as f32 * s;
    let draw_h = sprite.height() as f32 * s;
    let ox = x + (target_w - draw_w) * 0.5;
    let oy = y + (target_h - draw_h);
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
        Transform::from_scale(s, s).post_translate(ox, oy),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_star_mascot(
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

    if let Some(shadow_rect) = Rect::from_xywh(cx - r * 0.65, y + h * 0.88, r * 1.3, r * 0.2)
        && let Some(shadow) = PathBuilder::from_oval(shadow_rect)
    {
        let mut sp = Paint::default();
        sp.set_color_rgba8(18, 22, 48, 68);
        sp.anti_alias = true;
        pixmap.fill_path(&shadow, &sp, FillRule::Winding, Transform::identity(), None);
    }

    let orbit = t * if pose == Pose::Working { 4.2 } else { 1.6 };
    let sx = cx + orbit.cos() * r * 0.92;
    let sy = cy - r * 0.45 + orbit.sin() * r * 0.22;
    if let Some(mini_star) = four_point_star(sx, sy, r * 0.24) {
        let mut p = Paint::default();
        p.set_color_rgba8(152, 232, 255, 240);
        p.anti_alias = true;
        pixmap.fill_path(&mini_star, &p, FillRule::Winding, Transform::identity(), None);
    }

    if let Some(star) = four_point_star(cx, cy, r) {
        let mut bp = Paint::default();
        bp.anti_alias = true;
        bp.shader = LinearGradient::new(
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
        .unwrap();
        pixmap.fill_path(&star, &bp, FillRule::Winding, Transform::identity(), None);

        let mut outline = Paint::default();
        outline.set_color_rgba8(32, 36, 86, 230);
        outline.anti_alias = true;
        pixmap.stroke_path(
            &star,
            &outline,
            &Stroke { width: (r * 0.055).max(1.8), ..Stroke::default() },
            Transform::identity(),
            None,
        );
    }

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
                pixmap.stroke_path(&arc, &dark, &Stroke { width: 2.0, ..Stroke::default() }, Transform::identity(), None);
            }
        } else if mood == Mood::Happy {
            let mut pb = PathBuilder::new();
            pb.move_to(ex - r * 0.09, eye_y + r * 0.03);
            pb.quad_to(ex, eye_y - r * 0.09, ex + r * 0.09, eye_y + r * 0.03);
            if let Some(arc) = pb.finish() {
                pixmap.stroke_path(&arc, &dark, &Stroke { width: 2.2, ..Stroke::default() }, Transform::identity(), None);
            }
        } else {
            let er = r * 0.095;
            if let Some(eye) = PathBuilder::from_circle(ex, eye_y, er) {
                pixmap.fill_path(&eye, &dark, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(hl) = PathBuilder::from_circle(ex - er * 0.3, eye_y - er * 0.3, er * 0.36) {
                let mut white = Paint::default();
                white.set_color_rgba8(255, 255, 255, 255);
                white.anti_alias = true;
                pixmap.fill_path(&hl, &white, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    let mouth_y = cy + r * 0.12;
    let mut mp = PathBuilder::new();
    match (pose, mood) {
        (_, Mood::Worry) | (Pose::WaitingApproval | Pose::Startled | Pose::Picked, _) => {
            mp.move_to(cx - r * 0.09, mouth_y + r * 0.04);
            mp.quad_to(cx, mouth_y - r * 0.04, cx + r * 0.09, mouth_y + r * 0.04);
            if let Some(m) = mp.finish() {
                pixmap.stroke_path(&m, &dark, &Stroke { width: 1.8, ..Stroke::default() }, Transform::identity(), None);
            }
        }
        _ => {
            mp.move_to(cx - r * 0.1, mouth_y);
            mp.quad_to(cx, mouth_y + r * 0.09, cx + r * 0.1, mouth_y);
            if let Some(m) = mp.finish() {
                pixmap.stroke_path(&m, &dark, &Stroke { width: 1.8, ..Stroke::default() }, Transform::identity(), None);
            }
        }
    }
}

fn four_point_star(cx: f32, cy: f32, r: f32) -> Option<Path> {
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

fn draw_sparkles(pixmap: &mut Pixmap, cx: f32, cy: f32, scale: f32, progress: f32) {
    let alpha = (progress * 255.0).clamp(0.0, 255.0) as u8;
    let offsets = [(-22.0, -6.0, 7.0), (0.0, -18.0, 9.0), (22.0, -4.0, 6.5)];
    let mut p = Paint::default();
    p.set_color_rgba8(255, 232, 118, alpha);
    p.anti_alias = true;
    for (dx, dy, r) in offsets {
        let sx = cx + dx * scale;
        let sy = cy + dy * scale - (1.0 - progress) * 14.0 * scale;
        let sr = r * scale;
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
            pixmap.fill_path(&star, &p, FillRule::Winding, Transform::identity(), None);
        }
    }
}

fn draw_zzz(pixmap: &mut Pixmap, x: f32, y: f32, scale: f32, t: f32) {
    let drift = (t * 0.9).fract();
    let alpha = ((1.0 - drift) * 210.0) as u8;
    let mut p = Paint::default();
    p.set_color_rgba8(178, 212, 255, alpha);
    p.anti_alias = true;
    let s = 8.0 * scale;
    let zx = x + drift * 10.0 * scale;
    let zy = y - drift * 18.0 * scale;
    let mut pb = PathBuilder::new();
    pb.move_to(zx, zy);
    pb.line_to(zx + s, zy);
    pb.line_to(zx, zy + s);
    pb.line_to(zx + s, zy + s);
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, &p, &Stroke { width: 2.0 * scale, ..Stroke::default() }, Transform::identity(), None);
    }
}
