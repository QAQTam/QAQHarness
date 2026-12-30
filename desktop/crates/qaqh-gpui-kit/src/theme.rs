//! 主题(DESIGN LAW v3.0 · v5.0.0):
//! 双风格预设(WarmPaper 暖纸工作台 / PureStudio 纯白极简) × 亮/暗基线。
//! 彻底去除冷紫蓝塑料色,采用中性石墨/暖纸/微细描边体系。

use gpui_kit::App;
use gpui_kit::Global;
use gpui_kit::Hsla;
use gpui_kit::SharedString;
use gpui_kit::WindowAppearance;
use gpui_kit::hsla;
use gpui_kit::rgb;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl From<WindowAppearance> for Appearance {
    fn from(value: WindowAppearance) -> Self {
        match value {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
        }
    }
}

/// 主题模式:跟随系统外观,或固定亮/暗(真值存于 settings,主题只持快照)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "亮色",
            Self::Dark => "暗色",
        }
    }
}

/// 外观风格预设:WarmPaper(默认,暖米白纸感舞台) / PureStudio(纯白极简舞台)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreset {
    #[default]
    WarmPaper,
    PureStudio,
}

impl ThemePreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::WarmPaper => "暖纸工作台",
            Self::PureStudio => "纯白极简",
        }
    }
}

/// 语义色槽:UI 一律经此取色,禁止业务层写裸 rgb 常量。
#[derive(Clone, Copy)]
pub struct Palette {
    /// L0 外围半透明材质底槽(透出 Win11 Mica)。
    pub chrome: Hsla,
    /// L1 完全不透明悬浮主舞台底色。
    pub stage: Hsla,
    /// L2 柔和次级面板(轨迹组卡、代码块头、设置左导航)。
    pub surface_subtle: Hsla,
    /// 极柔结构细边。
    pub border_subtle: Hsla,
    /// 暗色顶部镜面高光线 / 亮色顶边提亮。
    pub specular: Hsla,
    /// 投影墨色基调。
    pub shadow_ink: Hsla,
    /// 主强调色(深石墨/近黑/亮白)悬停态。
    pub accent_hover: Hsla,
    /// 主强调色柔和透明底。
    pub accent_soft: Hsla,
    /// 主强调色上的前景色(亮色纯白 / 暗色深黑)。
    pub on_accent: Hsla,
    /// 模态弹窗背景压暗遮罩。
    pub scrim: Hsla,
    /// MD3E 柔和 tonal 容器底(连体胶囊次主按钮 / 授权徽章底)。
    pub tonal: Hsla,
    /// MD3E tonal 容器悬停态。
    pub tonal_hover: Hsla,
    /// MD3E tonal 容器前景色。
    pub tonal_fg: Hsla,
    /// 底部停靠授权卡片的克制细边。
    pub consent_edge: Hsla,

    pub bg: Hsla,
    pub panel: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub dim: Hsla,
    pub faint: Hsla,
    pub accent: Hsla,
    pub accent_bg: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    pub bubble: Hsla,
    pub card: Hsla,
    pub card_hover: Hsla,
    pub warn_bg: Hsla,
    pub btn: Hsla,
    pub btn_hover: Hsla,
    pub code_bg: Hsla,
    /// 行内代码微色差前景色(与正文 text 拉开层次)。
    pub code_fg: Hsla,
    /// 文本拖选半透明底色(叠于舞台/代码块之下)。
    pub selection_wash: Hsla,
    /// 语法高亮槽(M5):keyword/string/number(function)/type/comment。
    pub syn_keyword: Hsla,
    pub syn_string: Hsla,
    pub syn_number: Hsla,
    pub syn_function: Hsla,
    pub syn_type: Hsla,
    pub syn_comment: Hsla,
}

impl Palette {
    pub fn for_appearance(appearance: Appearance, preset: ThemePreset) -> Self {
        match appearance {
            Appearance::Light => Self::light(preset),
            Appearance::Dark => Self::dark(preset),
        }
    }

