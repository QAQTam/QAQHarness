//! Oklab 主题平滑过渡引擎:
//! - 基于 `gpui-component` 的 `Colorize::mix_oklab` 在感知均匀色彩空间插值亮/暗与配色切换;
//! - 前景色与语义色采用更快的进度曲线,避免亮↔暗切换中段文字与背景同时落到中灰导致对比度塌陷;
//! - 末帧直接落到 `target_palette`(零 rgb→oklab→hsla 往返漂移),动画结束后零帧请求。

use std::time::{Duration, Instant};

use gpui_kit::Hsla;
use gpui_kit::component::Colorize as _;

use crate::settings::MotionLevel;
use crate::theme::Palette;

/// 流畅档位下的暗/亮与主题切换过渡时长。
pub const FULL_TRANSITION_DURATION: Duration = Duration::from_millis(240);

/// 精简档位下的主题切换过渡时长。
pub const REDUCED_TRANSITION_DURATION: Duration = Duration::from_millis(130);

/// 过渡采样帧间隔(~120Hz;仅在 ~240ms 切换窗口内运行,完成后立即退出)。
pub const TRANSITION_FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// 依据动效档位与系统 `reduce_motion` 解析主题过渡时长。
pub fn transition_duration(motion: MotionLevel, reduce_motion: bool) -> Duration {
    if reduce_motion {
        return Duration::ZERO;
    }
    match motion {
        MotionLevel::Full => FULL_TRANSITION_DURATION,
        MotionLevel::Reduced => REDUCED_TRANSITION_DURATION,
        MotionLevel::Off => Duration::ZERO,
    }
}

/// 背景表面缓动进度(ease-out quad:起手利落、收尾轻柔)。
#[inline]
pub fn surface_progress(raw_u: f32) -> f32 {
    let u = raw_u.clamp(0.0, 1.0);
    1.0 - (1.0 - u) * (1.0 - u)
}

/// 前景文字与强调色缓动进度(领先于背景表面,保持亮↔暗中段可读对比度)。
#[inline]
pub fn foreground_progress(raw_u: f32) -> f32 {
    surface_progress(raw_u).powf(0.55)
}

/// 在 Oklab 空间从 `from` 插值到 `to`(`t=0` 精确返回 `from`,`t=1` 精确返回 `to`)。
///
/// 注意 `gpui-component` 的 `Colorize::mix_oklab(other, factor)` 语义为
/// `self * factor + other * (1 - factor)`,故此处调用 `to.mix_oklab(from, t)`。
#[inline]
pub fn mix_color(from: Hsla, to: Hsla, t: f32) -> Hsla {
    if t <= 0.0 {
        from
    } else if t >= 1.0 {
        to
    } else {
        to.mix_oklab(from, t)
    }
}

/// 在 Oklab 空间插值整套语义色板(表面槽走 `surface_progress`,前景/语义/语法槽走 `foreground_progress`)。
pub fn mix_palette(from: &Palette, to: &Palette, raw_u: f32) -> Palette {
    if raw_u <= 0.0 {
        return *from;
    }
    if raw_u >= 1.0 {
        return *to;
    }
    let s = surface_progress(raw_u);
    let f = foreground_progress(raw_u);
    Palette {
        // 表面 / 边界 / 材质槽
        chrome: mix_color(from.chrome, to.chrome, s),
        stage: mix_color(from.stage, to.stage, s),
        surface_subtle: mix_color(from.surface_subtle, to.surface_subtle, s),
        border_subtle: mix_color(from.border_subtle, to.border_subtle, s),
        specular: mix_color(from.specular, to.specular, s),
        shadow_ink: mix_color(from.shadow_ink, to.shadow_ink, s),
        accent_soft: mix_color(from.accent_soft, to.accent_soft, s),
        scrim: mix_color(from.scrim, to.scrim, s),
        tonal: mix_color(from.tonal, to.tonal, s),
        tonal_hover: mix_color(from.tonal_hover, to.tonal_hover, s),
        consent_edge: mix_color(from.consent_edge, to.consent_edge, s),
        bg: mix_color(from.bg, to.bg, s),
        panel: mix_color(from.panel, to.panel, s),
        border: mix_color(from.border, to.border, s),
        accent_bg: mix_color(from.accent_bg, to.accent_bg, s),
        hover: mix_color(from.hover, to.hover, s),
        selected: mix_color(from.selected, to.selected, s),
        bubble: mix_color(from.bubble, to.bubble, s),
        card: mix_color(from.card, to.card, s),
        card_hover: mix_color(from.card_hover, to.card_hover, s),
        warn_bg: mix_color(from.warn_bg, to.warn_bg, s),
        btn: mix_color(from.btn, to.btn, s),
        btn_hover: mix_color(from.btn_hover, to.btn_hover, s),
        code_bg: mix_color(from.code_bg, to.code_bg, s),
        selection_wash: mix_color(from.selection_wash, to.selection_wash, s),

        // 前景 / 强调 / 语义 / 语法高亮槽
        accent_hover: mix_color(from.accent_hover, to.accent_hover, f),
        on_accent: mix_color(from.on_accent, to.on_accent, f),
        tonal_fg: mix_color(from.tonal_fg, to.tonal_fg, f),
        text: mix_color(from.text, to.text, f),
        dim: mix_color(from.dim, to.dim, f),
        faint: mix_color(from.faint, to.faint, f),
        accent: mix_color(from.accent, to.accent, f),
        ok: mix_color(from.ok, to.ok, f),
        warn: mix_color(from.warn, to.warn, f),
        bad: mix_color(from.bad, to.bad, f),
        code_fg: mix_color(from.code_fg, to.code_fg, f),
        syn_keyword: mix_color(from.syn_keyword, to.syn_keyword, f),
        syn_string: mix_color(from.syn_string, to.syn_string, f),
        syn_number: mix_color(from.syn_number, to.syn_number, f),
        syn_function: mix_color(from.syn_function, to.syn_function, f),
        syn_type: mix_color(from.syn_type, to.syn_type, f),
        syn_comment: mix_color(from.syn_comment, to.syn_comment, f),
    }
}

