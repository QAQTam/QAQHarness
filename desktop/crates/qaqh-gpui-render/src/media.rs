//! 内容寻址图片的本地预览(V3:原始字节经 `BlobTransfer` 传输,禁止 base64 内联)。
//!
//! 渲染层不发起网络/进程内请求:字节由调用方从 `SessionStore::blobs` 取好后传入,
//! 未到货时给「内容加载中」占位;`BlobCache` 到货会触发重渲染。
use gpui_kit::{AnyElement, Image, ImageFormat, ObjectFit, div, img, prelude::*, px};
use qaqh_protocol::{ContentHash, ImageRefView};
use std::{cell::RefCell, sync::Arc};

pub const MAX_IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_IMAGE_CACHE_ENTRIES: usize = 64;

thread_local! {
    static IMAGES: RefCell<crate::s3fifo::S3FifoCache<ContentHash, Arc<Image>>> =
        RefCell::new(crate::s3fifo::S3FifoCache::new(
            MAX_IMAGE_CACHE_BYTES,
            MAX_IMAGE_CACHE_ENTRIES,
        ));
}

/// 当前 UI 线程图片解码缓存 `(条目数, 驻留字节数)`。
pub fn image_cache_stats() -> (usize, usize) {
    IMAGES.with(|images| {
        let images = images.borrow();
        (images.len(), images.resident_bytes())
    })
}

fn image_format(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

fn cached_image(reference: &ImageRefView, bytes: Option<Arc<[u8]>>) -> Result<Arc<Image>, String> {
    let Some(bytes) = bytes else {
        return Err("内容加载中…".into());
    };
    let format = image_format(&reference.mime_type).ok_or("图片格式暂不支持")?;
    IMAGES.with(|images| {
        let mut images = images.borrow_mut();
        if let Some(image) = images.get(&reference.hash) {
            return Ok(image.clone());
        }
        let image = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        images.insert(reference.hash, image.clone(), bytes.len());
        Ok(image)
    })
}

/// 解析并命中 S3-FIFO 解码缓存的图片句柄（供 `AttachmentMedia::src` 等原生组件复用）。
pub fn image_arc(reference: &ImageRefView, bytes: Option<Arc<[u8]>>) -> Result<Arc<Image>, String> {
    cached_image(reference, bytes)
}

/// 时间线消息内联预览：保持原始宽高比，点击灯箱放大交互由调用方包层挂 `on_click`。
pub fn preview(reference: &ImageRefView, bytes: Option<Arc<[u8]>>) -> AnyElement {
    match cached_image(reference, bytes) {
        Ok(image) => img(image)
            .max_w(px(280.))
            .max_h(px(220.))
            .rounded(px(8.))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        Err(error) => div().text_xs().child(error).into_any_element(),
    }
}

/// 灯箱大图预览：保持原始宽高比，自适应视口上限。
pub fn lightbox(reference: &ImageRefView, bytes: Option<Arc<[u8]>>) -> AnyElement {
    match cached_image(reference, bytes) {
        Ok(image) => img(image)
            .max_w(px(960.))
            .max_h(px(720.))
            .rounded(px(8.))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        Err(error) => div().text_xs().child(error).into_any_element(),
    }
}

/// composer 附件缩略:52px 方图裁切;移除交互由调用方包层挂 on_click。
pub fn thumb(reference: &ImageRefView, bytes: Option<Arc<[u8]>>) -> AnyElement {
    match cached_image(reference, bytes) {
        Ok(image) => img(image)
            .w(px(52.))
            .h(px(52.))
            .rounded(px(8.))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        Err(error) => div().text_xs().child(error).into_any_element(),
    }
}
