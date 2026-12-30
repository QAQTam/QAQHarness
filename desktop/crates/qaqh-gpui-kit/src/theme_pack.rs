//! 数据驱动主题引擎(Route B):
//! - 内置主题(`warm-paper` / `pure-studio` / `christmas-hearth`)与外部自定义主题
//!   (`~/.qaqh/desktop/themes/<id>/theme.json` 或 `themes/*.json`)统一走同一套模型;
//! - `PaletteOverrides` 允许外部主题只覆盖关心的语义槽,其余自动继承默认基线,避免缺槽导致不可读;
//! - `BackgroundSpec` 支持多层 SVG/PNG 贴图、独立锚点/填充模式/透明度/模糊度与亮暗条件过滤。

use std::path::{Component, Path, PathBuf};

use gpui_kit::{Hsla, rgba};
use serde::{Deserialize, Serialize};

use crate::theme::{Appearance, Palette, ThemePreset};

pub const BUILTIN_WARM_PAPER: &str = "warm-paper";
pub const BUILTIN_PURE_STUDIO: &str = "pure-studio";
pub const BUILTIN_SLATE_COBALT: &str = "slate-cobalt";
pub const BUILTIN_MOSS_INK: &str = "moss-ink";
pub const BUILTIN_AMBER_DUSK: &str = "amber-dusk";
pub const BUILTIN_CHRISTMAS_HEARTH: &str = "christmas-hearth";

/// 兼容旧 `ThemePreset` 枚举字符串并规范化主题 ID。
pub fn normalize_theme_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return BUILTIN_WARM_PAPER.to_owned();
    }
    match trimmed {
        "WarmPaper" | "warm_paper" | "warm-paper" => BUILTIN_WARM_PAPER.to_owned(),
        "PureStudio" | "pure_studio" | "pure-studio" => BUILTIN_PURE_STUDIO.to_owned(),
        "SlateCobalt" | "slate_cobalt" | "slate-cobalt" | "cobalt" => {
            BUILTIN_SLATE_COBALT.to_owned()
        }
        "MossInk" | "moss_ink" | "moss-ink" | "moss" => BUILTIN_MOSS_INK.to_owned(),
        "AmberDusk" | "amber_dusk" | "amber-dusk" | "amber" => BUILTIN_AMBER_DUSK.to_owned(),
        "ChristmasHearth" | "christmas_hearth" | "christmas-hearth" | "christmas" => {
            BUILTIN_CHRISTMAS_HEARTH.to_owned()
        }
        other => other.to_ascii_lowercase(),
    }
}

/// 外部主题存放目录:`~/.qaqh/desktop/themes`。
pub fn themes_dir() -> PathBuf {
    crate::settings::config_path()
        .parent()
        .map(|parent| parent.join("themes"))
        .unwrap_or_else(|| PathBuf::from("themes"))
}

/// 解析 `#RGB` / `#RRGGBB` / `#RRGGBBAA` 为 `Hsla`(零字符串切片,满足 clippy::string_slice = deny)。
pub fn parse_hex_hsla(input: &str) -> Option<Hsla> {
    let raw = input.trim();
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    let bytes = hex.as_bytes();
    let val = |b: u8| -> Option<u32> {
        match b {
            b'0'..=b'9' => Some(u32::from(b - b'0')),
            b'a'..=b'f' => Some(u32::from(b - b'a' + 10)),
            b'A'..=b'F' => Some(u32::from(b - b'A' + 10)),
            _ => None,
        }
    };
    let pair = |hi: u8, lo: u8| -> Option<u32> { Some((val(hi)? << 4) | val(lo)?) };

    let packed: u32 = match bytes {
        [r, g, b] => {
            let rr = pair(*r, *r)?;
            let gg = pair(*g, *g)?;
            let bb = pair(*b, *b)?;
            (rr << 24) | (gg << 16) | (bb << 8) | 0xFF
        }
        [r1, r2, g1, g2, b1, b2] => {
            let rr = pair(*r1, *r2)?;
            let gg = pair(*g1, *g2)?;
            let bb = pair(*b1, *b2)?;
            (rr << 24) | (gg << 16) | (bb << 8) | 0xFF
        }
        [r1, r2, g1, g2, b1, b2, a1, a2] => {
            let rr = pair(*r1, *r2)?;
            let gg = pair(*g1, *g2)?;
            let bb = pair(*b1, *b2)?;
            let aa = pair(*a1, *a2)?;
            (rr << 24) | (gg << 16) | (bb << 8) | aa
        }
        _ => return None,
    };
    Some(rgba(packed).into())
}

