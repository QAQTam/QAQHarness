use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tiny_skia::{IntSize, Pixmap};

use crate::state::{Mood, Pose, user_qaqh_dir};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PackLines {
    pub click: Vec<String>,
    pub double_click: Vec<String>,
    pub work_start: Vec<String>,
    pub work_end: Vec<String>,
    pub work_error: Vec<String>,
    pub waiting_user: Vec<String>,
    pub handoff: Vec<String>,
    pub low_balance: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PackManifest {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    /// key: idle / blink / worry / sleepy / gaming / working / pick / handoff / doze
    pub sprites: HashMap<String, String>,
    pub lines: PackLines,
}

impl Default for PackManifest {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            name: "星灵 Astra".to_string(),
            author: "QAQ-Harness".to_string(),
            version: "0.1.0".to_string(),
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

pub struct LoadedPack {
    pub manifest: PackManifest,
    /// 已解码并按文件路径去重共享的预乘透明 PNG 立绘（多姿态复用同一张图时不重复占内存）。
    pub sprites: HashMap<String, Arc<Pixmap>>,
}

impl LoadedPack {
    pub fn load(pack_id: &str) -> Self {
        for root in pack_search_roots() {
            let dir = root.join(pack_id);
            let manifest_path = dir.join("pack.json");
            if let Ok(raw) = std::fs::read_to_string(&manifest_path)
                && let Ok(manifest) = serde_json::from_str::<PackManifest>(&raw)
            {
                let mut by_path: HashMap<PathBuf, Arc<Pixmap>> = HashMap::new();
                let mut sprites = HashMap::new();
                for (key, rel) in &manifest.sprites {
                    let img_path = dir.join(rel);
                    let pix = if let Some(cached) = by_path.get(&img_path) {
                        Arc::clone(cached)
                    } else if let Some(loaded) = load_png_premultiplied(&img_path) {
                        let arc = Arc::new(loaded);
                        by_path.insert(img_path, Arc::clone(&arc));
                        arc
                    } else {
                        continue;
                    };
                    sprites.insert(key.clone(), pix);
                }
                return Self { manifest, sprites };
            }
        }
        Self {
            manifest: PackManifest::default(),
            sprites: HashMap::new(),
        }
    }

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
            if let Some(pix) = self.sprites.get(*key) {
                return Some(pix.as_ref());
            }
        }
        None
    }

    pub fn pick_line<'a>(&'a self, list: &'a [String], idx: usize, fallback: &'a str) -> &'a str {
        if list.is_empty() {
            fallback
        } else {
            &list[idx % list.len()]
        }
    }
}

fn pack_search_roots() -> Vec<PathBuf> {
    let mut roots = vec![user_qaqh_dir().join("pet-packs")];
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

fn load_png_premultiplied(path: &Path) -> Option<Pixmap> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let size = IntSize::from_wh(info.width, info.height)?;
    let mut pixmap = Pixmap::new(size.width(), size.height())?;
    let out = pixmap.data_mut();
    match info.color_type {
        png::ColorType::Rgba => {
            for (dst, src) in out.chunks_exact_mut(4).zip(bytes.chunks_exact(4)) {
                let a = src[3] as u32;
                dst[0] = ((src[0] as u32 * a + 127) / 255) as u8;
                dst[1] = ((src[1] as u32 * a + 127) / 255) as u8;
                dst[2] = ((src[2] as u32 * a + 127) / 255) as u8;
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
        _ => return None,
    }
    Some(pixmap)
}
