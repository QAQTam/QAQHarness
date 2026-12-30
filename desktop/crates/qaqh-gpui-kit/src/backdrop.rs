//! 分层 SVG/PNG 背景贴图引擎与离屏预模糊缓存:
//! - 支持内置 `builtin:` SVG 资产与外部主题目录的 `.svg` / `.png` / `.jpg` / `.webp`;
//! - 模糊度在离屏光栅化阶段一次性降采样 + `image::imageops::fast_blur` 生成并按
//!   `(source_key, blur_bucket)` 缓存为 `Arc<gpui_kit::Image>`,渲染每帧零模糊开销;
//! - 渲染层采用 L0 底色 + L1 多层贴图 + L2 文字保护面纱(Scrim)三层合成,保证正文可读性。

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Hsla, Image, ImageFormat, ImageSource, ObjectFit, div, img, px,
};
use image::imageops::FilterType;
use image::{ImageBuffer, Rgba, RgbaImage};

use crate::theme::Appearance;
use crate::theme_pack::{
    BackgroundLayer, LayerAnchor, LayerFit, ThemeDefinition, resolve_safe_asset_path,
};

/// 离屏模糊前最大长边像素:兼顾 Retina 清晰度与 <5ms 离屏预模糊速度。
const MAX_BLUR_RASTER_DIM: u32 = 720;
/// 缓存条目上限,防止用户反复拖动模糊滑块导致内存无界增长。
pub const MAX_CACHE_ENTRIES: usize = 32;

/// 内置主题背景贴图字节表。
pub fn builtin_asset_bytes(key: &str) -> Option<&'static [u8]> {
    match key {
        "themes/christmas-hearth/warm_hearth_glow_dark.svg" => Some(include_bytes!(
            "../../../assets/themes/christmas-hearth/warm_hearth_glow_dark.svg"
        )),
        "themes/christmas-hearth/winter_snow_light.svg" => Some(include_bytes!(
            "../../../assets/themes/christmas-hearth/winter_snow_light.svg"
        )),
        "themes/christmas-hearth/pine_branch_tr.svg" => Some(include_bytes!(
            "../../../assets/themes/christmas-hearth/pine_branch_tr.svg"
        )),
        "themes/christmas-hearth/snowflakes_veil.svg" => Some(include_bytes!(
            "../../../assets/themes/christmas-hearth/snowflakes_veil.svg"
        )),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    theme_id: String,
    source: String,
    blur_bucket: u8,
}

static BACKDROP_CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<Arc<Image>>>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<CacheKey, Option<Arc<Image>>>> {
    BACKDROP_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 切换主题或重载外部主题目录时清空离屏贴图缓存。
pub fn clear_cache() {
    if let Ok(mut map) = cache().lock() {
        map.clear();
    }
}

/// 当前离屏背景贴图缓存条目数；未初始化时返回 `0`。
pub fn cache_len() -> usize {
    BACKDROP_CACHE
        .get()
        .and_then(|lock| lock.try_lock().ok())
        .map(|map| map.len())
        .unwrap_or(0)
}

/// 将原始 SVG 或位图字节光栅化并在需要时执行离屏高斯近似模糊,返回 RGBA 图像。
pub fn rasterize_and_blur(bytes: &[u8], is_svg: bool, blur_px: f32) -> Result<RgbaImage, String> {
    let mut rgba = if is_svg {
        rasterize_svg(bytes, MAX_BLUR_RASTER_DIM)?
    } else {
        decode_raster_image(bytes, MAX_BLUR_RASTER_DIM)?
    };

    let sigma = (blur_px.clamp(0.0, 40.0) * 0.55).max(0.0);
    if sigma >= 0.4 {
        rgba = image::imageops::fast_blur(&rgba, sigma);
    }
    Ok(rgba)
}

fn rasterize_svg(bytes: &[u8], max_dim: u32) -> Result<RgbaImage, String> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &opt).map_err(|e| format!("svg parse: {e}"))?;
    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);
    let scale = (max_dim as f32 / src_w.max(src_h)).clamp(0.25, 1.5);
    let target_w = ((src_w * scale).round() as u32).clamp(1, max_dim * 2);
    let target_h = ((src_h * scale).round() as u32).clamp(1, max_dim * 2);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h)
        .ok_or_else(|| "pixmap allocation failed".to_owned())?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        target_w as f32 / src_w,
        target_h as f32 / src_h,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny-skia 输出为 premultiplied RGBA,还原为 straight RGBA 供 image/PNG 编码。
    let mut out = vec![0u8; (target_w * target_h * 4) as usize];
    let (dst_chunks, _) = out.as_chunks_mut::<4>();
    let (src_chunks, _) = pixmap.data().as_chunks::<4>();
    for (dst, src) in dst_chunks.iter_mut().zip(src_chunks.iter()) {
        let a = src[3];
        if a == 0 {
            *dst = [0, 0, 0, 0];
        } else if a == 255 {
            *dst = *src;
        } else {
            let af = f32::from(a) / 255.0;
            dst[0] = (f32::from(src[0]) / af).clamp(0.0, 255.0).round() as u8;
            dst[1] = (f32::from(src[1]) / af).clamp(0.0, 255.0).round() as u8;
            dst[2] = (f32::from(src[2]) / af).clamp(0.0, 255.0).round() as u8;
            dst[3] = a;
        }
    }

    ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(target_w, target_h, out)
        .ok_or_else(|| "rgba buffer size mismatch".to_owned())
}