/// 校验外部主题的贴图相对路径,拒绝绝对路径与 `..` 目录穿越。
pub fn resolve_safe_asset_path(base_dir: &Path, relative: &str) -> Option<PathBuf> {
    let trimmed = relative.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return None;
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(base_dir.join(rel))
}

/// 语义色槽增量覆写(全部字段可选,未指定时沿用基线色板)。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteOverrides {
    pub chrome: Option<String>,
    pub stage: Option<String>,
    pub surface_subtle: Option<String>,
    pub border_subtle: Option<String>,
    pub specular: Option<String>,
    pub shadow_ink: Option<String>,
    pub accent_hover: Option<String>,
    pub accent_soft: Option<String>,
    pub on_accent: Option<String>,
    pub scrim: Option<String>,
    pub tonal: Option<String>,
    pub tonal_hover: Option<String>,
    pub tonal_fg: Option<String>,
    pub consent_edge: Option<String>,

    pub bg: Option<String>,
    pub panel: Option<String>,
    pub border: Option<String>,
    pub text: Option<String>,
    pub dim: Option<String>,
    pub faint: Option<String>,
    pub accent: Option<String>,
    pub accent_bg: Option<String>,
    pub hover: Option<String>,
    pub selected: Option<String>,
    pub ok: Option<String>,
    pub warn: Option<String>,
    pub bad: Option<String>,
    pub bubble: Option<String>,
    pub card: Option<String>,
    pub card_hover: Option<String>,
    pub warn_bg: Option<String>,
    pub btn: Option<String>,
    pub btn_hover: Option<String>,
    pub code_bg: Option<String>,
    pub code_fg: Option<String>,
    pub selection_wash: Option<String>,
    pub syn_keyword: Option<String>,
    pub syn_string: Option<String>,
    pub syn_number: Option<String>,
    pub syn_function: Option<String>,
    pub syn_type: Option<String>,
    pub syn_comment: Option<String>,
}

impl PaletteOverrides {
    pub fn apply_to(&self, mut p: Palette) -> Palette {
        let set = |slot: &mut Hsla, raw: &Option<String>| {
            if let Some(hex) = raw.as_deref()
                && let Some(color) = parse_hex_hsla(hex)
            {
                *slot = color;
            }
        };
        set(&mut p.chrome, &self.chrome);
        set(&mut p.stage, &self.stage);
        set(&mut p.surface_subtle, &self.surface_subtle);
        set(&mut p.border_subtle, &self.border_subtle);
        set(&mut p.specular, &self.specular);
        set(&mut p.shadow_ink, &self.shadow_ink);
        set(&mut p.accent_hover, &self.accent_hover);
        set(&mut p.accent_soft, &self.accent_soft);
        set(&mut p.on_accent, &self.on_accent);
        set(&mut p.scrim, &self.scrim);
        set(&mut p.tonal, &self.tonal);
        set(&mut p.tonal_hover, &self.tonal_hover);
        set(&mut p.tonal_fg, &self.tonal_fg);
        set(&mut p.consent_edge, &self.consent_edge);

        set(&mut p.bg, &self.bg);
        set(&mut p.panel, &self.panel);
        set(&mut p.border, &self.border);
        set(&mut p.text, &self.text);
        set(&mut p.dim, &self.dim);
        set(&mut p.faint, &self.faint);
        set(&mut p.accent, &self.accent);
        set(&mut p.accent_bg, &self.accent_bg);
        set(&mut p.hover, &self.hover);
        set(&mut p.selected, &self.selected);
        set(&mut p.ok, &self.ok);
        set(&mut p.warn, &self.warn);
        set(&mut p.bad, &self.bad);
        set(&mut p.bubble, &self.bubble);
        set(&mut p.card, &self.card);
        set(&mut p.card_hover, &self.card_hover);
        set(&mut p.warn_bg, &self.warn_bg);
        set(&mut p.btn, &self.btn);
        set(&mut p.btn_hover, &self.btn_hover);
        set(&mut p.code_bg, &self.code_bg);
        set(&mut p.code_fg, &self.code_fg);
        set(&mut p.selection_wash, &self.selection_wash);
        set(&mut p.syn_keyword, &self.syn_keyword);
        set(&mut p.syn_string, &self.syn_string);
        set(&mut p.syn_number, &self.syn_number);
        set(&mut p.syn_function, &self.syn_function);
        set(&mut p.syn_type, &self.syn_type);
        set(&mut p.syn_comment, &self.syn_comment);
        p
    }
}