#[inline]
fn hsla_approx_eq(a: Hsla, b: Hsla) -> bool {
    const EPS: f32 = 1e-4;
    (a.h - b.h).abs() < EPS
        && (a.s - b.s).abs() < EPS
        && (a.l - b.l).abs() < EPS
        && (a.a - b.a).abs() < EPS
}

/// 比较两套色板是否实质相同,用于跳过字号/动效等非色彩设置变更引发的无意义动画。
pub fn palette_approx_eq(a: &Palette, b: &Palette) -> bool {
    hsla_approx_eq(a.chrome, b.chrome)
        && hsla_approx_eq(a.stage, b.stage)
        && hsla_approx_eq(a.surface_subtle, b.surface_subtle)
        && hsla_approx_eq(a.border_subtle, b.border_subtle)
        && hsla_approx_eq(a.specular, b.specular)
        && hsla_approx_eq(a.shadow_ink, b.shadow_ink)
        && hsla_approx_eq(a.accent_hover, b.accent_hover)
        && hsla_approx_eq(a.accent_soft, b.accent_soft)
        && hsla_approx_eq(a.on_accent, b.on_accent)
        && hsla_approx_eq(a.scrim, b.scrim)
        && hsla_approx_eq(a.tonal, b.tonal)
        && hsla_approx_eq(a.tonal_hover, b.tonal_hover)
        && hsla_approx_eq(a.tonal_fg, b.tonal_fg)
        && hsla_approx_eq(a.consent_edge, b.consent_edge)
        && hsla_approx_eq(a.bg, b.bg)
        && hsla_approx_eq(a.panel, b.panel)
        && hsla_approx_eq(a.border, b.border)
        && hsla_approx_eq(a.text, b.text)
        && hsla_approx_eq(a.dim, b.dim)
        && hsla_approx_eq(a.faint, b.faint)
        && hsla_approx_eq(a.accent, b.accent)
        && hsla_approx_eq(a.accent_bg, b.accent_bg)
        && hsla_approx_eq(a.hover, b.hover)
        && hsla_approx_eq(a.selected, b.selected)
        && hsla_approx_eq(a.ok, b.ok)
        && hsla_approx_eq(a.warn, b.warn)
        && hsla_approx_eq(a.bad, b.bad)
        && hsla_approx_eq(a.bubble, b.bubble)
        && hsla_approx_eq(a.card, b.card)
        && hsla_approx_eq(a.card_hover, b.card_hover)
        && hsla_approx_eq(a.warn_bg, b.warn_bg)
        && hsla_approx_eq(a.btn, b.btn)
        && hsla_approx_eq(a.btn_hover, b.btn_hover)
        && hsla_approx_eq(a.code_bg, b.code_bg)
        && hsla_approx_eq(a.code_fg, b.code_fg)
        && hsla_approx_eq(a.selection_wash, b.selection_wash)
        && hsla_approx_eq(a.syn_keyword, b.syn_keyword)
        && hsla_approx_eq(a.syn_string, b.syn_string)
        && hsla_approx_eq(a.syn_number, b.syn_number)
        && hsla_approx_eq(a.syn_function, b.syn_function)
        && hsla_approx_eq(a.syn_type, b.syn_type)
        && hsla_approx_eq(a.syn_comment, b.syn_comment)
}

