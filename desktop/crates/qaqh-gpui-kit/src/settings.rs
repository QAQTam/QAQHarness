//! 设置(M6):本地应用偏好。
//!
//! 模型借鉴 zed 的设计(GPL,仅借鉴):「UI 无状态、读写全落文件、
//! 变更 → refresh_windows」。分层 = 代码内默认值 + 用户 JSON 文件
//! (字段缺省自动落默认,serde(default))。
//!
//! 注意分层边界:daemon 侧配置(config.toml/provider/profile)是另一层,
//! 走 RingingV3 `config.patchFull` 命令面(`qaqh-gpui-shell::settings_ui`)。

use std::path::PathBuf;

use gpui_kit::App;
use gpui_kit::Global;
use serde::Deserialize;
use serde::Serialize;

use crate::theme::{ThemeMode, ThemePreset};

/// GPU 动效档位:Full(120fps 完整物理弹簧与进退场) / Reduced(仅轻柔淡入淡出) / Off(零动效)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MotionLevel {
    #[default]
    Full,
    Reduced,
    Off,
}

impl MotionLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "流畅物理",
            Self::Reduced => "精简动效",
            Self::Off => "零动效",
        }
    }
}

/// UI 密度:影响时间线留白(electron 的 --space 节奏三档)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

impl Density {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Standard => "标准",
            Self::Comfortable => "舒适",
        }
    }

    /// 留白偏移(px):紧凑 -2 / 标准 0 / 舒适 +2。
    pub fn shift(self) -> f32 {
        match self {
            Self::Compact => -2.0,
            Self::Standard => 0.0,
            Self::Comfortable => 2.0,
        }
    }
}

/// 终端与命令输出面板配色方案。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalScheme {
    #[default]
    Auto,
    Obsidian,
    OneDark,
    TokyoNight,
    WarmPaper,
}

impl TerminalScheme {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Obsidian,
        Self::OneDark,
        Self::TokyoNight,
        Self::WarmPaper,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "跟随主题",
            Self::Obsidian => "极夜黑",
            Self::OneDark => "One Dark",
            Self::TokyoNight => "Tokyo Night",
            Self::WarmPaper => "暖纸",
        }
    }
}

fn default_bg_opacity() -> f32 {
    0.80
}

fn default_bg_blur() -> f32 {
    10.0
}

fn default_bg_scrim() -> f32 {
    0.72
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceContent {
    pub theme_mode: ThemeMode,
    pub theme_preset: ThemePreset,
    /// 可扩展主题 ID(内置如 `warm-paper`/`pure-studio`/`christmas-hearth` 或外部目录名)。
    /// 留空时自动从旧字段 `theme_preset` 无损迁移。
    pub theme_id: String,
    /// 全局背景贴图强度(0.0..=1.0)。
    pub background_opacity: f32,
    /// 全局背景模糊度(px, 0.0..=40.0)。
    pub background_blur: f32,
    /// 正文舞台文字保护遮罩不透明度(0.55..=1.0),值越高文字对比度越强。
    pub background_scrim: f32,
    pub motion_level: MotionLevel,
    pub density: Density,
    pub terminal_scheme: TerminalScheme,
}

impl Default for AppearanceContent {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::default(),
            theme_preset: ThemePreset::default(),
            theme_id: String::new(),
            background_opacity: default_bg_opacity(),
            background_blur: default_bg_blur(),
            background_scrim: default_bg_scrim(),
            motion_level: MotionLevel::default(),
            density: Density::default(),
            terminal_scheme: TerminalScheme::default(),
        }
    }
}

impl AppearanceContent {
    /// 解析生效的主题 ID:优先 `theme_id`,旧配置缺省时自动映射 `theme_preset`。
    pub fn effective_theme_id(&self) -> String {
        if !self.theme_id.trim().is_empty() {
            return crate::theme_pack::normalize_theme_id(&self.theme_id);
        }
        match self.theme_preset {
            ThemePreset::WarmPaper => crate::theme_pack::BUILTIN_WARM_PAPER.to_owned(),
            ThemePreset::PureStudio => crate::theme_pack::BUILTIN_PURE_STUDIO.to_owned(),
        }
    }
}

