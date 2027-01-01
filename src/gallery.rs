use crate::GalleryItem;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::path::Path;

pub fn collect_items(dir: &str) -> Vec<GalleryItem> {
    let mut items = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return items };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH));
    paths.reverse();
    for p in paths {
        let Some(ext) = p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()) else { continue };
        let is_video = matches!(ext.as_str(), "mp4" | "webm" | "mkv" | "mov");
        let is_photo = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp");
        if !is_photo && !is_video { continue; }
        let thumb = if is_photo { thumbnail(&p) } else { slint::Image::default() };
        items.push(GalleryItem {
            name: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default().into(),
            path: p.to_string_lossy().into_owned().into(),
            thumb,
            is_video,
        });
    }
    items
}






/// Full-size (capped) picture for the gallery viewer popup.
pub fn load_picture(path: &str) -> Image {
    let Ok(img) = image::open(path) else { return Image::default() };
    let pic = img.thumbnail(1600, 1200).to_rgba8();
    let (w, h) = (pic.width(), pic.height());
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    buf.make_mut_bytes().copy_from_slice(pic.as_raw());
    Image::from_rgba8(buf)
}


fn thumbnail(path: &Path) -> Image {
    let Ok(img) = image::open(path) else { return Image::default() };
    let thumb = img.thumbnail(320, 200).to_rgba8();
    let (w, h) = (thumb.width(), thumb.height());
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    buf.make_mut_bytes().copy_from_slice(thumb.as_raw());
    Image::from_rgba8(buf)
}

pub fn open_path(path: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}


pub fn delete_path(path: &str) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| e.to_string())
}