    fn dark(preset: ThemePreset) -> Self {
        let bg: Hsla = rgb(0x111113).into();
        let accent: Hsla = rgb(0xf4f4f5).into();
        let (
            stage,
            card,
            card_hover,
            surface_subtle,
            bubble,
            btn,
            btn_hover,
            selected,
            code_bg,
            tonal,
            tonal_hover,
        ) = match preset {
            ThemePreset::WarmPaper => (
                rgb(0x191816).into(),
                rgb(0x21201d).into(),
                rgb(0x292824).into(),
                rgb(0x22211e).into(),
                rgb(0x272521).into(),
                rgb(0x292723).into(),
                rgb(0x34312c).into(),
                rgb(0x2b2924).into(),
                rgb(0x262420).into(),
                rgb(0x2d2b27).into(),
                rgb(0x383530).into(),
            ),
            ThemePreset::PureStudio => (
                rgb(0x161619).into(),
                rgb(0x1e1e22).into(),
                rgb(0x26262b).into(),
                rgb(0x1c1c20).into(),
                rgb(0x252529).into(),
                rgb(0x27272b).into(),
                rgb(0x323237).into(),
                rgb(0x29292d).into(),
                rgb(0x25252a).into(),
                rgb(0x2a2a30).into(),
                rgb(0x35353c).into(),
            ),
        };
        Self {
            chrome: Hsla { a: 0.84, ..bg },
            stage,
            surface_subtle,
            border_subtle: hsla(0., 0., 1.0, 0.08),
            specular: hsla(0., 0., 1.0, 0.06),
            shadow_ink: hsla(0., 0., 0.0, 0.36),
            accent_hover: rgb(0xd4d4d8).into(),
            accent_soft: hsla(0., 0., 1.0, 0.10),
            on_accent: rgb(0x111114).into(),
            scrim: hsla(0., 0., 0.0, 0.54),
            tonal,
            tonal_hover,
            tonal_fg: rgb(0xf4f4f5).into(),
            consent_edge: hsla(0., 0., 1.0, 0.16),

            bg,
            panel: rgb(0x141416).into(),
            border: hsla(0., 0., 1.0, 0.14),
            text: rgb(0xf4f4f5).into(),
            dim: rgb(0xa1a1aa).into(),
            faint: rgb(0x71717a).into(),
            accent,
            accent_bg: rgb(0x2a2a2e).into(),
            hover: hsla(0., 0., 1.0, 0.06),
            selected,
            ok: rgb(0x34d399).into(),
            warn: rgb(0xf59e0b).into(),
            bad: rgb(0xf87171).into(),
            bubble,
            card,
            card_hover,
            warn_bg: rgb(0x2a2113).into(),
            btn,
            btn_hover,
            code_bg,
            code_fg: rgb(0xcbd5e1).into(),
            selection_wash: hsla(215. / 360., 0.80, 0.58, 0.30),
            syn_keyword: rgb(0xc792ea).into(),
            syn_string: rgb(0xa3e635).into(),
            syn_number: rgb(0xf78c6c).into(),
            syn_function: rgb(0x82aaff).into(),
            syn_type: rgb(0xffcb6b).into(),
            syn_comment: rgb(0x71717a).into(),
        }
    }

    fn light(preset: ThemePreset) -> Self {
        let (
            bg,
            stage,
            card,
            card_hover,
            surface_subtle,
            panel,
            accent,
            accent_hover,
            accent_bg,
            selected,
            bubble,
            btn,
            btn_hover,
            code_bg,
            tonal,
            tonal_hover,
        ) = match preset {
            ThemePreset::WarmPaper => (
                rgb(0xf4f4f6).into(),
                rgb(0xf6f5f0).into(),
                rgb(0xffffff).into(),
                rgb(0xfaf9f5).into(),
                rgb(0xefede7).into(),
                rgb(0xf4f4f6).into(),
                rgb(0x18181b).into(),
                rgb(0x27272a).into(),
                rgb(0xeaeae6).into(),
                rgb(0xe8e7e2).into(),
                rgb(0xedece6).into(),
                rgb(0xedece7).into(),
                rgb(0xe3e2dc).into(),
                rgb(0xeae9e2).into(),
                rgb(0xe8e6df).into(),
                rgb(0xdedbd2).into(),
            ),
            ThemePreset::PureStudio => (
                rgb(0xf6f6f7).into(),
                rgb(0xffffff).into(),
                rgb(0xffffff).into(),
                rgb(0xf7f7f8).into(),
                rgb(0xf4f4f6).into(),
                rgb(0xf7f7f8).into(),
                rgb(0x111111).into(),
                rgb(0x27272a).into(),
                rgb(0xededef).into(),
                rgb(0xebebee).into(),
                rgb(0xf2f2f4).into(),
                rgb(0xefeff1).into(),
                rgb(0xe5e5e8).into(),
                rgb(0xf0f1f3).into(),
                rgb(0xeeeef1).into(),
                rgb(0xe3e3e8).into(),
            ),
        };
        Self {
            chrome: Hsla { a: 0.80, ..bg },
            stage,
            surface_subtle,
            border_subtle: hsla(0., 0., 0.09, 0.08),
            specular: hsla(0., 0., 1.0, 0.90),
            shadow_ink: hsla(0., 0., 0.08, 0.07),
            accent_hover,
            accent_soft: hsla(0., 0., 0.09, 0.07),
            on_accent: rgb(0xffffff).into(),
            scrim: hsla(0., 0., 0.04, 0.22),
            tonal,
            tonal_hover,
            tonal_fg: rgb(0x18181b).into(),
            consent_edge: hsla(0., 0., 0.09, 0.14),

            bg,
            panel,
            border: hsla(0., 0., 0.09, 0.14),
            text: rgb(0x18181b).into(),
            dim: rgb(0x52525b).into(),
            faint: rgb(0x8a8a93).into(),
            accent,
            accent_bg,
            hover: hsla(0., 0., 0.09, 0.045),
            selected,
            ok: rgb(0x15803d).into(),
            warn: rgb(0xb45309).into(),
            bad: rgb(0xdc2626).into(),
            bubble,
            card,
            card_hover,
            warn_bg: rgb(0xfef7ec).into(),
            btn,
            btn_hover,
            code_bg,
            code_fg: rgb(0x334155).into(),
            selection_wash: hsla(215. / 360., 0.80, 0.55, 0.20),
            syn_keyword: rgb(0x9333ea).into(),
            syn_string: rgb(0x15803d).into(),
            syn_number: rgb(0xb45309).into(),
            syn_function: rgb(0x2563eb).into(),
            syn_type: rgb(0xa16207).into(),
            syn_comment: rgb(0x8c95a8).into(),
        }
    }
}

struct ThemeState {
    appearance: Appearance,
    registry: crate::theme_pack::ThemeRegistry,
    active_theme_id: String,
    palette: Palette,
    target_palette: Palette,
    transition: Option<crate::theme_transition::PaletteTransition>,
    transition_gen: u64,
}