/// 贴图填充方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerFit {
    #[default]
    Cover,
    Contain,
    Corner,
}

/// 贴图锚点(配合 `LayerFit::Corner` 或局部点缀使用)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerAnchor {
    #[default]
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Bottom,
}

/// 贴图生效的外观条件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerAppearance {
    #[default]
    All,
    Light,
    Dark,
}

impl LayerAppearance {
    pub fn matches(self, appearance: Appearance) -> bool {
        match self {
            Self::All => true,
            Self::Light => appearance == Appearance::Light,
            Self::Dark => appearance == Appearance::Dark,
        }
    }
}

fn default_layer_opacity() -> f32 {
    0.45
}

fn default_true() -> bool {
    true
}

fn default_bg_opacity() -> f32 {
    0.75
}

fn default_bg_blur() -> f32 {
    8.0
}

fn default_bg_scrim() -> f32 {
    0.72
}

/// 单层 SVG/PNG 背景贴图描述。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundLayer {
    /// 内置资源以 `builtin:` 开头;外部主题填相对 `theme.json` 所在目录的路径(如 `layers/pine.svg`)。
    pub source: String,
    pub fit: LayerFit,
    pub anchor: LayerAnchor,
    pub opacity: f32,
    pub blur_px: f32,
    pub width_px: Option<f32>,
    pub height_px: Option<f32>,
    pub appearance: LayerAppearance,
    pub enabled: bool,
}

impl Default for BackgroundLayer {
    fn default() -> Self {
        Self {
            source: String::new(),
            fit: LayerFit::Cover,
            anchor: LayerAnchor::Center,
            opacity: default_layer_opacity(),
            blur_px: 0.0,
            width_px: None,
            height_px: None,
            appearance: LayerAppearance::All,
            enabled: default_true(),
        }
    }
}

/// 主题背景贴图与保护遮罩默认配置。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSpec {
    pub default_opacity: f32,
    pub default_blur_px: f32,
    pub default_scrim: f32,
    pub layers: Vec<BackgroundLayer>,
}

impl Default for BackgroundSpec {
    fn default() -> Self {
        Self {
            default_opacity: default_bg_opacity(),
            default_blur_px: default_bg_blur(),
            default_scrim: default_bg_scrim(),
            layers: Vec::new(),
        }
    }
}

impl BackgroundSpec {
    pub fn has_layers(&self) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.enabled && !layer.source.trim().is_empty())
    }
}

/// 主题包完整定义(内置与外部 `theme.json` 共享)。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub light: PaletteOverrides,
    pub dark: PaletteOverrides,
    pub background: BackgroundSpec,
    #[serde(skip)]
    pub builtin: bool,
    #[serde(skip)]
    pub base_dir: Option<PathBuf>,
    #[serde(skip)]
    pub legacy_preset: Option<ThemePreset>,
}

impl ThemeDefinition {
    /// 解析该主题在指定亮/暗外观下的完整 33 槽色板。
    pub fn resolve_palette(&self, appearance: Appearance) -> Palette {
        let base_preset = self.legacy_preset.unwrap_or(ThemePreset::WarmPaper);
        let base = Palette::for_appearance(appearance, base_preset);
        match appearance {
            Appearance::Light => self.light.apply_to(base),
            Appearance::Dark => self.dark.apply_to(base),
        }
    }