fn decode_raster_image(bytes: &[u8], max_dim: u32) -> Result<RgbaImage, String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| format!("image decode: {e}"))?;
    let (w, h) = (decoded.width(), decoded.height());
    let resized = if w.max(h) > max_dim {
        decoded.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        decoded
    };
    Ok(resized.to_rgba8())
}

fn encode_png_image(rgba: &RgbaImage) -> Result<Arc<Image>, String> {
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba.clone())
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("png encode: {e}"))?;
    Ok(Arc::new(Image::from_bytes(ImageFormat::Png, buf.into_inner())))
}

fn load_layer_bytes(theme: &ThemeDefinition, source: &str) -> Option<(Vec<u8>, bool)> {
    let trimmed = source.trim();
    if let Some(builtin_key) = trimmed.strip_prefix("builtin:") {
        let bytes = builtin_asset_bytes(builtin_key)?;
        let is_svg = builtin_key.to_ascii_lowercase().ends_with(".svg");
        return Some((bytes.to_vec(), is_svg));
    }

    let base_dir = theme.base_dir.as_deref()?;
    let resolved = resolve_safe_asset_path(base_dir, trimmed)?;
    let bytes = std::fs::read(&resolved).ok()?;
    let is_svg = is_svg_path(&resolved);
    Some((bytes, is_svg))
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn cached_layer_image(
    theme: &ThemeDefinition,
    layer: &BackgroundLayer,
    effective_blur_px: f32,
) -> Option<Arc<Image>> {
    let blur_bucket = effective_blur_px.clamp(0.0, 40.0).round() as u8;
    let key = CacheKey {
        theme_id: theme.id.clone(),
        source: layer.source.clone(),
        blur_bucket,
    };

    if let Ok(map) = cache().lock()
        && let Some(hit) = map.get(&key)
    {
        return hit.clone();
    }

    let built = load_layer_bytes(theme, &layer.source).and_then(|(bytes, is_svg)| {
        match rasterize_and_blur(&bytes, is_svg, f32::from(blur_bucket))
            .and_then(|rgba| encode_png_image(&rgba))
        {
            Ok(image) => Some(image),
            Err(err) => {
                eprintln!(
                    "qaqh-gpui: 背景贴图 {:?} 渲染失败({err})",
                    layer.source
                );
                None
            }
        }
    });

    if let Ok(mut map) = cache().lock() {
        if map.len() >= MAX_CACHE_ENTRIES {
            map.clear();
        }
        map.insert(key, built.clone());
    }
    built
}

/// 渲染窗口根层的 L0+L1+L2 分层背景贴图栈(绝对定位在所有 UI 之下,零交互阻挡)。
pub fn render_backdrop(
    theme: &ThemeDefinition,
    appearance: Appearance,
    global_opacity: f32,
    global_blur_px: f32,
    base_bg: Hsla,
) -> Option<AnyElement> {
    if !theme.background.has_layers() || global_opacity <= 0.005 {
        return None;
    }

    let mut stack = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .bg(base_bg);

    let mut rendered_any = false;
    for layer in &theme.background.layers {
        if !layer.enabled || !layer.appearance.matches(appearance) {
            continue;
        }
        let eff_opacity = (layer.opacity * global_opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.005 {
            continue;
        }
        // 以主题默认模糊为基准,用户全局模糊滑块叠加偏移(保证 Corner 装饰不被过度糊掉)。
        let blur_delta = global_blur_px - theme.background.default_blur_px;
        let eff_blur = if layer.fit == LayerFit::Corner {
            (layer.blur_px + (blur_delta * 0.25).max(0.0)).clamp(0.0, 20.0)
        } else {
            (layer.blur_px + blur_delta).clamp(0.0, 40.0)
        };

        let Some(image) = cached_layer_image(theme, layer, eff_blur) else {
            continue;
        };
        rendered_any = true;

        let element = match layer.fit {
            LayerFit::Cover => img(ImageSource::Image(image))
                .size_full()
                .object_fit(ObjectFit::Cover)
                .opacity(eff_opacity)
                .into_any_element(),
            LayerFit::Contain => img(ImageSource::Image(image))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .opacity(eff_opacity)
                .into_any_element(),
            LayerFit::Corner => {
                let w = layer.width_px.unwrap_or(320.0);
                let h = layer.height_px.unwrap_or(240.0);
                let mut holder = div().absolute().w(px(w)).h(px(h));
                holder = match layer.anchor {
                    LayerAnchor::TopLeft => holder.top_0().left_0(),
                    LayerAnchor::TopRight => holder.top_0().right_0(),
                    LayerAnchor::BottomLeft => holder.bottom_0().left_0(),
                    LayerAnchor::BottomRight => holder.bottom_0().right_0(),
                    LayerAnchor::Top => holder.top_0().left_0().right_0(),
                    LayerAnchor::Bottom => holder.bottom_0().left_0().right_0(),
                    LayerAnchor::Center => holder.inset_0(),
                };
                holder
                    .child(
                        img(ImageSource::Image(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .opacity(eff_opacity),
                    )
                    .into_any_element()
            }
        };

        stack = stack.child(div().absolute().inset_0().child(element));
    }

    if !rendered_any {
        return None;
    }

    Some(stack.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_christmas_svgs_rasterize_cleanly() {
        for key in [
            "themes/christmas-hearth/warm_hearth_glow_dark.svg",
            "themes/christmas-hearth/winter_snow_light.svg",
            "themes/christmas-hearth/pine_branch_tr.svg",
            "themes/christmas-hearth/snowflakes_veil.svg",
        ] {
            let bytes = builtin_asset_bytes(key).expect("builtin asset exists");
            let img = rasterize_and_blur(bytes, true, 6.0).expect("rasterize svg");
            assert!(img.width() > 0 && img.height() > 0);
            assert!(
                img.pixels().any(|p| p[3] > 0),
                "SVG {key} 栅格化后应包含可见像素"
            );
        }
    }

    #[test]
    fn blur_smooths_sharp_step_edge_on_png() {
        // 构造一张左黑右白锐边 PNG,验证离屏模糊真正生效
        let mut sharp = RgbaImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let v = if x < 32 { 0 } else { 255 };
                sharp.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        let mut png_bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(sharp)
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .expect("encode png");
        let raw = png_bytes.into_inner();

        let unblurred = rasterize_and_blur(&raw, false, 0.0).expect("unblurred");
        let blurred = rasterize_and_blur(&raw, false, 12.0).expect("blurred");

        // 未模糊时 x=31 是纯黑 0, x=32 是纯白 255
        assert_eq!(unblurred.get_pixel(31, 32)[0], 0);
        assert_eq!(unblurred.get_pixel(32, 32)[0], 255);

        // 模糊后边界像素应出现柔和过渡灰阶
        let left_edge = blurred.get_pixel(31, 32)[0];
        let right_edge = blurred.get_pixel(32, 32)[0];
        assert!(
            left_edge > 20 && right_edge < 235,
            "模糊后边界应平滑过渡,实际 left={left_edge}, right={right_edge}"
        );
    }
}
