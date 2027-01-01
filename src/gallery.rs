use crate::GalleryItem;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::path::Path;

thread_local! {
    /// Paths ticked in gallery Select mode (UI is single-threaded).
    static SELECTED: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

pub fn selected_snapshot() -> std::collections::HashSet<String> {
    SELECTED.with(|s| s.borrow().clone())
}
pub fn toggle_selected(path: &str) -> usize {
    SELECTED.with(|s| {
        let mut set = s.borrow_mut();
        if !set.remove(path) { set.insert(path.to_string()); }
        set.len()
    })
}
pub fn clear_selected() { SELECTED.with(|s| s.borrow_mut().clear()); }
pub fn select_all_paths(paths: Vec<String>) -> usize {
    SELECTED.with(|s| {
        let mut set = s.borrow_mut();
        *set = paths.into_iter().collect();
        set.len()
    })
}
pub fn selected_paths() -> Vec<String> {
    SELECTED.with(|s| s.borrow().iter().cloned().collect())
}

pub fn collect_items(dir: &str, selected: &std::collections::HashSet<String>) -> Vec<GalleryItem> {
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
        let thumb = if is_photo { thumbnail(&p) } else { video_thumbnail(&p) };
        items.push(GalleryItem {
            name: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default().into(),
            path: p.to_string_lossy().into_owned().into(),
            thumb,
            is_video,
            selected: selected.contains(&p.to_string_lossy().into_owned()),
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


/// Cached frame grab (at ~1s) so video tiles aren't blank; regenerates
/// only when the source file changes. Falls back to an empty image.
pub fn video_poster(path: &str) -> Image { video_thumbnail(Path::new(path)) }


fn video_thumbnail(path: &Path) -> Image {
    use std::hash::{Hash, Hasher};
    let cache_dir = std::env::var("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache")
        })
        .join("click/thumbs");
    let _ = std::fs::create_dir_all(&cache_dir);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut h);
    if let Ok(m) = std::fs::metadata(path) {
        if let Ok(t) = m.modified() { t.hash(&mut h); }
        m.len().hash(&mut h);
    }
    let cached = cache_dir.join(format!("{:x}.png", h.finish()));
    // Cache key already includes source mtime+size, so existence = fresh.
    let fresh = cached.exists();
    if !fresh {
        let _ = std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-ss", "1", "-i"])
            .arg(path).args(["-frames:v", "1", "-vf", "scale=320:-2"])
            .arg(&cached).status();
    }
    if cached.exists() { thumbnail(&cached) } else { Image::default() }
}


/// (width, height) of a video via ffprobe, for sizing playback frames.
pub fn probe_dims(path: &str) -> Option<(u32, u32)> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0",
               "-show_entries", "stream=width,height", "-of", "csv=p=0", path])
        .output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut it = text.trim().split(',');
    let w: u32 = it.next()?.trim().parse().ok()?;
    let h: u32 = it.next()?.trim().parse().ok()?;
    Some((w, h))
}


/// Average frame rate (e.g. 30.0), for pacing decoded frames in sync
/// with the audio track during in-app playback.
pub fn probe_fps(path: &str) -> f64 {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0",
               "-show_entries", "stream=avg_frame_rate,r_frame_rate", "-of", "csv=p=0", path])
        .output().ok();
    let Some(out) = out else { return 30.0 };
    let text = String::from_utf8_lossy(&out.stdout);
    for part in text.trim().split(',') {
        let mut it = part.trim().split('/');
        let (Some(n), Some(d)) = (it.next(), it.next()) else { continue };
        if let (Ok(n), Ok(d)) = (n.parse::<f64>(), d.parse::<f64>()) {
            if d > 0.0 && n > 0.0 { return n / d; }
        }
    }
    30.0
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


/// Compress one file in place (via a temp file): photos are re-encoded as
/// JPEG q82, videos re-encoded with x264 CRF 28. Returns (old, new) sizes.
pub fn compress_path(path: &str) -> Result<(u64, u64), String> {
    let p = Path::new(path);
    let old = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let ext = p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()).unwrap_or_default();
    let is_video = matches!(ext.as_str(), "mp4" | "webm" | "mkv" | "mov");
    let tmp_ext = if is_video { "mp4" } else { "jpg" };
    let tmp = p.with_extension(format!("compressed.{tmp_ext}"));
    if is_video {
        let st = std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-i", path,
                   "-c:v", "libx264", "-crf", "28", "-preset", "fast",
                   "-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart"])
            .arg(&tmp).status().map_err(|e| e.to_string())?;
        if !st.success() { let _ = std::fs::remove_file(&tmp); return Err("ffmpeg failed".into()); }
        let new_size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if new_size >= old && old > 0 { let _ = std::fs::remove_file(&tmp); return Ok((old, old)); }
        std::fs::rename(&tmp, p).map_err(|e| e.to_string())?;
        Ok((old, new_size))
    } else {
        let img = image::open(path).map_err(|e| e.to_string())?;
        let rgb = img.to_rgb8();
        let mut buf = Vec::new();
        {
            use image::ImageEncoder;
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
            enc.write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())?;
        }
        std::fs::write(&tmp, &buf).map_err(|e| e.to_string())?;
        let new_size = buf.len() as u64;
        if new_size >= old && old > 0 && tmp.extension().and_then(|e| e.to_str()) == Some(ext.as_str()) {
            let _ = std::fs::remove_file(&tmp); return Ok((old, old));
        }
        // Replace the original (renaming .png -> .jpg when needed).
        let dest = p.with_extension("jpg");
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        if dest != p { let _ = std::fs::remove_file(p); }
        Ok((old, new_size))
    }
}


pub fn delete_path(path: &str) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| e.to_string())
}