    /// 供 Theme Picker 展示的 4 枚色卡摘要:[舞台底色, 卡片色, 主强调色, 语义辅色]。
    pub fn swatches(&self, appearance: Appearance) -> [Hsla; 4] {
        let p = self.resolve_palette(appearance);
        [p.stage, p.card, p.accent, p.ok]
    }
}

/// 主题注册表:内置主题 + 本地外部主题目录。
#[derive(Clone, Debug)]
pub struct ThemeRegistry {
    themes: Vec<ThemeDefinition>,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self {
            themes: builtin_themes(),
        }
    }
}

impl ThemeRegistry {
    /// 启动/重扫本地外部主题目录;损坏的 JSON 会记录错误并跳过,不阻塞启动。
    pub fn load_from_dir(dir: &Path) -> Self {
        let mut themes = builtin_themes();
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let manifest = path.join("theme.json");
                    if manifest.is_file() {
                        candidates.push((manifest, path));
                    }
                } else if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                {
                    candidates.push((path, dir.to_path_buf()));
                }
            }
            candidates.sort_by(|a, b| a.0.cmp(&b.0));

            for (manifest, base_dir) in candidates {
                match parse_external_theme(&manifest, &base_dir) {
                    Ok(def) => {
                        if let Some(existing) = themes.iter_mut().find(|t| t.id == def.id) {
                            *existing = def;
                        } else {
                            themes.push(def);
                        }
                    }
                    Err(err) => {
                        eprintln!("qaqh-gpui: 跳过无效主题文件 {:?}: {err}", manifest);
                    }
                }
            }
        }
        Self { themes }
    }

    pub fn load_default() -> Self {
        Self::load_from_dir(&themes_dir())
    }

    pub fn all(&self) -> &[ThemeDefinition] {
        &self.themes
    }

    pub fn find(&self, id: &str) -> Option<&ThemeDefinition> {
        let normalized = normalize_theme_id(id);
        self.themes.iter().find(|t| t.id == normalized)
    }

    pub fn resolve(&self, id: &str) -> &ThemeDefinition {
        self.find(id)
            .or_else(|| self.find(BUILTIN_WARM_PAPER))
            .unwrap_or(&self.themes[0])
    }

    pub fn resolve_palette(&self, id: &str, appearance: Appearance) -> Palette {
        self.resolve(id).resolve_palette(appearance)
    }
}

fn parse_external_theme(manifest: &Path, base_dir: &Path) -> Result<ThemeDefinition, String> {
    let text = std::fs::read_to_string(manifest).map_err(|e| e.to_string())?;
    let mut def: ThemeDefinition = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let fallback_id = base_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("custom-theme");
    if def.id.trim().is_empty() {
        def.id = normalize_theme_id(fallback_id);
    } else {
        def.id = normalize_theme_id(&def.id);
    }
    if def.name.trim().is_empty() {
        def.name = def.id.clone();
    }
    def.builtin = false;
    def.base_dir = Some(base_dir.to_path_buf());
    def.legacy_preset = None;
    for layer in &mut def.background.layers {
        layer.opacity = layer.opacity.clamp(0.0, 1.0);
        layer.blur_px = layer.blur_px.clamp(0.0, 40.0);
    }
    def.background.default_opacity = def.background.default_opacity.clamp(0.0, 1.0);
    def.background.default_blur_px = def.background.default_blur_px.clamp(0.0, 40.0);
    def.background.default_scrim = def.background.default_scrim.clamp(0.25, 1.0);
    Ok(def)
}

/// 全部内置主题(顺序即设置页展示顺序)。
pub fn builtin_themes() -> Vec<ThemeDefinition> {
    vec![
        ThemeDefinition {
            id: BUILTIN_WARM_PAPER.to_owned(),
            name: "暖纸工作台".to_owned(),
            description: "克制暖米白纸感与深石墨暗色基线".to_owned(),
            author: "QAQHarness".to_owned(),
            light: PaletteOverrides::default(),
            dark: PaletteOverrides::default(),
            background: BackgroundSpec::default(),
            builtin: true,
            base_dir: None,
            legacy_preset: Some(ThemePreset::WarmPaper),
        },
        ThemeDefinition {
            id: BUILTIN_PURE_STUDIO.to_owned(),
            name: "纯白极简".to_owned(),
            description: "纯净高对比中性灰与工作室暗色".to_owned(),
            author: "QAQHarness".to_owned(),
            light: PaletteOverrides::default(),
            dark: PaletteOverrides::default(),
            background: BackgroundSpec::default(),
            builtin: true,
            base_dir: None,
            legacy_preset: Some(ThemePreset::PureStudio),
        },
        slate_cobalt_theme(),
        moss_ink_theme(),
        amber_dusk_theme(),
        christmas_hearth_theme(),
    ]
}