/// 一次进行中的主题色板 Oklab 插值状态。
#[derive(Clone, Copy)]
pub struct PaletteTransition {
    pub from: Palette,
    pub to: Palette,
    pub started_at: Instant,
    pub duration: Duration,
}

impl PaletteTransition {
    pub fn sample_at(&self, now: Instant) -> (Palette, bool) {
        if self.duration.is_zero() {
            return (self.to, true);
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed >= self.duration {
            return (self.to, true);
        }
        let raw_u = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        (mix_palette(&self.from, &self.to, raw_u), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Appearance, ThemePreset};

    #[test]
    fn mix_palette_hits_exact_endpoints_and_preserves_mid_contrast() {
        let light = Palette::for_appearance(Appearance::Light, ThemePreset::WarmPaper);
        let dark = Palette::for_appearance(Appearance::Dark, ThemePreset::WarmPaper);

        assert!(palette_approx_eq(&mix_palette(&light, &dark, 0.0), &light));
        assert!(palette_approx_eq(&mix_palette(&light, &dark, 1.0), &dark));
        assert!(palette_approx_eq(&mix_palette(&dark, &light, 0.0), &dark));
        assert!(palette_approx_eq(&mix_palette(&dark, &light, 1.0), &light));

        // 验证方向未反(mix_oklab 语义陷阱):u=0.25 时 bg 应已向 dark 移动而非停留在 light
        let quarter = mix_palette(&light, &dark, 0.25);
        assert!(quarter.bg.l < light.bg.l && quarter.bg.l > dark.bg.l);
        assert!(quarter.text.l > light.text.l && quarter.text.l < dark.text.l);

        // 在背景表面刚过半程的时刻(u≈0.30),前景色应已领先跨过中灰以保持可读对比度
        let mid_l2d = mix_palette(&light, &dark, 0.30);
        let contrast_l2d = (mid_l2d.text.l - mid_l2d.bg.l).abs();
        assert!(
            contrast_l2d > 0.14,
            "light->dark mid-transition contrast too low: {contrast_l2d:.3} (bg={}, text={})",
            mid_l2d.bg.l,
            mid_l2d.text.l
        );

        let mid_d2l = mix_palette(&dark, &light, 0.30);
        let contrast_d2l = (mid_d2l.text.l - mid_d2l.bg.l).abs();
        assert!(
            contrast_d2l > 0.14,
            "dark->light mid-transition contrast too low: {contrast_d2l:.3} (bg={}, text={})",
            mid_d2l.bg.l,
            mid_d2l.text.l
        );
    }

    #[test]
    fn transition_duration_respects_motion_level_and_reduce_motion() {
        assert_eq!(
            transition_duration(MotionLevel::Full, false),
            FULL_TRANSITION_DURATION
        );
        assert_eq!(
            transition_duration(MotionLevel::Reduced, false),
            REDUCED_TRANSITION_DURATION
        );
        assert_eq!(transition_duration(MotionLevel::Off, false), Duration::ZERO);
        assert_eq!(transition_duration(MotionLevel::Full, true), Duration::ZERO);
        assert_eq!(
            transition_duration(MotionLevel::Reduced, true),
            Duration::ZERO
        );
    }

    #[test]
    fn palette_transition_samples_and_finishes_cleanly() {
        let light = Palette::for_appearance(Appearance::Light, ThemePreset::WarmPaper);
        let dark = Palette::for_appearance(Appearance::Dark, ThemePreset::WarmPaper);
        let start = Instant::now();
        let tr = PaletteTransition {
            from: light,
            to: dark,
            started_at: start,
            duration: Duration::from_millis(200),
        };

        let (p0, done0) = tr.sample_at(start);
        assert!(!done0);
        assert!(palette_approx_eq(&p0, &light));

        let (pm, donem) = tr.sample_at(start + Duration::from_millis(100));
        assert!(!donem);
        assert!(pm.stage.l < light.stage.l && pm.stage.l > dark.stage.l);

        let (p1, done1) = tr.sample_at(start + Duration::from_millis(200));
        assert!(done1);
        assert!(palette_approx_eq(&p1, &dark));
    }
}
