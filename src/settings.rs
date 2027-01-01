use crate::camera::{flip_horizontal, Frame};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool { true }

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub output_dir: String,
    pub name_prefix: String,
    pub mirror: bool,
    #[serde(default = "default_true")]
    pub shutter_sound: bool,
    pub camera_index: usize,
    /// PulseAudio source name for recording audio ("default" = system default).
    #[serde(default = "default_mic_source")]
    pub mic_source: String,
    #[serde(default)]
    pub audio_muted: bool,
}

fn default_mic_source() -> String { "default".into() }

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        Self {
            output_dir: format!("{home}/Pictures/click"),
            name_prefix: "click".into(),
            mirror: false,
            shutter_sound: true,
            camera_index: 0,
            mic_source: "default".into(),
            audio_muted: false,
        }
    }
}

impl Settings {
    fn config_path() -> PathBuf {
        let base = std::env::var("XDG_CONFIG_HOME")
            .unwrap_or_else(|_| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
        PathBuf::from(base).join("click/settings.json")
    }

    pub fn load() -> Self {
        match std::fs::read_to_string(Self::config_path()) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        if let Some(parent) = Self::config_path().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::config_path(), s);
        }
    }

    pub fn output_path(&self, ext: &str) -> PathBuf {
        let _ = std::fs::create_dir_all(&self.output_dir);
        let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let prefix = if self.name_prefix.trim().is_empty() { "click" } else { self.name_prefix.trim() };
        Path::new(&self.output_dir).join(format!("{prefix}_{stamp}.{ext}"))
    }

    pub fn save_photo(&self, frame: &Frame, mirror: bool) -> Result<PathBuf, String> {
        let path = self.output_path("png");
        let data = if mirror {
            flip_horizontal(&frame.rgba, frame.width as usize, frame.height as usize)
        } else {
            frame.rgba.clone()
        };
        let img = image::RgbaImage::from_raw(frame.width, frame.height, data)
            .ok_or("bad frame size")?;
        img.save(&path).map_err(|e| e.to_string())?;
        Ok(path)
    }
}