fn slate_cobalt_theme() -> ThemeDefinition {
    ThemeDefinition {
        id: BUILTIN_SLATE_COBALT.to_owned(),
        name: "靛蓝工作室".to_owned(),
        description: "冷雾纸感舞台与深空午夜蓝，克制钴蓝主强调".to_owned(),
        author: "QAQHarness".to_owned(),
        light: PaletteOverrides {
            bg: s("#EFF3F8"),
            chrome: s("#EFF3F8CC"),
            stage: s("#F8FAFC"),
            surface_subtle: s("#E9EEF5"),
            panel: s("#EFF3F8"),
            card: s("#FFFFFF"),
            card_hover: s("#F4F7FB"),
            bubble: s("#EBF1F8"),
            btn: s("#E6ECF4"),
            btn_hover: s("#DBE4F0"),
            selected: s("#DCE8FB"),
            accent: s("#2563EB"),
            accent_hover: s("#1D4ED8"),
            accent_soft: s("#2563EB18"),
            accent_bg: s("#DBEAFE"),
            on_accent: s("#FFFFFF"),
            tonal: s("#E4ECFA"),
            tonal_hover: s("#D6E3F8"),
            tonal_fg: s("#1E3A8A"),
            code_bg: s("#EDF2F7"),
            ..PaletteOverrides::default()
        },
        dark: PaletteOverrides {
            bg: s("#0D1117"),
            chrome: s("#0D1117D6"),
            stage: s("#131922"),
            surface_subtle: s("#1A222E"),
            panel: s("#10151E"),
            card: s("#1B2330"),
            card_hover: s("#222C3C"),
            bubble: s("#1E2837"),
            btn: s("#222C3B"),
            btn_hover: s("#2B3749"),
            selected: s("#1E304A"),
            text: s("#EFF4FB"),
            dim: s("#9AA8BC"),
            faint: s("#6B7A90"),
            accent: s("#60A5FA"),
            accent_hover: s("#93C5FD"),
            accent_soft: s("#60A5FA22"),
            accent_bg: s("#1B2D48"),
            on_accent: s("#0B111C"),
            tonal: s("#1D2A3F"),
            tonal_hover: s("#253650"),
            tonal_fg: s("#DBEAFE"),
            code_bg: s("#161E29"),
            ..PaletteOverrides::default()
        },
        background: BackgroundSpec::default(),
        builtin: true,
        base_dir: None,
        legacy_preset: None,
    }
}

