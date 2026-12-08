//! 桌宠持久化配置与数据根：跨平台唯一的坐标/缩放/皮肤/置顶层权威。
//!
//! 单独成文件是为了让 state.rs（状态机）保持精简，两者都受 700 行红线约束。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 置顶层（Linux 映射 wlr-layer-shell Layer，Windows 映射“是否置顶”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetLayer {
    /// 最底层（会被普通窗口盖住）。
    Bottom,
    /// 常规置顶（不盖全屏游戏/视频）。
    Top,
    /// 最高层（盖住一切）。
    Overlay,
}

impl PetLayer {
    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "底层",
            Self::Top => "置顶",
            Self::Overlay => "最上层",
        }
    }

    /// 解析（菜单 / CLI）。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "overlay" => Some(Self::Overlay),
            _ => None,
        }
    }

    /// 循环切换（菜单里连点同一项即轮转三层）。
    pub fn next(self) -> Self {
        match self {
            Self::Bottom => Self::Top,
            Self::Top => Self::Overlay,
            Self::Overlay => Self::Bottom,
        }
    }
}

/// 持久化配置（$QAQH_DATA_DIR 或平台默认数据目录下的 pet-config.json）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PetConfig {
    /// 保存的窗口左上角 x（逻辑像素；None = 右下角默认位置）。
    pub x: Option<i32>,
    /// 保存的窗口左上角 y（逻辑像素）。
    pub y: Option<i32>,
    /// 缩放（0.6 ~ 2.0）。
    pub scale: f32,
    /// 是否显示余额徽章。
    pub show_balance: bool,
    /// 置顶层。
    pub layer: PetLayer,
    /// 低余额告警阈值（元）。
    pub low_balance: f64,
    /// 皮肤包 id。
    pub pack_id: String,
    /// 回环 MCP 端口。
    pub mcp_port: u16,
    /// 打开主界面用的可执行文件（None = 自动探测 qaqh）。
    pub shell_exe: Option<String>,
    /// 打开主界面时的附加参数（如 --desktop）。
    pub shell_arg: Option<String>,
}

impl Default for PetConfig {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            scale: 1.0,
            show_balance: true,
            layer: PetLayer::Top,
            low_balance: 10.0,
            pack_id: "default".to_string(),
            mcp_port: 47_832,
            shell_exe: None,
            shell_arg: Some("--desktop".to_string()),
        }
    }
}

/// 配置读写失败原因（Fail-Closed：损坏的配置绝不被静默当成默认值运走）。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// 磁盘 I/O 失败。
    #[error("配置读写失败 {path}: {source}")]
    Io {
        /// 出错路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// JSON 解析失败。
    #[error("配置解析失败 {path}: {source}")]
    Parse {
        /// 出错路径。
        path: PathBuf,
        /// 底层解析错误。
        #[source]
        source: serde_json::Error,
    },
    /// 序列化失败。
    #[error("配置序列化失败: {0}")]
    Encode(#[from] serde_json::Error),
}

impl PetConfig {
    /// 默认配置路径（与 daemon 共用同一数据根，不另造目录约定）。
    pub fn path() -> PathBuf {
        data_root().join("pet-config.json")
    }

    /// 从磁盘加载；文件不存在 → 默认值。
    ///
    /// 损坏的配置会被重命名成 pet-config.json.broken 并回退默认值（明示而非静默）：
    /// 桌宠是常驻装饰组件，为一份坏 JSON 直接拒绝启动对用户毫无价值，但吞错更不可接受。
    pub fn load() -> Self {
        let path = Self::path();
        match Self::load_from(&path) {
            Ok(Some(config)) => config,
            Ok(None) => Self::default(),
            Err(error) => {
                let quarantine = path.with_extension("json.broken");
                let moved = std::fs::rename(&path, &quarantine);
                eprintln!(
                    "[qaqh-pet] {error}；已隔离为 {}（rename: {}），本次使用默认配置",
                    quarantine.display(),
                    match moved {
                        Ok(()) => "ok".to_string(),
                        Err(inner) => inner.to_string(),
                    }
                );
                Self::default()
            }
        }
    }

    /// 从指定路径加载：Ok(None) = 文件不存在。
    pub fn load_from(path: &Path) -> Result<Option<Self>, ConfigError> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        serde_json::from_str::<Self>(&raw)
            .map(Some)
            .map_err(|source| ConfigError::Parse {
                path: path.to_path_buf(),
                source,
            })
    }

    /// 写回磁盘（先写临时文件再 rename，避免半截 JSON）。
    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to(&Self::path())
    }

    /// 写入指定路径。
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|source| ConfigError::Io {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// 缩放钳制到安全区间（UI 与渲染共用同一把尺子）。
    pub fn clamped_scale(&self) -> f32 {
        self.scale.clamp(0.6, 2.0)
    }
}

/// 桌宠数据根目录（与 daemon 同一权威：尊重 QAQH_DATA_DIR）。
pub fn data_root() -> PathBuf {
    qaqh_client::data_dir()
}
