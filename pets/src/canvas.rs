//! 渲染层：tiny-skia 纯 CPU 软光栅 + cosmic-text 排版，直接产出 Premultiplied BGRA。
//!
//! 该像素格式同时 1:1 匹配 Wayland wl_shm Argb8888（小端序 BGRA 预乘）与 Win32 DIB，
//! 因此平台层只需把本模块的字节搬进 buffer，零 GPU、零格式转换、零驱动黑底坑。
//!
//! 布局一律以“逻辑像素”为单位计算，渲染时乘物理缩放因子；命中区再换算回逻辑像素，
//! 因此 100% / 125% / 150% 缩放下点击位置永远与视觉一致。

use std::collections::HashMap;
use std::time::Instant;

use cosmic_text::{
    Attrs, Buffer, Color as TextColor, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke,
    Transform,
};

use crate::hit_region::{InputRect, extract_input_rects};
use crate::mascot;
use crate::pack::LoadedPack;
use crate::state::{PetState, Pose};

/// 窗口逻辑宽度。
pub const WINDOW_W: f32 = 300.0;
/// 窗口逻辑高度（足够容纳 13 项自绘菜单 + 气泡 + 立绘）。
pub const WINDOW_H: f32 = 380.0;

/// 一帧的逻辑布局（平台层做点击判定与菜单定位用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// 宠物本体矩形 (x, y, w, h)。
    pub pet: (f32, f32, f32, f32),
    /// 气泡矩形。
    pub bubble: Option<(f32, f32, f32, f32)>,
    /// 余额徽章矩形。
    pub badge: Option<(f32, f32, f32, f32)>,
}

struct CachedText {
    width: f32,
    height: f32,
    pixmap: Pixmap,
}

type TextKey = (String, u32, u32, [u8; 4], u32);

/// 桌宠渲染器（只在 UI 主线程使用，无锁）。
pub struct PetRenderer {
    font_system: FontSystem,
    swash_cache: SwashCache,
    pixmap: Pixmap,
    texts: HashMap<TextKey, CachedText>,
}