impl Global for ThemeState {}

fn effective_appearance(mode: ThemeMode, system: Appearance) -> Appearance {
    match mode {
        ThemeMode::System => system,
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    }
}

/// 依据注册表、外观模式与文字保护遮罩计算最终生效色板。
/// 当主题包含背景贴图层且贴图强度 > 0 时,自动按 `background_scrim` 调制 `stage`/`chrome` 透明度,
/// 让分层 SVG/PNG 柔和透出且不伤正文可读性;无贴图主题保持 `stage` 100% 不透明。
fn resolve_palette_for_settings(
    registry: &crate::theme_pack::ThemeRegistry,
    system: Appearance,
    settings: &crate::settings::AppearanceContent,
) -> (String, Palette) {
    let theme_id = settings.effective_theme_id();
    let def = registry.resolve(&theme_id);
    let eff_app = effective_appearance(settings.theme_mode, system);
    let mut palette = def.resolve_palette(eff_app);
    if def.background.has_layers() && settings.background_opacity > 0.005 {
        let scrim = settings.background_scrim.clamp(0.25, 1.0);
        palette.stage.a = scrim;
        palette.chrome.a = (scrim - 0.18).clamp(0.15, 0.85);
    }
    (def.id.clone(), palette)
}

/// 启动初始化(须在 settings::init 与 gpui_kit::init 之后)。
pub fn init(cx: &mut App) {
    let appearance = Appearance::from(cx.window_appearance());
    let app_settings = crate::settings::get(cx).appearance.clone();
    let registry = crate::theme_pack::ThemeRegistry::load_default();
    let (active_theme_id, palette) =
        resolve_palette_for_settings(&registry, appearance, &app_settings);
    cx.set_global(ThemeState {
        appearance,
        registry,
        active_theme_id,
        palette,
        target_palette: palette,
        transition: None,
        transition_gen: 0,
    });
    crate::fonts::init(cx);
    sync_component_theme(cx);
}

