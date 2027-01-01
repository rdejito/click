use std::process::Command;

#[derive(Clone)]
pub struct MicDevice {
    /// PulseAudio source name, passed to ffmpeg's pulse input.
    pub name: String,
    /// Human-readable label for the picker.
    pub label: String,
}

/// Enumerate real input sources via pactl (PipeWire/PulseAudio), skipping
/// monitor sources. Falls back to a single "default" entry when pactl is
/// unavailable or reports no sources, so ffmpeg's `default` still works.
pub fn enumerate_mics() -> Vec<MicDevice> {
    let mut mics = Vec::new();
    if let Ok(out) = Command::new("pactl").args(["list", "sources"]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let (mut name, mut desc, mut monitor) = (None::<String>, None::<String>, false);
            let flush = |name: &Option<String>, desc: &Option<String>, monitor: bool, mics: &mut Vec<MicDevice>| {
                if monitor { return; }
                if let Some(n) = name {
                    let label = desc.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| n.clone());
                    mics.push(MicDevice { name: n.clone(), label });
                }
            };
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with("Source #") {
                    flush(&name, &desc, monitor, &mut mics);
                    name = None; desc = None; monitor = false;
                } else if let Some(v) = line.strip_prefix("Name: ") {
                    name = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("Description: ") {
                    desc = Some(v.trim().to_string());
                } else if line == "Monitor: yes" {
                    monitor = true;
                }
            }
            flush(&name, &desc, monitor, &mut mics);
        }
    }
    mics.retain(|m| !m.name.ends_with(".monitor"));
    if mics.is_empty() {
        mics.push(MicDevice { name: "default".into(), label: "Default microphone".into() });
    }
    mics
}

/// Current raw volume (65536 = 100%) of a source, from pactl.
pub fn get_source_volume(name: &str) -> Option<u32> {
    let out = Command::new("pactl").args(["get-source-volume", name]).output().ok()?;
    if !out.status.success() { return None; }
    let text = String::from_utf8_lossy(&out.stdout);
    let idx = text.find("front-left:").map(|i| i + "front-left:".len()).unwrap_or(0);
    text[idx..].split_whitespace().find_map(|t| t.parse::<u32>().ok())
}

pub fn set_source_volume(name: &str, raw: u32) {
    let _ = Command::new("pactl").args(["set-source-volume", name, &raw.to_string()]).status();
}

/// The system default source name (pactl info), if any.
pub fn default_source_name() -> Option<String> {
    let out = Command::new("pactl").arg("info").output().ok()?;
    if !out.status.success() { return None; }
    String::from_utf8_lossy(&out.stdout).lines()
        .find_map(|l| l.trim().strip_prefix("Default Source: "))
        .map(|s| s.trim().to_string())
}