impl PetRenderer {
    /// 新建渲染器（逻辑尺寸固定，物理尺寸随缩放因子重建）。
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            pixmap: Pixmap::new(WINDOW_W as u32, WINDOW_H as u32).expect("分配初始画布"),
            texts: HashMap::new(),
        }
    }

    /// 当前画布物理尺寸。
    pub fn pixmap(&self) -> &Pixmap {
        &self.pixmap
    }

    /// 渲染完整一帧；返回逻辑布局。
    pub fn render(&mut self, state: &mut PetState, pack: &LoadedPack, phys_scale: f32) -> Layout {
        let phys = phys_scale.clamp(0.5, 4.0);
        let phys_w = (WINDOW_W * phys).round().max(1.0) as u32;
        let phys_h = (WINDOW_H * phys).round().max(1.0) as u32;
        if self.pixmap.width() != phys_w || self.pixmap.height() != phys_h {
            self.pixmap = Pixmap::new(phys_w, phys_h).expect("重建画布");
            self.texts.clear();
        }
        self.pixmap.fill(Color::TRANSPARENT);

        let now = Instant::now();
        let t = now
            .saturating_duration_since(state.started_at)
            .as_secs_f32();
        let ui = state.config.clamped_scale();
        let pose = state.effective_pose();

        let pad = 10.0 * ui;
        let sprite_w = (150.0 * ui).clamp(120.0, WINDOW_W - pad * 2.0);
        let sprite_h = sprite_w;
        let badge_h = if state.config.show_balance {
            28.0 * ui
        } else {
            0.0
        };

        let badge_y = WINDOW_H - pad - badge_h;
        let pet_bottom = badge_y
            - if state.config.show_balance {
                6.0 * ui
            } else {
                0.0
            };
        let pet_x = ((WINDOW_W - sprite_w) * 0.5).round();
        let mut pet_y = (pet_bottom - sprite_h).round();

        // 弹跳 + 姿态微动。
        let bounce_y = match state.bounce_started {
            Some(started) => {
                let dt = now.saturating_duration_since(started).as_secs_f32();
                if dt < 0.45 {
                    let progress = (dt / 0.45).clamp(0.0, 1.0);
                    -(progress * std::f32::consts::PI).sin() * 18.0 * ui
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
        let sway_y = match pose {
            Pose::Picked => (t * 8.0).sin() * 2.5 * ui,
            Pose::Doze => (t * 1.4).sin() * 1.8 * ui,
            Pose::WaitingApproval => -((t * 6.5).sin().abs()) * 6.0 * ui,
            _ => (t * 2.0).sin() * 2.2 * ui,
        };
        pet_y += bounce_y + sway_y;

        // 1. 气泡（紧贴头顶，自动换行）。
        let mut bubble_rect = None;
        if let Some(bubble) = state.bubble.clone() {
            let max_w = (WINDOW_W - pad * 2.0).max(120.0);
            let font_size = (13.0 * ui).clamp(11.0, 22.0);
            let line_h = (font_size * 1.38).round();
            let text_rgba = [238, 242, 250, 255];
            let (tw, th) = self.ensure_text(
                &bubble.text,
                max_w - 20.0 * ui,
                font_size,
                line_h,
                text_rgba,
                phys,
            );
            let bw = (tw + 20.0 * ui).clamp(72.0 * ui, max_w);
            let bh = (th + 14.0 * ui).max(28.0 * ui);
            let bx = ((WINDOW_W - bw) * 0.5).round();
            let by = (pet_y - bh - 10.0 * ui).max(pad);
            draw_speech_bubble(
                &mut self.pixmap,
                phys,
                bx,
                by,
                bw,
                bh,
                ui,
                pose == Pose::WaitingApproval,
            );
            let (tx, ty) = (bx + 10.0 * ui, by + 7.0 * ui);
            self.blit_text(
                &bubble.text,
                max_w - 20.0 * ui,
                font_size,
                text_rgba,
                tx,
                ty,
                phys,
            );
            bubble_rect = Some((bx, by, bw, bh));
        }

        // 2. 主体（外部透明 PNG 优先，缺图时用内置矢量形象）。
        let blinking = state.blink_phase(now) > 0.5;
        match pack.sprite_for(pose, state.mood, blinking) {
            Some(sprite) => mascot::draw_scaled_sprite(
                &mut self.pixmap,
                sprite,
                pet_x * phys,
                pet_y * phys,
                sprite_w * phys,
                sprite_h * phys,
            ),
            None => mascot::draw_star_mascot(
                &mut self.pixmap,
                pet_x * phys,
                pet_y * phys,
                sprite_w * phys,
                sprite_h * phys,
                pose,
                state.mood,
                blinking,
                t,
            ),
        }

        // 3. 轻特效。
        if let Some(until) = state.sparkle_until
            && now < until
        {
            let remaining = until.saturating_duration_since(now).as_secs_f32() / 0.9;
            mascot::draw_sparkles(
                &mut self.pixmap,
                (pet_x + sprite_w * 0.5) * phys,
                (pet_y + 12.0 * ui) * phys,
                ui * phys,
                remaining.clamp(0.0, 1.0),
            );
        }
        if pose == Pose::Doze {
            mascot::draw_zzz(
                &mut self.pixmap,
                (pet_x + sprite_w * 0.78) * phys,
                (pet_y + 18.0 * ui) * phys,
                ui * phys,
                t,
            );
        }

        // 4. 底部余额/状态徽章。
        let mut badge_rect = None;
        if state.config.show_balance {
            let badge_text = format_badge_text(state);
            let font_size = (12.0 * ui).clamp(10.5, 20.0);
            let line_h = (font_size * 1.25).round();
            let alert = state.balance.low_balance || pose == Pose::WaitingApproval;
            let active = matches!(pose, Pose::Working | Pose::Startled);
            let text_rgba = if alert {
                [255, 224, 228, 255]
            } else {
                [235, 240, 248, 255]
            };
            let max_w = WINDOW_W - pad * 2.0 - 24.0 * ui;
            let (tw, th) = self.ensure_text(&badge_text, max_w, font_size, line_h, text_rgba, phys);
            let pill_w = (tw + 26.0 * ui).clamp(84.0 * ui, WINDOW_W - pad * 2.0);
            let pill_h = (th + 10.0 * ui).max(badge_h);
            let pill_x = ((WINDOW_W - pill_w) * 0.5).round();
            let pill_y = (WINDOW_H - pad - pill_h).round();
            draw_balance_badge(
                &mut self.pixmap,
                phys,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                alert,
                active,
                state.daemon_connected,
            );
            let (tx, ty) = (pill_x + 17.0 * ui, pill_y + (pill_h - th) * 0.5);
            self.blit_text(&badge_text, max_w, font_size, text_rgba, tx, ty, phys);
            badge_rect = Some((pill_x, pill_y, pill_w, pill_h));
        }

        // 5. 右键菜单（最上层）。菜单几何统一用逻辑单位（不随宠物缩放放大），
        //    这样命中矩形与视觉永远一致 —— 菜单是 UI chrome，不是宠物本体。
        if state.menu.is_some() {
            let menu_font = 12.5;
            let row_h = crate::menu::MENU_ROW_H;
            let pad = crate::menu::MENU_PAD;
            let menu = state.menu.as_mut().expect("菜单存在");
            menu.place(WINDOW_W, WINDOW_H);
            let frame = menu.frame.expect("place 后必有 frame");
            draw_menu_panel(&mut self.pixmap, phys, frame);
            let items = menu.items.clone();
            let hovered = menu.hovered;
            for (index, item) in items.iter().enumerate() {
                let row_y = frame.1 + pad + row_h * index as f32;
                let inner_w = frame.2 - pad * 2.0;
                let row_rgba = if hovered == Some(index) {
                    [255, 255, 255, 255]
                } else {
                    [214, 224, 240, 240]
                };
                if hovered == Some(index) {
                    draw_menu_hover(&mut self.pixmap, phys, frame.0 + pad, row_y, inner_w, row_h);
                }
                let label = if item.checked {
                    format!("✓ {}", item.label)
                } else {
                    format!("   {}", item.label)
                };
                self.ensure_text(&label, inner_w, menu_font, row_h * 0.82, row_rgba, phys);
                self.blit_text(
                    &label,
                    inner_w,
                    menu_font,
                    row_rgba,
                    frame.0 + pad + 6.0,
                    row_y + (row_h - menu_font) * 0.5,
                    phys,
                );
            }
        }

        Layout {
            pet: (pet_x, pet_y, sprite_w, sprite_h),
            bubble: bubble_rect,
            badge: badge_rect,
        }
    }

    /// 由当前画布 alpha 提取逻辑像素命中区（平台层据此设置 wl_region / SHAPE）。
    pub fn input_rects(&self, phys_scale: f32, cell: u32, max_rects: usize) -> Vec<InputRect> {
        let phys = phys_scale.clamp(0.5, 4.0);
        let physical_cell = ((cell as f32) * phys).round().max(1.0) as u32;
        let raw = extract_input_rects(
            self.pixmap.data(),
            self.pixmap.width(),
            self.pixmap.height(),
            physical_cell,
            crate::hit_region::ALPHA_THRESHOLD,
            max_rects,
        );
        raw.into_iter()
            .filter_map(|rect| {
                let x = (rect.x as f32 / phys).floor() as i32;
                let y = (rect.y as f32 / phys).floor() as i32;
                let right = ((rect.x + rect.w) as f32 / phys).ceil() as i32;
                let bottom = ((rect.y + rect.h) as f32 / phys).ceil() as i32;
                InputRect::new(x, y, right - x, bottom - y)
            })
            .collect()
    }

    /// 把画布转换成 Premultiplied BGRA 写入目标缓冲。
    pub fn blit_bgra(&self, dst_bgra: &mut [u8]) {
        let src = self.pixmap.data();
        let len = src.len().min(dst_bgra.len());
        for (dst, px) in dst_bgra[..len]
            .chunks_exact_mut(4)
            .zip(src[..len].chunks_exact(4))
        {
            dst[0] = px[2];
            dst[1] = px[1];
            dst[2] = px[0];
            dst[3] = px[3];
        }
    }

    /// 保证文本位图存在于缓存，返回逻辑尺寸。
    fn ensure_text(
        &mut self,
        text: &str,
        max_width: f32,
        font_size: f32,
        line_height: f32,
        rgba: [u8; 4],
        phys: f32,
    ) -> (f32, f32) {
        let key = text_key(text, max_width, font_size, rgba, phys);
        if let Some(hit) = self.texts.get(&key) {
            return (hit.width, hit.height);
        }
        let physical_font = (font_size * phys).max(1.0);
        let physical_line = (line_height * phys).max(1.0);
        let physical_width = (max_width * phys).max(40.0);
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics::new(physical_font, physical_line),
        );
        buffer.set_wrap(Wrap::WordOrGlyph);
        buffer.set_size(Some(physical_width), None);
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
        let measured_h = ((lines.max(1) as f32) * physical_line).ceil();
        let pw = (measured_w as u32 + 4).max(1);
        let ph = (measured_h as u32 + 4).max(1);
        let mut pixmap = Pixmap::new(pw, ph).expect("分配文本缓存画布");
        let data = pixmap.data_mut();
        let color = TextColor::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        buffer.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            color,
            |x, y, _w, _h, glyph| {
                if x < 0 || y < 0 || x >= pw as i32 || y >= ph as i32 {
                    return;
                }
                let alpha = glyph.a() as u32;
                if alpha == 0 {
                    return;
                }
                let index = (y as usize * pw as usize + x as usize) * 4;
                let sr = (glyph.r() as u32 * alpha + 127) / 255;
                let sg = (glyph.g() as u32 * alpha + 127) / 255;
                let sb = (glyph.b() as u32 * alpha + 127) / 255;
                let inv = 255 - alpha;
                data[index] = (sr + (data[index] as u32 * inv + 127) / 255).min(255) as u8;
                data[index + 1] = (sg + (data[index + 1] as u32 * inv + 127) / 255).min(255) as u8;
                data[index + 2] = (sb + (data[index + 2] as u32 * inv + 127) / 255).min(255) as u8;
                data[index + 3] =
                    (alpha + (data[index + 3] as u32 * inv + 127) / 255).min(255) as u8;
            },
        );

        if self.texts.len() > 64 {
            self.texts.clear();
        }
        self.texts.insert(
            key,
            CachedText {
                width: measured_w / phys,
                height: measured_h / phys,
                pixmap,
            },
        );
        (measured_w / phys, measured_h / phys)
    }

    /// 把缓存文本贴到逻辑坐标 (x, y)。
    fn blit_text(
        &mut self,
        text: &str,
        max_width: f32,
        font_size: f32,
        rgba: [u8; 4],
        x: f32,
        y: f32,
        phys: f32,
    ) {
        let key = text_key(text, max_width, font_size, rgba, phys);
        let Some(cached) = self.texts.get(&key) else {
            return;
        };
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        };
        self.pixmap.draw_pixmap(
            (x * phys).round() as i32,
            (y * phys).round() as i32,
            cached.pixmap.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }
}

