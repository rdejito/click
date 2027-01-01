use nokhwa::pixel_format::RgbAFormat;
use nokhwa::utils::{ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType};
use nokhwa::CallbackCamera;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Frame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}
impl Frame {
    pub fn clone_for_ui(&self) -> Frame { self.clone() }
}

struct Device {
    name: String,
    index: CameraIndex,
}

/// Native camera backend via nokhwa (V4L2 on Linux), capturing on a
/// background thread.
///
/// The capture thread keeps only the *newest* decoded frame in a shared
/// slot — stale frames are dropped, never queued. This matters: calling
/// the blocking `frame()` + MJPEG decode on the UI thread stalls the
/// event loop, and buffered frames then play back with growing delay.
pub struct CameraService {
    devices: Vec<Device>,
    active: usize,
    status: String,
    info: String,
    latest: Arc<Mutex<Option<(u64, Frame)>>>,
    cam: Option<CallbackCamera>,
    last_seen: u64,
}

impl CameraService {
    pub fn new() -> Self {
        let mut devices: Vec<Device> = match nokhwa::query(ApiBackend::Auto) {
            Ok(infos) => infos
                .into_iter()
                .map(|i| Device { name: i.human_name(), index: i.index().clone() })
                .collect(),
            Err(_) => Vec::new(),
        };
        // UVC cameras appear twice in V4L2: a real video node plus a
        // metadata-only node (e.g. /dev/video0 + /dev/video1 for one
        // webcam), and nokhwa reports both. Probe each device with the
        // format we need and keep only the ones that can actually
        // deliver video, so the picker shows one entry per camera.
        let wanted = CameraFormat::new_from(1280, 720, FrameFormat::MJPEG, 30);
        let req = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(wanted));
        let keep: Vec<bool> = devices
            .iter()
            .map(|d| nokhwa::Camera::new(d.index.clone(), req).is_ok())
            .collect();
        if keep.iter().any(|&k| k) {
            devices = devices
                .into_iter()
                .zip(keep)
                .filter(|(_, k)| *k)
                .map(|(d, _)| d)
                .collect();
        }
        let info = if devices.is_empty() {
            "No cameras found".to_string()
        } else {
            devices.iter().map(|d| d.name.clone()).collect::<Vec<_>>().join("\n")
        };
        Self {
            devices,
            active: 0,
            status: "Not opened".into(),
            info,
            latest: Arc::new(Mutex::new(None)),
            cam: None,
            last_seen: 0,
        }
    }

    pub fn camera_names(&self) -> Vec<slint::SharedString> {
        if self.devices.is_empty() {
            vec!["No cameras found".into()]
        } else {
            self.devices.iter().map(|d| d.name.clone().into()).collect()
        }
    }
    pub fn active_index(&self) -> usize { self.active }
    pub fn status(&self) -> &str { &self.status }
    pub fn info_text(&self) -> &str { &self.info }

    fn stop_existing(&mut self) {
        // Dropping CallbackCamera stops its capture thread.
        self.cam = None;
        if let Ok(mut g) = self.latest.lock() {
            *g = None;
        }
        self.last_seen = 0;
    }

    pub fn open(&mut self, index: usize) -> Result<(), String> {
        self.stop_existing();
        if self.devices.is_empty() {
            self.status = "No camera found".into();
            return Err("No camera found (nokhwa query returned no devices)".into());
        }
        // nokhwa may list duplicate/metadata nodes first that reject the
        // requested format (observed on the HD WebCam): probe starting at
        // the requested index, then fall back to the other devices.
        let start = index.min(self.devices.len() - 1);
        let mut last_err = String::new();
        let mut opened: Option<(usize, CallbackCamera, String)> = None;
        for step in 0..self.devices.len() {
            let idx = (start + step) % self.devices.len();
            let device = &self.devices[idx];
            let wanted = CameraFormat::new_from(1280, 720, FrameFormat::MJPEG, 30);
            let req = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(wanted));

            // CallbackCamera runs nokhwa's capture loop on its own thread
            // (plain Camera is not Send). The callback decodes off the UI
            // thread and publishes only the newest frame, dropping stale
            // ones instead of letting them queue up and play back late.
            let latest = self.latest.clone();
            let seq = Arc::new(AtomicU64::new(0));
            let seq_cb = seq.clone();
            let callback = move |buffer: nokhwa::Buffer| {
                let Ok(img) = buffer.decode_image::<RgbAFormat>() else { return };
                let (w, h) = (img.width(), img.height());
                let rgba: Vec<u8> = img.into_raw().into_iter().collect();
                let n = seq_cb.fetch_add(1, Ordering::SeqCst) + 1;
                if let Ok(mut g) = latest.lock() {
                    *g = Some((n, Frame { rgba, width: w, height: h }));
                }
            };
            match CallbackCamera::new(device.index.clone(), req, callback) {
                Ok(mut cam) => match cam.open_stream() {
                    Ok(()) => {
                        let fmt = cam.camera_format().map_err(|e| e.to_string())?;
                        let res = fmt.resolution();
                        let info = format!(
                            "{} — {}×{} @ {} fps — {:?} (nokhwa/V4L2)",
                            device.name, res.width_x, res.height_y, fmt.frame_rate(), fmt.format()
                        );
                        opened = Some((idx, cam, info));
                        break;
                    }
                    Err(e) => last_err = e.to_string(),
                },
                Err(e) => last_err = e.to_string(),
            }
        }
        let (idx, cam, info) = opened.ok_or(last_err)?;
        self.active = idx;
        self.info = info;
        self.status = "Camera ready".into();
        self.cam = Some(cam);
        Ok(())
    }

    /// Returns the newest frame only if it arrived since the last call,
    /// so the UI skips re-rendering (and recording skips re-writing)
    /// duplicate frames.
    pub fn next_frame(&mut self, mirror: bool) -> Result<Option<Frame>, String> {
        let snapshot = {
            let g = self.latest.lock().map_err(|e| e.to_string())?;
            g.clone()
        };
        let Some((seq, frame)) = snapshot else { return Ok(None) };
        if seq == self.last_seen {
            return Ok(None);
        }
        self.last_seen = seq;
        let frame = if mirror {
            Frame {
                rgba: flip_horizontal(&frame.rgba, frame.width as usize, frame.height as usize),
                ..frame
            }
        } else {
            frame
        };
        Ok(Some(frame))
    }
}

impl Drop for CameraService {
    fn drop(&mut self) {
        self.stop_existing();
    }
}

pub fn flip_horizontal(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst = (y * w + (w - 1 - x)) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    out
}