fn spawn_transition_loop(generation: u64, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(crate::theme_transition::TRANSITION_FRAME_INTERVAL)
                .await;
            let keep_going = cx.update(|cx| {
                let (next_palette, finished) = {
                    let state = cx.global_mut::<ThemeState>();
                    if state.transition_gen != generation {
                        return false;
                    }
                    let Some(tr) = state.transition.as_ref() else {
                        return false;
                    };
                    tr.sample_at(std::time::Instant::now())
                };
                let (applied_palette, light_target) = {
                    let state = cx.global_mut::<ThemeState>();
                    if finished {
                        state.palette = state.target_palette;
                        state.transition = None;
                    } else {
                        state.palette = next_palette;
                    }
                    (state.palette, state.target_palette.bg.l > 0.5)
                };
                gpui_kit::component::Theme::update(cx, |theme| {
                    apply_component_colors(&mut theme.colors, applied_palette, light_target);
                });
                !finished
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

fn commit_palette_change(active_theme_id: String, new_target: Palette, cx: &mut App) {
    let motion_level = crate::settings::get(cx).appearance.motion_level;
    let duration = crate::theme_transition::transition_duration(motion_level, cx.reduce_motion());
    let spawn_gen = {
        let state = cx.global_mut::<ThemeState>();
        state.active_theme_id = active_theme_id;
        let target_changed =
            !crate::theme_transition::palette_approx_eq(&state.target_palette, &new_target);
        if duration.is_zero() {
            state.transition_gen = state.transition_gen.wrapping_add(1);
            state.transition = None;
            state.palette = new_target;
            state.target_palette = new_target;
            None
        } else if target_changed {
            let from = state.palette;
            state.target_palette = new_target;
            state.transition = Some(crate::theme_transition::PaletteTransition {
                from,
                to: new_target,
                started_at: std::time::Instant::now(),
                duration,
            });
            state.transition_gen = state.transition_gen.wrapping_add(1);
            Some(state.transition_gen)
        } else {
            None
        }
    };
    sync_component_theme(cx);
    if let Some(generation) = spawn_gen {
        spawn_transition_loop(generation, cx);
    } else {
        cx.refresh_windows();
    }
}

/// 设置的 theme_mode 变化时重选色板并刷新窗口。
pub fn apply_mode(mode: ThemeMode, cx: &mut App) {
    let mut appearance_settings = crate::settings::get(cx).appearance.clone();
    appearance_settings.theme_mode = mode;
    apply_settings(&appearance_settings, cx);
}

/// 兼容入口:主题模式或风格预设变化时统一重算色板。
pub fn apply_appearance(mode: ThemeMode, preset: ThemePreset, cx: &mut App) {
    let mut appearance_settings = crate::settings::get(cx).appearance.clone();
    appearance_settings.theme_mode = mode;
    appearance_settings.theme_preset = preset;
    apply_settings(&appearance_settings, cx);
}

/// 外观设置变化时统一重算色板、同步组件库与动效偏好并刷新窗口。
pub fn apply_settings(appearance_settings: &crate::settings::AppearanceContent, cx: &mut App) {
    let (active_theme_id, palette) = {
        let state = cx.global::<ThemeState>();
        resolve_palette_for_settings(&state.registry, state.appearance, appearance_settings)
    };
    commit_palette_change(active_theme_id, palette, cx);
}

/// 重扫本地外部主题目录并清空离屏贴图缓存。
pub fn reload_themes(cx: &mut App) {
    crate::backdrop::clear_cache();
    let appearance_settings = crate::settings::get(cx).appearance.clone();
    let registry = crate::theme_pack::ThemeRegistry::load_default();
    let (active_theme_id, palette) = {
        let state = cx.global_mut::<ThemeState>();
        state.registry = registry;
        resolve_palette_for_settings(&state.registry, state.appearance, &appearance_settings)
    };
    commit_palette_change(active_theme_id, palette, cx);
}

/// 系统外观变化:更新快照;设置模式为 System 时重选色板。
pub fn system_appearance_changed(appearance: WindowAppearance, cx: &mut App) {
    let app_settings = crate::settings::get(cx).appearance.clone();
    let (active_theme_id, palette) = {
        let state = cx.global_mut::<ThemeState>();
        state.appearance = appearance.into();
        resolve_palette_for_settings(&state.registry, state.appearance, &app_settings)
    };
    commit_palette_change(active_theme_id, palette, cx);
}

/// 把本仓中性色板映射进 gpui-component 全局主题,并同步动效降级偏好。
pub fn sync_component_theme(cx: &mut App) {
    let appearance_settings = crate::settings::get(cx).appearance.clone();
    let target_dark = cx.target_colors().bg.l <= 0.5;
    let current_dark = gpui_kit::component::Theme::global(cx).mode.is_dark();
    if current_dark != target_dark {
        match appearance_settings.theme_mode {
            ThemeMode::System => gpui_kit::component::Theme::sync_system_appearance(None, cx),
            ThemeMode::Light => gpui_kit::component::Theme::change(
                gpui_kit::component::ThemeMode::Light,
                None,
                cx,
            ),
            ThemeMode::Dark => gpui_kit::component::Theme::change(
                gpui_kit::component::ThemeMode::Dark,
                None,
                cx,
            ),
        }
    }
    let motion_level = appearance_settings.motion_level;
    gpui_kit::base::set_reduce_motion_preference(
        match motion_level {
            crate::settings::MotionLevel::Off => gpui_kit::base::ReduceMotionPreference::Reduce,
            crate::settings::MotionLevel::Full | crate::settings::MotionLevel::Reduced => {
                gpui_kit::base::ReduceMotionPreference::System
            }
        },
        cx,
    );
    let p = *cx.colors();
    let light_target = !target_dark;
    let typography = &crate::settings::get(cx).typography;
    let custom_ui_font = typography.ui_font_family.trim().to_owned();
    let ui_font_size = typography.ui_font_size;
    let ui_font = if custom_ui_font.is_empty() {
        crate::fonts::ui_font_family()
    } else {
        SharedString::from(custom_ui_font)
    };
    let mono_font = crate::fonts::mono_font_family();
    gpui_kit::component::Theme::update(cx, |theme| {
        theme.font_family = ui_font;
        theme.mono_font_family = mono_font;
        // gpui-component 的 Root 每帧用 cx.theme().font_size 重置 window rem_size
        theme.font_size = px_val(ui_font_size);
        theme.radius = px_val(crate::kit::RADIUS_CONTROL);
        theme.radius_lg = px_val(crate::kit::RADIUS_CARD);
        theme.shadow = true;
        theme.focus_ring = true;

        // 对齐 gpui-component MotionTokens 与本仓三档动效策略
        let m = &mut theme.motion;
        match motion_level {
            crate::settings::MotionLevel::Full => {
                m.duration_fast = std::time::Duration::from_millis(120);
                m.duration_normal = std::time::Duration::from_millis(180);
                m.duration_slow = std::time::Duration::from_millis(260);
                m.spring_control = gpui_kit::base::Spring::new(std::time::Duration::from_millis(180));
                m.spring_move = gpui_kit::base::Spring::new(std::time::Duration::from_millis(260))
                    .with_damping(0.88)
                    .with_epsilon(0.1);
            }
            crate::settings::MotionLevel::Reduced => {
                m.duration_fast = std::time::Duration::from_millis(70);
                m.duration_normal = std::time::Duration::from_millis(100);
                m.duration_slow = std::time::Duration::from_millis(140);
                m.spring_control = gpui_kit::base::Spring::new(std::time::Duration::from_millis(110))
                    .with_damping(1.0);
                m.spring_move = gpui_kit::base::Spring::new(std::time::Duration::from_millis(140))
                    .with_damping(1.0)
                    .with_epsilon(0.2);
            }
            crate::settings::MotionLevel::Off => {
                m.duration_fast = std::time::Duration::ZERO;
                m.duration_normal = std::time::Duration::ZERO;
                m.duration_slow = std::time::Duration::ZERO;
                m.spring_control =
                    gpui_kit::base::Spring::new(std::time::Duration::ZERO).with_travel(false);
                m.spring_move =
                    gpui_kit::base::Spring::new(std::time::Duration::ZERO).with_travel(false);
            }
        }

        apply_component_colors(&mut theme.colors, p, light_target);
    });
}

fn apply_component_colors(
    c: &mut gpui_kit::component::ThemeColor,
    p: Palette,
    light_theme: bool,
) {
    let shift = |color: Hsla, delta: f32| Hsla {
        l: (color.l + delta).clamp(0., 1.),
        ..color
    };
    let alpha = |color: Hsla, a: f32| Hsla { a, ..color };
    let bg_l = p.bg.l.clamp(0.0, 1.0);
    let danger_step = if light_theme { -0.06 } else { 0.06 };
    let info_color = p.syn_function;

    // 基础表面与文本
    c.background = p.stage;
    c.foreground = p.text;
    c.border = p.border;
    c.input = p.border;
    c.ring = alpha(p.accent, 0.45);
    c.caret = p.accent;
    c.overlay = p.scrim;
    c.popover = p.card;
    c.popover_foreground = p.text;
    c.muted = p.surface_subtle;
    c.muted_foreground = p.dim;
    c.skeleton = alpha(p.text, 0.11 - 0.03 * bg_l);
    c.accordion = p.surface_subtle;
    c.group_box = p.card;
    c.group_box_foreground = p.text;
    c.description_list_label = p.surface_subtle;
    c.description_list_label_foreground = p.dim;
    c.drag_border = p.accent;
    c.drop_target = p.accent_soft;

    // 交互强调色
    c.accent = p.hover;
    c.accent_foreground = p.text;
    c.primary = p.accent;
    c.primary_foreground = p.on_accent;
    c.primary_hover = p.accent_hover;
    c.primary_active = shift(p.accent_hover, -0.04);
    c.secondary = p.btn;
    c.secondary_foreground = p.text;
    c.secondary_hover = p.btn_hover;
    c.secondary_active = shift(p.btn_hover, if light_theme { -0.03 } else { 0.03 });

    // 语义状态色
    c.danger = p.bad;
    c.danger_foreground = rgb(0xffffff).into();
    c.danger_hover = shift(p.bad, danger_step);
    c.danger_active = shift(p.bad, danger_step * 1.5);
    c.success = p.ok;
    c.success_foreground = rgb(0xffffff).into();
    c.success_hover = shift(p.ok, danger_step);
    c.success_active = shift(p.ok, danger_step * 1.5);
    c.warning = p.warn;
    c.warning_foreground = rgb(0x18181b).into();
    c.warning_hover = shift(p.warn, danger_step);
    c.warning_active = shift(p.warn, danger_step * 1.5);
    c.info = info_color;
    c.info_foreground = rgb(0xffffff).into();
    c.info_hover = shift(info_color, danger_step);
    c.info_active = shift(info_color, danger_step * 1.5);
    c.link = info_color;
    c.link_hover = shift(info_color, danger_step);
    c.link_active = shift(info_color, danger_step * 1.5);
    c.selection = p.selection_wash;

    // 列表、命令面板与表格
    c.list = p.card;
    c.list_hover = p.hover;
    c.list_active = p.selected;
    c.list_active_border = alpha(p.accent, 0.28);
    c.list_even = p.surface_subtle;
    c.list_head = p.surface_subtle;
    c.list_highlight_foreground = p.accent;
    c.table = p.card;
    c.table_head = p.surface_subtle;
    c.table_head_foreground = p.dim;
    c.table_foot = p.surface_subtle;
    c.table_foot_foreground = p.dim;
    c.table_hover = p.hover;
    c.table_active = p.selected;
    c.table_active_border = alpha(p.accent, 0.28);
    c.table_even = alpha(p.surface_subtle, 0.55);
    c.table_row_border = p.border_subtle;

    // 控件（Switch / Slider / Progress / Scrollbar）
    c.switch = crate::theme_transition::mix_color(
        rgb(0x63636b).into(),
        rgb(0xd4d4d8).into(),
        bg_l,
    );
    c.switch_thumb = p.on_accent;
    c.progress_bar = p.accent;
    c.slider_bar = p.accent;
    c.slider_thumb = p.card;
    c.scrollbar = gpui_kit::transparent_black();
    c.scrollbar_thumb = alpha(p.text, 0.24 - 0.02 * bg_l);
    c.scrollbar_thumb_hover = alpha(p.text, 0.40 - 0.02 * bg_l);

    // 外壳（TitleBar / Sidebar / TabBar / StatusBar）
    c.title_bar = gpui_kit::transparent_black();
    c.title_bar_border = gpui_kit::transparent_black();
    c.status_bar = p.surface_subtle;
    c.status_bar_border = p.border_subtle;
    c.sidebar = p.chrome;
    c.sidebar_foreground = p.text;
    c.sidebar_border = p.border_subtle;
    c.sidebar_accent = p.selected;
    c.sidebar_accent_foreground = p.text;
    c.sidebar_primary = p.accent;
    c.sidebar_primary_foreground = p.on_accent;
    c.tab = gpui_kit::transparent_black();
    c.tab_foreground = p.dim;
    c.tab_active = p.card;
    c.tab_active_foreground = p.text;
    c.tab_bar = p.surface_subtle;
    c.tab_bar_segmented = p.surface_subtle;

    // 按钮族
    c.button = p.btn;
    c.button_foreground = p.text;
    c.button_hover = p.btn_hover;
    c.button_active = shift(p.btn_hover, if light_theme { -0.03 } else { 0.03 });
    c.button_primary = p.accent;
    c.button_primary_foreground = p.on_accent;
    c.button_primary_hover = p.accent_hover;
    c.button_primary_active = shift(p.accent_hover, -0.04);
    c.button_secondary = p.btn;
    c.button_secondary_hover = p.btn_hover;
    c.button_secondary_active = shift(p.btn_hover, if light_theme { -0.03 } else { 0.03 });
    c.button_secondary_foreground = p.text;
    c.button_danger = p.bad;
    c.button_danger_foreground = rgb(0xffffff).into();
    c.button_danger_hover = shift(p.bad, danger_step);
    c.button_danger_active = shift(p.bad, danger_step * 1.5);
    c.button_info = info_color;
    c.button_info_foreground = rgb(0xffffff).into();
    c.button_info_hover = shift(info_color, danger_step);
    c.button_info_active = shift(info_color, danger_step * 1.5);
    c.button_success = p.ok;
    c.button_success_foreground = rgb(0xffffff).into();
    c.button_success_hover = shift(p.ok, danger_step);
    c.button_success_active = shift(p.ok, danger_step * 1.5);
    c.button_warning = p.warn;
    c.button_warning_foreground = rgb(0x18181b).into();
    c.button_warning_hover = shift(p.warn, danger_step);
    c.button_warning_active = shift(p.warn, danger_step * 1.5);

    // 图表与基础色相（供 Chart / Badge / Diff / Tag 使用）
    c.chart_1 = info_color;
    c.chart_2 = p.ok;
    c.chart_3 = p.warn;
    c.chart_4 = p.syn_keyword;
    c.chart_5 = p.syn_number;
    c.chart_grid = p.border_subtle;
    c.red = p.bad;
    c.red_light = alpha(p.bad, 0.16);
    c.green = p.ok;
    c.green_light = alpha(p.ok, 0.16);
    c.blue = info_color;
    c.blue_light = alpha(info_color, 0.16);
    c.yellow = p.warn;
    c.yellow_light = alpha(p.warn, 0.16);
    c.magenta = p.syn_keyword;
    c.magenta_light = alpha(p.syn_keyword, 0.16);
    c.cyan = p.syn_type;
    c.cyan_light = alpha(p.syn_type, 0.16);
}

fn px_val(v: f32) -> gpui_kit::Pixels {
    gpui_kit::px(v)
}

pub trait ActiveTheme {
    fn colors(&self) -> &Palette;
    /// 目标色板:过渡动画期间指向终点色板,供 Diff/高亮缓存避免每帧重建。
    fn target_colors(&self) -> &Palette;
    /// 当前是否正处于暗/亮或主题配色平滑过渡窗口内。
    fn is_theme_transitioning(&self) -> bool;
    fn theme_mode(&self) -> ThemeMode;
    fn theme_preset(&self) -> ThemePreset;
    fn active_theme(&self) -> &crate::theme_pack::ThemeDefinition;
    fn theme_registry(&self) -> &crate::theme_pack::ThemeRegistry;
    fn effective_appearance(&self) -> Appearance;
}

impl ActiveTheme for App {
    fn colors(&self) -> &Palette {
        &self.global::<ThemeState>().palette
    }

    fn target_colors(&self) -> &Palette {
        &self.global::<ThemeState>().target_palette
    }

    fn is_theme_transitioning(&self) -> bool {
        self.global::<ThemeState>().transition.is_some()
    }

    fn theme_mode(&self) -> ThemeMode {
        crate::settings::get(self).appearance.theme_mode
    }

    fn theme_preset(&self) -> ThemePreset {
        crate::settings::get(self).appearance.theme_preset
    }

    fn active_theme(&self) -> &crate::theme_pack::ThemeDefinition {
        let state = self.global::<ThemeState>();
        state.registry.resolve(&state.active_theme_id)
    }

    fn theme_registry(&self) -> &crate::theme_pack::ThemeRegistry {
        &self.global::<ThemeState>().registry
    }

    fn effective_appearance(&self) -> Appearance {
        let state = self.global::<ThemeState>();
        let mode = crate::settings::get(self).appearance.theme_mode;
        effective_appearance(mode, state.appearance)
    }
}

/// 终端与只读 ANSI 执行输出面板的 16 色调色板与底前景色/光标/选区色。
#[derive(Clone, Copy)]
pub struct TerminalPalette {
    pub bg: Hsla,
    pub fg: Hsla,
    pub cursor: Hsla,
    pub cursor_text: Hsla,
    pub selection_bg: Hsla,
    pub ansi16: [u32; 16],
}

const ANSI16_DARK_VSCODE: [u32; 16] = [
    0x000000FF, 0xCD3131FF, 0x0DBC79FF, 0xE5E510FF, 0x2472C8FF, 0xBC3FBCFF, 0x11A8CDFF,
    0xE5E5E5FF, 0x666666FF, 0xF14C4CFF, 0x23D18BFF, 0xF5F543FF, 0x3B8EEAFF, 0xD670D6FF,
    0x29B8DBFF, 0xFFFFFFFF,
];

const ANSI16_LIGHT_READABLE: [u32; 16] = [
    0x1F2024FF, 0xC62828FF, 0x1E7E46FF, 0x9C6500FF, 0x1E5EB6FF, 0x8E3B9CFF, 0x0E7490FF,
    0x5A5D65FF, 0x71757EFF, 0xDC2626FF, 0x16A34AFF, 0xB45309FF, 0x2563EBFF, 0x9333EAFF,
    0x0891B2FF, 0x18191DFF,
];

const ANSI16_ONE_DARK: [u32; 16] = [
    0x282C34FF, 0xE06C75FF, 0x98C379FF, 0xE5C07BFF, 0x61AFEEFF, 0xC678DDFF, 0x56B6C2FF,
    0xABB2BFFF, 0x5C6370FF, 0xE06C75FF, 0x98C379FF, 0xD19A66FF, 0x61AFEEFF, 0xC678DDFF,
    0x56B6C2FF, 0xFFFFFFFF,
];

const ANSI16_TOKYO_NIGHT: [u32; 16] = [
    0x15161EFF, 0xF7768EFF, 0x9ECE6AFF, 0xE0AF68FF, 0x7AA2F7FF, 0xBB9AF7FF, 0x7DCFFFFF,
    0xA9B1D6FF, 0x414868FF, 0xF7768EFF, 0x9ECE6AFF, 0xE0AF68FF, 0x7AA2F7FF, 0xBB9AF7FF,
    0x7DCFFFFF, 0xC0CAF5FF,
];

pub fn terminal_palette(
    scheme: crate::settings::TerminalScheme,
    t: &Palette,
) -> TerminalPalette {
    use crate::settings::TerminalScheme;
    match scheme {
        TerminalScheme::Auto => {
            let dark = t.code_bg.l < 0.5;
            TerminalPalette {
                bg: t.code_bg,
                fg: t.text,
                cursor: t.accent,
                cursor_text: t.code_bg,
                selection_bg: if dark {
                    hsla(0.58, 0.70, 0.60, 0.28)
                } else {
                    hsla(0.58, 0.72, 0.50, 0.22)
                },
                ansi16: if dark {
                    ANSI16_DARK_VSCODE
                } else {
                    ANSI16_LIGHT_READABLE
                },
            }
        }
        TerminalScheme::Obsidian => TerminalPalette {
            bg: rgb(0x121417).into(),
            fg: rgb(0xE4E6EB).into(),
            cursor: rgb(0xE4E6EB).into(),
            cursor_text: rgb(0x121417).into(),
            selection_bg: hsla(0.58, 0.70, 0.60, 0.28),
            ansi16: ANSI16_DARK_VSCODE,
        },
        TerminalScheme::OneDark => TerminalPalette {
            bg: rgb(0x1E2127).into(),
            fg: rgb(0xABB2BF).into(),
            cursor: rgb(0x528BFF).into(),
            cursor_text: rgb(0x1E2127).into(),
            selection_bg: hsla(0.60, 0.65, 0.58, 0.30),
            ansi16: ANSI16_ONE_DARK,
        },
        TerminalScheme::TokyoNight => TerminalPalette {
            bg: rgb(0x1A1B26).into(),
            fg: rgb(0xC0CAF5).into(),
            cursor: rgb(0xC0CAF5).into(),
            cursor_text: rgb(0x1A1B26).into(),
            selection_bg: hsla(0.62, 0.65, 0.62, 0.28),
            ansi16: ANSI16_TOKYO_NIGHT,
        },
        TerminalScheme::WarmPaper => TerminalPalette {
            bg: rgb(0xF8F7F4).into(),
            fg: rgb(0x1F2024).into(),
            cursor: rgb(0x18181B).into(),
            cursor_text: rgb(0xF8F7F4).into(),
            selection_bg: hsla(0.58, 0.72, 0.50, 0.20),
            ansi16: ANSI16_LIGHT_READABLE,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::AppearanceContent;
    use crate::theme_pack::{BUILTIN_CHRISTMAS_HEARTH, BUILTIN_WARM_PAPER, ThemeRegistry};

    #[test]
    fn scrim_modulates_layered_theme_without_affecting_plain_presets() {
        let reg = ThemeRegistry::default();

        // 无贴图主题保持 stage 完全不透明
        let plain = AppearanceContent {
            theme_id: BUILTIN_WARM_PAPER.to_owned(),
            background_scrim: 0.80,
            ..AppearanceContent::default()
        };
        let (id, p_plain) = resolve_palette_for_settings(&reg, Appearance::Dark, &plain);
        assert_eq!(id, BUILTIN_WARM_PAPER);
        assert!((p_plain.stage.a - 1.0).abs() < 0.001);

        // 圣诞分层贴图主题按 scrim 调制 stage 与 chrome 透明度,保护正文可读性
        let xmas = AppearanceContent {
            theme_id: BUILTIN_CHRISTMAS_HEARTH.to_owned(),
            background_opacity: 0.85,
            background_scrim: 0.40,
            ..AppearanceContent::default()
        };
        let (id, p_xmas) = resolve_palette_for_settings(&reg, Appearance::Dark, &xmas);
        assert_eq!(id, BUILTIN_CHRISTMAS_HEARTH);
        assert!((p_xmas.stage.a - 0.40).abs() < 0.001);
        assert!(p_xmas.chrome.a < p_xmas.stage.a);
    }

    #[test]
    fn sync_component_theme_updates_font_size_for_root_rem() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "qaqh-theme-font-size-test-{}",
            std::process::id()
        ));
        let tmp_path = tmp_dir.join("settings.json");
        let applied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let applied_out = applied.clone();

        gpui_kit::platform::headless().run(move |cx| {
            let mut content = crate::settings::SettingsContent::default();
            content.typography.ui_font_size = 18.0;
            crate::settings::init_for_test(cx, content, tmp_path);
            gpui_kit::init(cx);
            super::init(cx);
            let initial = gpui_kit::component::Theme::global(cx).font_size;

            crate::settings::update(cx, |s| s.typography.ui_font_size = 19.0);
            let after_update = gpui_kit::component::Theme::global(cx).font_size;

            super::apply_mode(ThemeMode::Dark, cx);
            let after_mode = gpui_kit::component::Theme::global(cx).font_size;

            *applied_out.lock().expect("lock") = Some((initial, after_update, after_mode));
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });

        let _ = std::fs::remove_dir_all(&tmp_dir);
        let (initial, after_update, after_mode) = applied.lock().expect("lock").expect("ran");
        assert_eq!(initial, px_val(18.0));
        assert_eq!(after_update, px_val(19.0));
        assert_eq!(after_mode, px_val(19.0));
    }

    #[test]
    fn sync_component_theme_maps_extended_tokens_and_motion_levels() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "qaqh-theme-extended-sync-test-{}",
            std::process::id()
        ));
        let tmp_path = tmp_dir.join("settings.json");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_out = captured.clone();

        gpui_kit::platform::headless().run(move |cx| {
            let mut content = crate::settings::SettingsContent::default();
            content.appearance.theme_id = crate::theme_pack::BUILTIN_SLATE_COBALT.to_owned();
            content.appearance.motion_level = crate::settings::MotionLevel::Full;
            crate::settings::init_for_test(cx, content, tmp_path);
            gpui_kit::init(cx);
            super::init(cx);

            let full_fast = gpui_kit::component::Theme::global(cx).motion.duration_fast;
            let skeleton_a = gpui_kit::component::Theme::global(cx).colors.skeleton.a;
            let chart_1 = gpui_kit::component::Theme::global(cx).colors.chart_1;
            let primary = gpui_kit::component::Theme::global(cx).colors.primary;

            crate::settings::update(cx, |s| {
                s.appearance.motion_level = crate::settings::MotionLevel::Off;
            });
            let off_fast = gpui_kit::component::Theme::global(cx).motion.duration_fast;

            *captured_out.lock().expect("lock") =
                Some((full_fast, off_fast, skeleton_a, chart_1, primary));
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });

        let _ = std::fs::remove_dir_all(&tmp_dir);
        let (full_fast, off_fast, skeleton_a, chart_1, primary) =
            captured.lock().expect("lock").expect("ran");
        assert_eq!(full_fast, std::time::Duration::from_millis(120));
        assert_eq!(off_fast, std::time::Duration::ZERO);
        assert!(skeleton_a > 0.05 && skeleton_a < 0.25);
        assert!(chart_1.a > 0.9);
        assert!(primary.s > 0.3, "slate-cobalt primary accent should carry saturation");
    }

    #[test]
    fn theme_mode_switch_starts_oklab_transition_and_respects_motion_off() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "qaqh-theme-transition-test-{}",
            std::process::id()
        ));
        let tmp_path = tmp_dir.join("settings.json");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_out = captured.clone();

        gpui_kit::platform::headless().run(move |cx| {
            let mut content = crate::settings::SettingsContent::default();
            content.appearance.theme_mode = ThemeMode::Light;
            content.appearance.motion_level = crate::settings::MotionLevel::Full;
            crate::settings::init_for_test(cx, content, tmp_path);
            gpui_kit::init(cx);
            super::init(cx);

            // 非色彩设置变更不应触发过渡动画
            crate::settings::update(cx, |s| s.typography.ui_font_size = 16.0);
            let after_font_transitioning = cx.is_theme_transitioning();

            // Isolate from host OS reduced-motion setting (CI Windows VMs disable animations).
            gpui_kit::base::set_reduce_motion_preference(
                gpui_kit::base::ReduceMotionPreference::Allow,
                cx,
            );
            // Light -> Dark (Full): 立即切目标色板,当前渲染色板仍停在亮色等待平滑插值
            super::apply_mode(ThemeMode::Dark, cx);
            let l2d_transitioning = cx.is_theme_transitioning();
            let l2d_current_bg_l = cx.colors().bg.l;
            let l2d_target_bg_l = cx.target_colors().bg.l;
            let l2d_comp_stage_l = gpui_kit::component::Theme::global(cx).colors.background.l;

            // MotionLevel::Off 必须立即落位并取消在途动画
            crate::settings::update(cx, |s| {
                s.appearance.motion_level = crate::settings::MotionLevel::Off;
                s.appearance.theme_mode = ThemeMode::Light;
            });
            let off_transitioning = cx.is_theme_transitioning();
            let off_current_bg_l = cx.colors().bg.l;
            let off_target_bg_l = cx.target_colors().bg.l;

            *captured_out.lock().expect("lock") = Some((
                after_font_transitioning,
                l2d_transitioning,
                l2d_current_bg_l,
                l2d_target_bg_l,
                l2d_comp_stage_l,
                off_transitioning,
                off_current_bg_l,
                off_target_bg_l,
            ));
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });

        let _ = std::fs::remove_dir_all(&tmp_dir);
        let (
            after_font_transitioning,
            l2d_transitioning,
            l2d_current_bg_l,
            l2d_target_bg_l,
            l2d_comp_stage_l,
            off_transitioning,
            off_current_bg_l,
            off_target_bg_l,
        ) = captured.lock().expect("lock").expect("ran");
        assert!(!after_font_transitioning, "font change must not start palette transition");
        assert!(l2d_transitioning, "Light->Dark under Full must start transition");
        assert!(l2d_current_bg_l > 0.8, "initial frame must start from Light bg, got {l2d_current_bg_l}");
        assert!(l2d_target_bg_l < 0.2, "target_colors must already point to Dark bg, got {l2d_target_bg_l}");
        assert!(l2d_comp_stage_l > 0.8, "component Theme background must not snap-flash to Dark, got {l2d_comp_stage_l}");
        assert!(!off_transitioning, "MotionLevel::Off must cancel transition");
        assert!((off_current_bg_l - off_target_bg_l).abs() < 1e-4, "MotionLevel::Off must snap immediately");
    }
}