fn text_key(text: &str, max_width: f32, font_size: f32, rgba: [u8; 4], phys: f32) -> TextKey {
    (
        text.to_string(),
        (max_width.max(40.0) * 10.0).round() as u32,
        (font_size * 10.0).round() as u32,
        rgba,
        (phys * 100.0).round() as u32,
    )
}

/// 徽章文案：状态 + 余额。
fn format_badge_text(state: &PetState) -> String {
    let pose = state.effective_pose();
    let status_tag = if !state.daemon_connected {
        "离线".to_string()
    } else if pose == Pose::WaitingApproval {
        "待审批!".to_string()
    } else if !state.activity_label.is_empty()
        && state.activity_label != "待机"
        && state.activity_label != "离线"
    {
        state.activity_label.clone()
    } else {
        pose.label().to_string()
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
    let k = r * 0.552_284_8;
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

fn draw_speech_bubble(
    pixmap: &mut Pixmap,
    phys: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    scale: f32,
    urgent: bool,
) {
    let (background, border) = if urgent {
        (
            Color::from_rgba8(78, 24, 34, 240),
            Color::from_rgba8(255, 120, 134, 230),
        )
    } else {
        (
            Color::from_rgba8(22, 26, 38, 236),
            Color::from_rgba8(118, 178, 255, 175),
        )
    };
    let transform = Transform::from_scale(phys, phys);
    // 主体（圆角矩形）。
    if let Some(path) = rounded_rect_path(x, y, w, h, 10.0 * scale) {
        let mut paint = Paint::default();
        paint.set_color(background);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);

        let mut stroke = Paint::default();
        stroke.set_color(border);
        stroke.anti_alias = true;
        pixmap.stroke_path(
            &path,
            &stroke,
            &Stroke {
                width: 1.3 * scale,
                ..Stroke::default()
            },
            transform,
            None,
        );
    }
    // 小尾巴。
    let cx = x + w * 0.5;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 6.0 * scale, y + h - 0.5);
    pb.line_to(cx + 6.0 * scale, y + h - 0.5);
    pb.line_to(cx, y + h + 6.5 * scale);
    pb.close();
    if let Some(tail) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(background);
        paint.anti_alias = true;
        pixmap.fill_path(&tail, &paint, FillRule::Winding, transform, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_balance_badge(
    pixmap: &mut Pixmap,
    phys: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    alert: bool,
    active: bool,
    connected: bool,
) {
    let transform = Transform::from_scale(phys, phys);
    if let Some(pill) = rounded_rect_path(x, y, w, h, h * 0.5) {
        let fill = if alert {
            Color::from_rgba8(96, 26, 36, 238)
        } else if active {
            Color::from_rgba8(20, 46, 78, 236)
        } else {
            Color::from_rgba8(20, 24, 34, 228)
        };
        let mut paint = Paint::default();
        paint.set_color(fill);
        paint.anti_alias = true;
        pixmap.fill_path(&pill, &paint, FillRule::Winding, transform, None);

        let border = if alert {
            Color::from_rgba8(255, 114, 128, 220)
        } else if active {
            Color::from_rgba8(96, 198, 255, 210)
        } else {
            Color::from_rgba8(140, 156, 184, 120)
        };
        let mut stroke = Paint::default();
        stroke.set_color(border);
        stroke.anti_alias = true;
        pixmap.stroke_path(
            &pill,
            &stroke,
            &Stroke {
                width: 1.2,
                ..Stroke::default()
            },
            transform,
            None,
        );
    }
    // 连接状态指示点。
    let dot_r = (h * 0.16).clamp(3.0, 6.0);
    if let Some(dot) = PathBuilder::from_circle(x + dot_r * 2.5, y + h * 0.5, dot_r) {
        let color = if alert {
            Color::from_rgba8(255, 98, 114, 255)
        } else if !connected {
            Color::from_rgba8(148, 158, 174, 255)
        } else if active {
            Color::from_rgba8(78, 218, 255, 255)
        } else {
            Color::from_rgba8(82, 224, 146, 255)
        };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_path(&dot, &paint, FillRule::Winding, transform, None);
    }
}

fn draw_menu_panel(pixmap: &mut Pixmap, phys: f32, frame: (f32, f32, f32, f32)) {
    let (x, y, w, h) = frame;
    let transform = Transform::from_scale(phys, phys);
    if let Some(path) = rounded_rect_path(x, y, w, h, 12.0) {
        let mut fill = Paint::default();
        fill.set_color_rgba8(16, 19, 28, 244);
        fill.anti_alias = true;
        pixmap.fill_path(&path, &fill, FillRule::Winding, transform, None);

        let mut stroke = Paint::default();
        stroke.set_color_rgba8(104, 132, 176, 190);
        stroke.anti_alias = true;
        pixmap.stroke_path(
            &path,
            &stroke,
            &Stroke {
                width: 1.2,
                ..Stroke::default()
            },
            transform,
            None,
        );
    }
}

fn draw_menu_hover(pixmap: &mut Pixmap, phys: f32, x: f32, y: f32, w: f32, h: f32) {
    let transform = Transform::from_scale(phys, phys);
    if let Some(path) = rounded_rect_path(x, y, w, h, 7.0) {
        let mut fill = Paint::default();
        fill.set_color_rgba8(58, 86, 132, 220);
        fill.anti_alias = true;
        pixmap.fill_path(&path, &fill, FillRule::Winding, transform, None);
    }
}

#[cfg(test)]
mod tests;