/// 消息区最大列宽(px);窄窗口或二分抽屉压缩时通过 `.w_full().max_w(...)` 自动收缩。
pub const MESSAGE_MAX_WIDTH_PX: f32 = 880.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypographyContent {
    /// 全 UI rem 基准(等价 zed ui_font_size):改它 = 所有 rem 字号等比缩放。
    pub ui_font_size: f32,
    /// UI 字体族;空串 = 平台默认(gpui 文本系统回退链兜底)。
    pub ui_font_family: String,
    /// 代码块字号(绝对 px,不随 rem)。
    pub code_font_size: f32,
    /// 后台执行观察窗终端字号(绝对 px,默认 10px 以高密度对齐 160 列)。
    pub exec_font_size: f32,
    /// 消息段落行高倍数。
    pub prose_line_height: f32,
}

impl Default for TypographyContent {
    fn default() -> Self {
        Self {
            ui_font_size: 16.0,
            ui_font_family: String::new(),
            code_font_size: 12.0,
            exec_font_size: 10.0,
            prose_line_height: 1.55,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorContent {
    /// 流式时自动跟随底部(滚轮上滚暂停/下滚恢复)。
    pub stream_follow: bool,
    /// 折叠过程轨迹：把思考链、工具调用与已被新正文替代的中间回复收进限高视窗。
    pub collapse_work_trace: bool,
    /// 工具/执行输出尾窗上限(字节,UTF-8 安全截断)。
    pub output_tail_max: usize,
    /// 实验性特性：`apply_patch` 开始流式输出时自动右侧展开目标文件并锁定行号预演改动。
    pub exp_live_patch_preview: bool,
}

impl Default for BehaviorContent {
    fn default() -> Self {
        Self {
            stream_follow: true,
            collapse_work_trace: true,
            output_tail_max: 16 * 1024,
            exp_live_patch_preview: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsContent {
    pub appearance: AppearanceContent,
    pub typography: TypographyContent,
    pub behavior: BehaviorContent,
}

impl SettingsContent {
    /// 渲染层快照(避免深层结构穿层借用)。
    pub fn typography(&self) -> Typography {
        Typography {
            code_font_size: self.typography.code_font_size,
            exec_font_size: self.typography.exec_font_size,
            prose_line_height: self.typography.prose_line_height,
            density_shift: self.appearance.density.shift(),
        }
    }
}

/// 渲染用排版快照。
#[derive(Clone, Copy, Debug)]
pub struct Typography {
    pub code_font_size: f32,
    pub exec_font_size: f32,
    pub prose_line_height: f32,
    pub density_shift: f32,
}

struct SettingsState {
    content: SettingsContent,
    path: PathBuf,
}

impl Global for SettingsState {}

/// 统一数据根目录:`QAQH_DATA_DIR` 或 `~/.qaqh`（三平台一致）。
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("QAQH_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let home = if cfg!(windows) {
        std::env::var("USERPROFILE").unwrap_or_default()
    } else {
        std::env::var("HOME").unwrap_or_default()
    };
    PathBuf::from(home).join(".qaqh")
}

/// 桌面端设置路径:`~/.qaqh/desktop/settings.json`（与后端共享 `.qaqh` 根目录）。
pub fn config_path() -> PathBuf {
    data_dir().join("desktop").join("settings.json")
}

/// 启动加载:文件缺字段自动落默认;解析失败回默认值并提示。
pub fn init(cx: &mut App) {
    let path = config_path();
    let content = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| match serde_json::from_str::<SettingsContent>(&text) {
            Ok(content) => Some(content),
            Err(err) => {
                eprintln!("qaqh-gpui: 设置解析失败,使用默认值({err}):{path:?}");
                None
            }
        })
        .unwrap_or_default();
    cx.set_global(SettingsState { content, path });
}

#[cfg(test)]
pub(crate) fn init_for_test(cx: &mut App, content: SettingsContent, path: PathBuf) {
    cx.set_global(SettingsState { content, path });
}

pub fn get(cx: &App) -> &SettingsContent {
    &cx.global::<SettingsState>().content
}

/// 唯一写入口:改内存 → 原子落盘 → 应用主题副作用(内部已 refresh_windows)。
pub fn update(cx: &mut App, f: impl FnOnce(&mut SettingsContent)) {
    let appearance = {
        let state = cx.global_mut::<SettingsState>();
        f(&mut state.content);
        state.content.appearance.background_opacity =
            state.content.appearance.background_opacity.clamp(0.0, 1.0);
        state.content.appearance.background_blur =
            state.content.appearance.background_blur.clamp(0.0, 40.0);
        state.content.appearance.background_scrim =
            state.content.appearance.background_scrim.clamp(0.25, 1.0);
        save(&state.path, &state.content);
        state.content.appearance.clone()
    };
    crate::theme::apply_settings(&appearance, cx);
}

/// tmp + rename 原子写,防半截文件。
fn save(path: &PathBuf, content: &SettingsContent) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    match serde_json::to_string_pretty(content) {
        Ok(text) => {
            if let Err(err) = std::fs::write(&tmp, text)
                .and_then(|()| std::fs::rename(&tmp, path))
            {
                eprintln!("qaqh-gpui: 设置写入失败:{err}");
            }
        }
        Err(err) => eprintln!("qaqh-gpui: 设置序列化失败:{err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsContent;

    /// 持久化契约:settings.json 是跨版本承诺——
    /// 1) 默认值 roundtrip 恒等;2) 旧文件/手写缺字段的 JSON 必须能读且缺项落默认。
    #[test]
    fn settings_json_contract() {
        let default = SettingsContent::default();
        let text = serde_json::to_string_pretty(&default).expect("serialize");
        let parsed: SettingsContent = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(parsed, default, "roundtrip 后内容改变");

        // 旧版本文件:只含部分字段(甚至空对象)也要能读。
        let legacy = "{}";
        let parsed: SettingsContent = serde_json::from_str(legacy).expect("legacy parse");
        assert_eq!(parsed, default, "缺字段未落默认");
        assert_eq!(parsed.typography.exec_font_size, 10.0);
        assert_eq!(
            parsed.appearance.effective_theme_id(),
            crate::theme_pack::BUILTIN_WARM_PAPER
        );

        let partial = r#"{"typography": {"ui_font_size": 18.0}}"#;
        let parsed: SettingsContent = serde_json::from_str(partial).expect("partial parse");
        assert_eq!(parsed.typography.ui_font_size, 18.0);
        assert_eq!(parsed.typography.prose_line_height, 1.55, "未提字段应落默认");

        // 旧版本只存 theme_preset = PureStudio 时应无损映射到 pure-studio。
        let legacy_pure = r#"{"appearance": {"theme_preset": "PureStudio"}}"#;
        let parsed: SettingsContent = serde_json::from_str(legacy_pure).expect("legacy pure");
        assert_eq!(
            parsed.appearance.effective_theme_id(),
            crate::theme_pack::BUILTIN_PURE_STUDIO
        );

        // 新版本指定 theme_id 时优先于 theme_preset。
        let xmas = r#"{"appearance": {"theme_preset": "WarmPaper", "theme_id": "christmas-hearth", "background_blur": 16.0}}"#;
        let parsed: SettingsContent = serde_json::from_str(xmas).expect("xmas parse");
        assert_eq!(
            parsed.appearance.effective_theme_id(),
            crate::theme_pack::BUILTIN_CHRISTMAS_HEARTH
        );
        assert_eq!(parsed.appearance.background_blur, 16.0);
    }
}
