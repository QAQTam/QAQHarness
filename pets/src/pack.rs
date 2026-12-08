//! 皮肤包发现与加载：$QAQH_DATA_DIR/pet-packs/<id>/pack.json、可执行文件旁 packs/、cwd packs/。
//!
//! 立绘统一解码为 Premultiplied RGBA 的 tiny-skia Pixmap，渲染层零格式转换。

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tiny_skia::{IntSize, Pixmap};

use crate::config::data_root;
use crate::state::{Mood, Pose};

/// 皮肤包台词表（缺省项逐条回退到内置中文台词）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PackLines {
    /// 单击台词。
    pub click: Vec<String>,
    /// 双击台词。
    pub double_click: Vec<String>,
    /// 回合开始台词。
    pub work_start: Vec<String>,
    /// 回合结束台词。
    pub work_end: Vec<String>,
    /// 回合失败台词。
    pub work_error: Vec<String>,
    /// 待审批台词。
    pub waiting_user: Vec<String>,
    /// 封箱台词。
    pub handoff: Vec<String>,
    /// 低余额台词。
    pub low_balance: Vec<String>,
}

/// pack.json 清单。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PackManifest {
    /// 包 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 作者。
    pub author: String,
    /// 版本。
    pub version: String,
    /// 姿态 -> 立绘相对路径（idle / blink / worry / sleepy / gaming / working / pick / handoff / doze）。
    pub sprites: HashMap<String, String>,
    /// 台词表。
    pub lines: PackLines,
}

impl Default for PackManifest {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            name: "星灵 Astra".to_string(),
            author: "QAQ-Harness".to_string(),
            version: "0.2.0".to_string(),
            sprites: HashMap::new(),
            lines: PackLines {
                click: vec![
                    "星轨在线✦ 正在帮你盯着 Agent 呢~".into(),
                    "别戳啦，正在认真值班！".into(),
                    "余额够不够呀？右键可以随时刷新哦。".into(),
                ],
                double_click: vec![
                    "收到指令✦ 活力全开！".into(),
                    "双击互动触发！今天写代码也很顺手吧？".into(),
                ],
                work_start: vec![
                    "呀！老板派活了，掌机先收起来！".into(),
                    "收到新回合✦ 立刻切回编码模式！".into(),
                ],
                work_end: vec![
                    "这轮搞定啦✦ 喘口气~".into(),
                    "回合完成！继续帮你守着桌面。".into(),
                ],
                work_error: vec!["呜哇，刚刚那个回合好像报错了，快去看看！".into()],
                waiting_user: vec!["敲玻璃！Agent 正在等你审批或回答哦~".into()],
                handoff: vec!["已封箱交接✦ 上下文打包完毕，新会话接棒~".into()],
                low_balance: vec!["余额有点吃紧啦，记得检查账户哦~".into()],
            },
        }
    }
}

/// 已加载皮肤包（立绘按文件路径去重共享，多姿态复用同一张图不重复占内存）。
pub struct LoadedPack {
    /// 清单。
    pub manifest: PackManifest,
    /// 姿态键 -> 预乘 RGBA 立绘。
    pub sprites: HashMap<String, Arc<Pixmap>>,
}