fn moss_ink_theme() -> ThemeDefinition {
    ThemeDefinition {
        id: BUILTIN_MOSS_INK.to_owned(),
        name: "苔藓墨绿".to_owned(),
        description: "淡青玉纸感与深松墨夜，柔和翡翠语义点缀".to_owned(),
        author: "QAQHarness".to_owned(),
        light: PaletteOverrides {
            bg: s("#EEF3F0"),
            chrome: s("#EEF3F0CC"),
            stage: s("#F6FAF7"),
            surface_subtle: s("#E6EFEA"),
            panel: s("#EEF3F0"),
            card: s("#FFFFFF"),
            card_hover: s("#F2F7F4"),
            bubble: s("#E8F0EB"),
            btn: s("#E3ECE7"),
            btn_hover: s("#D6E4DC"),
            selected: s("#D7ECE2"),
            accent: s("#176B53"),
            accent_hover: s("#115340"),
            accent_soft: s("#176B5318"),
            accent_bg: s("#D7F0E6"),
            on_accent: s("#FFFFFF"),
            tonal: s("#E0EFE8"),
            tonal_hover: s("#D1E7DD"),
            tonal_fg: s("#114B3A"),
            code_bg: s("#E9F0EC"),
            ..PaletteOverrides::default()
        },
        dark: PaletteOverrides {
            bg: s("#0E1412"),
            chrome: s("#0E1412D6"),
            stage: s("#141C19"),
            surface_subtle: s("#1B2622"),
            panel: s("#111815"),
            card: s("#1D2824"),
            card_hover: s("#25332E"),
            bubble: s("#202D28"),
            btn: s("#22302B"),
            btn_hover: s("#2B3D36"),
            selected: s("#1D382F"),
            text: s("#EFF6F3"),
            dim: s("#9BB0A7"),
            faint: s("#6B8077"),
            accent: s("#34D399"),
            accent_hover: s("#6EE7B7"),
            accent_soft: s("#34D39920"),
            accent_bg: s("#183329"),
            on_accent: s("#0B1612"),
            tonal: s("#1B3129"),
            tonal_hover: s("#234036"),
            tonal_fg: s("#D1FAE5"),
            code_bg: s("#17211E"),
            ..PaletteOverrides::default()
        },
        background: BackgroundSpec::default(),
        builtin: true,
        base_dir: None,
        legacy_preset: None,
    }
}

fn amber_dusk_theme() -> ThemeDefinition {
    ThemeDefinition {
        id: BUILTIN_AMBER_DUSK.to_owned(),
        name: "琥珀暮色".to_owned(),
        description: "温润沙纸与深焙炭黑，复古暖琥珀高亮焦点".to_owned(),
        author: "QAQHarness".to_owned(),
        light: PaletteOverrides {
            bg: s("#F4F0E9"),
            chrome: s("#F4F0E9CC"),
            stage: s("#FAF7F1"),
            surface_subtle: s("#EFE9DE"),
            panel: s("#F3EEE6"),
            card: s("#FFFEFB"),
            card_hover: s("#F9F5EC"),
            bubble: s("#F0E9DD"),
            btn: s("#ECE5D9"),
            btn_hover: s("#E2D8C8"),
            selected: s("#F3E5CE"),
            accent: s("#B45309"),
            accent_hover: s("#92400E"),
            accent_soft: s("#B4530918"),
            accent_bg: s("#FDECC8"),
            on_accent: s("#FFFFFF"),
            tonal: s("#F3E8D6"),
            tonal_hover: s("#EBDAC0"),
            tonal_fg: s("#78350F"),
            code_bg: s("#EFEAE0"),
            ..PaletteOverrides::default()
        },
        dark: PaletteOverrides {
            bg: s("#14110E"),
            chrome: s("#14110ED6"),
            stage: s("#1B1713"),
            surface_subtle: s("#241F1A"),
            panel: s("#171310"),
            card: s("#26211B"),
            card_hover: s("#302921"),
            bubble: s("#2B241D"),
            btn: s("#2E2720"),
            btn_hover: s("#3A3128"),
            selected: s("#3B2D1B"),
            text: s("#F7F3EC"),
            dim: s("#B5A999"),
            faint: s("#827668"),
            accent: s("#F59E0B"),
            accent_hover: s("#FBBF24"),
            accent_soft: s("#F59E0B22"),
            accent_bg: s("#362712"),
            on_accent: s("#16110B"),
            tonal: s("#332617"),
            tonal_hover: s("#42311D"),
            tonal_fg: s("#FEF3C7"),
            code_bg: s("#201B16"),
            ..PaletteOverrides::default()
        },
        background: BackgroundSpec::default(),
        builtin: true,
        base_dir: None,
        legacy_preset: None,
    }
}

fn s(v: &str) -> Option<String> {
    Some(v.to_owned())
}