impl LoadedPack {
    /// 按 id 搜索并加载；全部候选都缺 pack.json 时回退内置默认清单。
    pub fn load(pack_id: &str) -> Self {
        for root in pack_search_roots() {
            let dir = root.join(pack_id);
            let manifest_path = dir.join("pack.json");
            let raw = match std::fs::read_to_string(&manifest_path) {
                Ok(raw) => raw,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    // Fail-Closed：权限/IO 错误必须显式暴露，绝不假装“这个包不存在”。
                    eprintln!(
                        "[qaqh-pet] 皮肤包清单不可读 {}: {error}",
                        manifest_path.display()
                    );
                    continue;
                }
            };
            let manifest = match serde_json::from_str::<PackManifest>(&raw) {
                Ok(manifest) => manifest,
                Err(error) => {
                    eprintln!(
                        "[qaqh-pet] 皮肤包清单解析失败 {}: {error}",
                        manifest_path.display()
                    );
                    continue;
                }
            };
            let mut by_path: HashMap<PathBuf, Arc<Pixmap>> = HashMap::new();
            let mut sprites = HashMap::new();
            for (key, rel) in &manifest.sprites {
                let image_path = dir.join(rel);
                let pixmap = match by_path.get(&image_path) {
                    Some(cached) => Arc::clone(cached),
                    None => match load_png_premultiplied(&image_path) {
                        Ok(pixmap) => {
                            let shared = Arc::new(pixmap);
                            by_path.insert(image_path.clone(), Arc::clone(&shared));
                            shared
                        }
                        Err(error) => {
                            eprintln!("[qaqh-pet] 立绘 {key} 加载失败: {error}");
                            continue;
                        }
                    },
                };
                sprites.insert(key.clone(), pixmap);
            }
            return Self { manifest, sprites };
        }
        Self {
            manifest: PackManifest::default(),
            sprites: HashMap::new(),
        }
    }

    /// 按姿态/情绪/眨眼挑选立绘（返回 None 时渲染层绘制内置矢量形象）。
    pub fn sprite_for(&self, pose: Pose, mood: Mood, blinking: bool) -> Option<&Pixmap> {
        let candidates: &[&str] = match pose {
            Pose::Picked => &["pick", "worry", "idle"],
            Pose::Gaming => match mood {
                Mood::Happy => &["happy", "gaming", "idle"],
                Mood::Worry => &["worry", "gaming", "idle"],
                _ => &["gaming", "handheld", "idle"],
            },
            Pose::Startled => &["startled", "worry", "gaming", "idle"],
            Pose::Working => &["working", "meditate", "idle"],
            Pose::WaitingApproval => &["waiting", "worry", "idle"],
            Pose::Handoff => &["handoff", "happy", "idle"],
            Pose::Doze => &["doze", "sleepy", "blink", "idle"],
            Pose::Idle => match mood {
                Mood::Worry => &["worry", "idle"],
                Mood::Sleepy => &["sleepy", "doze", "blink", "idle"],
                Mood::Happy => &["happy", "idle"],
                Mood::Normal => {
                    if blinking {
                        &["blink", "idle"]
                    } else {
                        &["idle"]
                    }
                }
            },
        };
        for key in candidates {
            if let Some(pixmap) = self.sprites.get(*key) {
                return Some(pixmap.as_ref());
            }
        }
        None
    }

    /// 取一句台词（列表为空时用 fallback）。
    pub fn pick_line<'a>(&'a self, list: &'a [String], idx: usize, fallback: &'a str) -> &'a str {
        if list.is_empty() {
            fallback
        } else {
            &list[idx % list.len()]
        }
    }
}

/// 皮肤包搜索根（顺序即优先级）。
pub fn pack_search_roots() -> Vec<PathBuf> {
    let mut roots = vec![data_root().join("pet-packs")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("packs"));
        if let Some(parent) = dir.parent().and_then(Path::parent) {
            roots.push(parent.join("packs"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("packs"));
    }
    roots
}

/// PNG 解码失败原因。
#[derive(Debug, thiserror::Error)]
pub enum PackError {
    /// 打开文件失败。
    #[error("打开 {path} 失败: {source}")]
    Io {
        /// 文件路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: std::io::Error,
    },
    /// PNG 解码失败。
    #[error("解码 {path} 失败: {source}")]
    Decode {
        /// 文件路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: png::DecodingError,
    },
    /// 像素格式不受支持（调色板外/非常规位深）。
    #[error("立绘 {path} 像素格式不受支持: {detail}")]
    Unsupported {
        /// 文件路径。
        path: PathBuf,
        /// 说明。
        detail: String,
    },
    /// 尺寸非法或内存分配失败。
    #[error("立绘 {path} 尺寸非法（{width}x{height}）")]
    InvalidSize {
        /// 文件路径。
        path: PathBuf,
        /// 宽。
        width: u32,
        /// 高。
        height: u32,
    },
}

/// 解码 PNG 并预乘 Alpha（BGRA/RGBA 统一成 tiny-skia 的 Premultiplied RGBA）。
pub fn load_png_premultiplied(path: &Path) -> Result<Pixmap, PackError> {
    let file = File::open(path).map_err(|source| PackError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|source| PackError::Decode {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|source| PackError::Decode {
            path: path.to_path_buf(),
            source,
        })?;
    let bytes = &buf[..info.buffer_size()];
    let size = IntSize::from_wh(info.width, info.height).ok_or_else(|| PackError::InvalidSize {
        path: path.to_path_buf(),
        width: info.width,
        height: info.height,
    })?;
    let mut pixmap =
        Pixmap::new(size.width(), size.height()).ok_or_else(|| PackError::InvalidSize {
            path: path.to_path_buf(),
            width: info.width,
            height: info.height,
        })?;
    let out = pixmap.data_mut();
    match info.color_type {
        png::ColorType::Rgba => {
            for (dst, src) in out.chunks_exact_mut(4).zip(bytes.chunks_exact(4)) {
                let alpha = src[3] as u32;
                dst[0] = ((src[0] as u32 * alpha + 127) / 255) as u8;
                dst[1] = ((src[1] as u32 * alpha + 127) / 255) as u8;
                dst[2] = ((src[2] as u32 * alpha + 127) / 255) as u8;
                dst[3] = src[3];
            }
        }
        png::ColorType::Rgb => {
            for (dst, src) in out.chunks_exact_mut(4).zip(bytes.chunks_exact(3)) {
                dst[0] = src[0];
                dst[1] = src[1];
                dst[2] = src[2];
                dst[3] = 255;
            }
        }
        other => {
            return Err(PackError::Unsupported {
                path: path.to_path_buf(),
                detail: format!("{other:?}"),
            });
        }
    }
    Ok(pixmap)
}