/// 圣诞限定主题:克制松针绿 × 暖烛金 × 冬青红点缀 + 分层 SVG 贴图。
fn christmas_hearth_theme() -> ThemeDefinition {
    ThemeDefinition {
        id: BUILTIN_CHRISTMAS_HEARTH.to_owned(),
        name: "圣诞壁炉".to_owned(),
        description: "暖雪羊皮纸与松针暗夜，分层松枝光斑贴图".to_owned(),
        author: "QAQHarness".to_owned(),
        light: PaletteOverrides {
            bg: s("#F3EFE7"),
            chrome: s("#F3EFE7C8"),
            stage: s("#F8F5EE"),
            surface_subtle: s("#ECE7DC"),
            panel: s("#F1ECE2"),
            card: s("#FFFEFA"),
            card_hover: s("#FAF6EE"),
            bubble: s("#EFEAE0"),
            btn: s("#EAE4D8"),
            btn_hover: s("#E0D8C8"),
            selected: s("#E4EAE4"),
            accent: s("#1F5A45"),
            accent_hover: s("#174636"),
            accent_soft: s("#1F5A451C"),
            accent_bg: s("#E2ECE7"),
            on_accent: s("#FAF8F4"),
            ok: s("#1F6B4E"),
            warn: s("#B4691E"),
            bad: s("#A62C37"),
            code_bg: s("#ECE7DC"),
            ..PaletteOverrides::default()
        },
        dark: PaletteOverrides {
            bg: s("#101513"),
            chrome: s("#101513C4"),
            stage: s("#141A18"),
            surface_subtle: s("#1B2320"),
            panel: s("#121816"),
            card: s("#1C2421"),
            card_hover: s("#232E2A"),
            bubble: s("#202A26"),
            btn: s("#222C28"),
            btn_hover: s("#2B3833"),
            selected: s("#23332C"),
            text: s("#F3EFE8"),
            dim: s("#AAB5AE"),
            faint: s("#74827B"),
            accent: s("#E6B96E"),
            accent_hover: s("#F0C986"),
            accent_soft: s("#E6B96E24"),
            accent_bg: s("#2A261C"),
            on_accent: s("#141917"),
            ok: s("#45C48D"),
            warn: s("#E6B96E"),
            bad: s("#E06670"),
            code_bg: s("#18201D"),
            ..PaletteOverrides::default()
        },
        background: BackgroundSpec {
            default_opacity: 0.85,
            default_blur_px: 2.0,
            default_scrim: 0.72,
            layers: vec![
                BackgroundLayer {
                    source: "builtin:themes/christmas-hearth/warm_hearth_glow_dark.svg".to_owned(),
                    fit: LayerFit::Cover,
                    anchor: LayerAnchor::Center,
                    opacity: 0.88,
                    blur_px: 1.5,
                    width_px: None,
                    height_px: None,
                    appearance: LayerAppearance::Dark,
                    enabled: true,
                },
                BackgroundLayer {
                    source: "builtin:themes/christmas-hearth/winter_snow_light.svg".to_owned(),
                    fit: LayerFit::Cover,
                    anchor: LayerAnchor::Center,
                    opacity: 0.88,
                    blur_px: 1.5,
                    width_px: None,
                    height_px: None,
                    appearance: LayerAppearance::Light,
                    enabled: true,
                },
                BackgroundLayer {
                    source: "builtin:themes/christmas-hearth/snowflakes_veil.svg".to_owned(),
                    fit: LayerFit::Cover,
                    anchor: LayerAnchor::Center,
                    opacity: 0.55,
                    blur_px: 0.5,
                    width_px: None,
                    height_px: None,
                    appearance: LayerAppearance::All,
                    enabled: true,
                },
                BackgroundLayer {
                    source: "builtin:themes/christmas-hearth/pine_branch_tr.svg".to_owned(),
                    fit: LayerFit::Corner,
                    anchor: LayerAnchor::TopRight,
                    opacity: 0.78,
                    blur_px: 0.0,
                    width_px: Some(360.0),
                    height_px: Some(274.0),
                    appearance: LayerAppearance::All,
                    enabled: true,
                },
            ],
        },
        builtin: true,
        base_dir: None,
        legacy_preset: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parser_supports_rgb_rrggbb_rrggbbaa_and_rejects_invalid() {
        let c6 = parse_hex_hsla("#1F5A45").expect("6-digit hex");
        assert!((c6.a - 1.0).abs() < 0.01);

        let c8 = parse_hex_hsla("#1F5A4580").expect("8-digit hex");
        assert!((c8.a - (0x80 as f32 / 255.0)).abs() < 0.01);

        let c3 = parse_hex_hsla("#fff").expect("3-digit hex");
        assert!(c3.l > 0.99 && (c3.a - 1.0).abs() < 0.01);

        assert!(parse_hex_hsla("").is_none());
        assert!(parse_hex_hsla("#12345").is_none());
        assert!(parse_hex_hsla("#GGGGGG").is_none());
    }

    #[test]
    fn legacy_theme_id_normalization_maps_old_presets() {
        assert_eq!(normalize_theme_id("WarmPaper"), BUILTIN_WARM_PAPER);
        assert_eq!(normalize_theme_id("PureStudio"), BUILTIN_PURE_STUDIO);
        assert_eq!(normalize_theme_id("christmas"), BUILTIN_CHRISTMAS_HEARTH);
        assert_eq!(normalize_theme_id("  "), BUILTIN_WARM_PAPER);
        assert_eq!(normalize_theme_id("My-Custom"), "my-custom");
    }

    #[test]
    fn safe_asset_path_blocks_traversal_and_absolute_paths() {
        let base = Path::new("themes/custom");
        assert_eq!(
            resolve_safe_asset_path(base, "layers/bg.png"),
            Some(base.join("layers/bg.png"))
        );
        assert!(resolve_safe_asset_path(base, "../secret.png").is_none());
        assert!(resolve_safe_asset_path(base, "layers/../../secret.png").is_none());
        assert!(resolve_safe_asset_path(base, "").is_none());
    }

    #[test]
    fn registry_loads_external_json_skips_corrupt_and_falls_back_cleanly() {
        let temp = std::env::temp_dir().join(format!(
            "qaqh_theme_pack_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp);
        let custom_dir = temp.join("nord-frost");
        std::fs::create_dir_all(&custom_dir).expect("mkdir");
        std::fs::write(
            custom_dir.join("theme.json"),
            r##"{
                "id": "nord-frost",
                "name": "Nord Frost",
                "dark": { "accent": "#88C0D0" },
                "background": {
                    "default_blur_px": 14,
                    "layers": [
                        { "source": "layers/frost.png", "fit": "cover", "opacity": 0.5, "blur_px": 14 }
                    ]
                }
            }"##,
        )
        .expect("write valid theme");
        std::fs::write(temp.join("broken.json"), "{ invalid json").expect("write broken theme");

        let reg = ThemeRegistry::load_from_dir(&temp);
        assert!(reg.find(BUILTIN_WARM_PAPER).is_some());
        assert!(reg.find(BUILTIN_PURE_STUDIO).is_some());
        assert!(reg.find(BUILTIN_CHRISTMAS_HEARTH).is_some());

        let nord = reg.find("nord-frost").expect("custom theme loaded");
        assert_eq!(nord.name, "Nord Frost");
        assert!(!nord.builtin);
        assert!(nord.background.has_layers());
        assert_eq!(nord.background.layers[0].fit, LayerFit::Cover);

        // 部分覆写:accent 生效,未覆写的 text 仍保持暗色高可读基线
        let p = nord.resolve_palette(Appearance::Dark);
        let expected_accent = parse_hex_hsla("#88C0D0").unwrap();
        assert!((p.accent.h - expected_accent.h).abs() < 0.01);
        assert!(p.text.l > 0.85, "未覆写正文色应保持暗色高对比");

        // 缺失主题安全回退到 warm-paper
        let fallback = reg.resolve("non-existent-theme");
        assert_eq!(fallback.id, BUILTIN_WARM_PAPER);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn christmas_hearth_has_layered_background_and_readable_contrast() {
        let reg = ThemeRegistry::default();
        let xmas = reg
            .find(BUILTIN_CHRISTMAS_HEARTH)
            .expect("christmas-hearth builtin");
        assert!(xmas.background.has_layers());
        assert_eq!(xmas.background.layers.len(), 4);

        let light = xmas.resolve_palette(Appearance::Light);
        let dark = xmas.resolve_palette(Appearance::Dark);
        assert!(light.stage.l > 0.90 && light.text.l < 0.20);
        assert!(dark.stage.l < 0.15 && dark.text.l > 0.90);
    }
}
