mod audio;
mod camera;
mod gallery;
mod settings;

use camera::{flip_horizontal, CameraService, Frame};
use gallery::{collect_items, open_path, delete_path};
use settings::Settings;
use slint::{ComponentHandle, ModelRc, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::include_modules!();

const RECORD_FPS: f64 = 30.0;

struct Recorder {
    child: Child,
    stdin: std::process::ChildStdin,
    path: String,
    started: Instant,
    frames_written: u64,
    last_rgba: Vec<u8>,
    /// Mirror setting locked in at record start (toggling it mid-recording
    /// flips the preview only, not the video already being written).
    mirror: bool,
    width: u32,
    height: u32,
    /// (source, previous raw volume) if we lowered it for this recording.
    prev_mic_volume: Option<(String, u32)>,
}

impl Recorder {
    /// ffmpeg is told the pipe is CFR 30fps, so the frame count must track
    /// wall-clock time, not camera delivery. Duplicate the last frame to
    /// fill gaps (sample-and-hold); cap the per-call catch-up burst so a
    /// long stall doesn't block the UI writing gigabytes of duplicates.
    fn fill(&mut self, max_burst: u64) {
        if self.last_rgba.is_empty() {
            return;
        }
        let target = (self.started.elapsed().as_secs_f64() * RECORD_FPS) as u64;
        if target > self.frames_written + max_burst {
            self.frames_written = target - max_burst;
        }
        while self.frames_written < target {
            if self.stdin.write_all(&self.last_rgba).is_err() {
                break;
            }
            self.frames_written += 1;
        }
    }
}

/// In-app video playback: two ffmpeg processes (video→raw RGBA pipe,
/// audio→raw s16 pipe→paplay) paced to a shared start instant so A/V
/// stay in sync; the UI timer polls frames (never blocks). Pausing
/// SIGSTOPs the helper processes. `stop` tells the threads to die when
/// the viewer closes and this is dropped.
struct VideoPlayer {
    rx: std::sync::mpsc::Receiver<(Vec<u8>, u32, u32)>,
    paused: bool,
    pids: Vec<u32>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn start_video_player(path: &str) -> Option<VideoPlayer> {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let (w, h) = gallery::probe_dims(path)?;
    let fps = gallery::probe_fps(path).clamp(1.0, 240.0);
    let out_w = w.min(854);
    let out_h = (((h as u64 * out_w as u64 / w as u64) / 2) * 2).max(2) as u32;
    let frame_bytes = (out_w * out_h * 4) as usize;
    let (tx, rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, u32, u32)>(4);
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let mut pids = Vec::new();

    // --- video pipeline ---
    let mut vchild = Command::new("ffmpeg")
        .args(["-v", "error", "-i", path,
               "-vf", &format!("scale={out_w}:{out_h}"),
               "-f", "rawvideo", "-pix_fmt", "rgba", "-an", "pipe:1"])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().ok()?;
    pids.push(vchild.id());
    let mut vout = vchild.stdout.take().unwrap();
    let stop_v = stop.clone();
    std::thread::spawn(move || {
        let frame_dur = Duration::from_secs_f64(1.0 / fps);
        let mut buf = vec![0u8; frame_bytes];
        let mut n = 0u64;
        loop {
            if stop_v.load(Ordering::SeqCst) { break; }
            if vout.read_exact(&mut buf).is_err() { break; }
            // Pace to wall-clock so frames don't race ahead of the audio.
            let target = start + frame_dur * n as u32;
            let now = Instant::now();
            if target > now { std::thread::sleep(target - now); }
            if tx.send((buf.clone(), out_w, out_h)).is_err() { break; } // viewer closed
            n += 1;
        }
        stop_v.store(true, Ordering::SeqCst);
        let _ = vchild.kill();
        let _ = vchild.wait();
    });

    // --- audio pipeline: ffmpeg s16 -> paplay, paced in 100ms chunks ---
    if let (Ok(mut achild), Ok(mut player)) = (
        Command::new("ffmpeg")
            .args(["-v", "error", "-i", path, "-vn", "-f", "s16le", "-ac", "1", "-ar", "44100", "pipe:1"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn(),
        Command::new("paplay")
            .args(["--raw", "--format=s16le", "--channels=1", "--rate=44100"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(),
    ) {
        pids.push(achild.id());
        pids.push(player.id());
        let mut ain = achild.stdout.take().unwrap();
        let mut pin = player.stdin.take().unwrap();
        let stop_a = stop.clone();
        std::thread::spawn(move || {
            // 4410 samples = 100ms of mono s16 audio.
            let mut buf = vec![0u8; 4410 * 2];
            let mut n = 0u64;
            loop {
                if stop_a.load(Ordering::SeqCst) { break; }
                if ain.read_exact(&mut buf).is_err() { break; }
                let target = start + Duration::from_millis(100) * n as u32;
                let now = Instant::now();
                if target > now { std::thread::sleep(target - now); }
                if pin.write_all(&buf).is_err() { break; }
                n += 1;
            }
            let _ = achild.kill();
            let _ = player.kill();
            let _ = achild.wait();
            let _ = player.wait();
        });
    }
    Some(VideoPlayer { rx, paused: false, pids, stop })
}

/// Populate the viewer popup for `path` (photo or video) and open it.
fn show_item(ui: &MainWindow, player: &Rc<RefCell<Option<VideoPlayer>>>, p: &str) {
    let ext = std::path::Path::new(p)
        .extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let is_video = matches!(ext.as_str(), "mp4" | "webm" | "mkv" | "mov");
    let name = std::path::Path::new(p)
        .file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    ui.set_selected_is_video(is_video);
    ui.set_selected_name(name.into());
    ui.set_selected_path(p.to_string().into());
    if is_video {
        ui.set_selected_image(gallery::video_poster(p));
        let pl = start_video_player(p);
        ui.set_video_playing(pl.is_some());
        *player.borrow_mut() = pl;
    } else {
        *player.borrow_mut() = None;
        ui.set_video_playing(false);
        ui.set_selected_image(gallery::load_picture(p));
    }
    ui.set_show_viewer(true);
}

fn main() {
    let settings = Rc::new(RefCell::new(Settings::load()));
    let cam = Rc::new(RefCell::new(CameraService::new()));
    let recorder: Rc<RefCell<Option<Recorder>>> = Rc::new(RefCell::new(None));
    let last_frame: Rc<RefCell<Option<Frame>>> = Rc::new(RefCell::new(None));

    let ui = MainWindow::new().unwrap();
    ui.set_cameras(ModelRc::new(VecModel::from(
        cam.borrow().camera_names(),
    )));
    ui.set_camera_index(cam.borrow().active_index() as i32);
    // Microphones: pick saved source, else the system default, else first.
    let mics = Rc::new(audio::enumerate_mics());
    let mic_index = mics.iter().position(|m| m.name == settings.borrow().mic_source)
        .or_else(|| audio::default_source_name().and_then(|d| mics.iter().position(|m| m.name == d)))
        .unwrap_or(0);
    ui.set_mics(ModelRc::new(VecModel::from(
        mics.iter().map(|m| slint::SharedString::from(m.label.clone())).collect::<Vec<_>>(),
    )));
    ui.set_mic_index(mic_index as i32);
    ui.set_muted(settings.borrow().audio_muted);
    ui.set_output_dir(settings.borrow().output_dir.clone().into());
    ui.set_name_prefix(settings.borrow().name_prefix.clone().into());
    ui.set_mirrored(settings.borrow().mirror);
    ui.set_shutter_sound(settings.borrow().shutter_sound);

    let apply_status = |ui: &MainWindow| {
        let c = cam.borrow();
        ui.set_status(c.status().into());
        ui.set_camera_info(c.info_text().into());
    };
    let open_result = cam.borrow_mut().open(settings.borrow().camera_index);
    match open_result {
        Ok(()) => apply_status(&ui),
        Err(e) => {
            ui.set_status(format!("Camera error: {e}").into());
            ui.set_camera_info(e.into());
        }
    }
    refresh_gallery(&ui, &settings.borrow());

    // Preview loop: grab frame ~30fps, feed recorder if active.
    let ui_weak = ui.as_weak();
    let cam_c = cam.clone();
    let rec_c = recorder.clone();
    let frame_c = last_frame.clone();
    let settings_c = settings.clone();
    // Toast auto-dismiss: track (text, first-seen) so any set_toast call
    // clears itself after ~2.5s without touching every call site. Nothing
    // cleared it before, so toasts (e.g. mic picker) stuck forever.
    let toast_seen: Rc<RefCell<(String, Instant)>> =
        Rc::new(RefCell::new((String::new(), Instant::now())));
    let toast_seen_c = toast_seen.clone();
    let video_player: Rc<RefCell<Option<VideoPlayer>>> = Rc::new(RefCell::new(None));
    let player_c = video_player.clone();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
        let Some(ui) = ui_weak.upgrade() else { return };
        // Frames stay raw here; mirroring is applied per-output below
        // (preview, photo save, video write) instead of once upstream.
        match cam_c.borrow_mut().next_frame(false) {
            Ok(Some(frame)) => {
                if let Some(rec) = rec_c.borrow_mut().as_mut() {
                    rec.last_rgba = if rec.mirror {
                        flip_horizontal(&frame.rgba, rec.width as usize, rec.height as usize)
                    } else {
                        frame.rgba.clone()
                    };
                }
                *frame_c.borrow_mut() = Some(frame.clone_for_ui());
                let shown = if settings_c.borrow().mirror {
                    Frame {
                        rgba: flip_horizontal(&frame.rgba, frame.width as usize, frame.height as usize),
                        ..frame.clone()
                    }
                } else {
                    frame.clone()
                };
                set_preview(&ui, &shown);
            }
            Ok(None) => {}
            Err(e) => {
                ui.set_status(format!("Camera error: {e}").into());
                ui.set_camera_info(e.into());
            }
        }
        // Runs every tick (even with no new camera frame) so duplicated
        // frames keep the recording in real time instead of timelapse.
        if let Some(rec) = rec_c.borrow_mut().as_mut() {
            rec.fill(90);
        }
        if let Some(rec) = rec_c.borrow().as_ref() {
            let secs = rec.started.elapsed().as_secs();
            ui.set_status(format!("● Recording… {}:{:02}", secs / 60, secs % 60).into());
            ui.set_rec_time(format!("{:02}:{:02}", secs / 60, secs % 60).into());
        } else {
            ui.set_rec_time("00:00".into());
        }
        // Poll the video decode thread; drop it when the viewer closes.
        {
            use std::sync::mpsc::TryRecvError;
            if !ui.get_show_viewer() {
                *player_c.borrow_mut() = None;
            } else {
                let mut latest = None;
                let mut ended = false;
                let mut has_player = false;
                {
                    let pl = player_c.borrow();
                    if let Some(p) = pl.as_ref() {
                        has_player = true;
                        if !p.paused {
                            loop {
                                match p.rx.try_recv() {
                                    Ok(f) => latest = Some(f),
                                    Err(TryRecvError::Empty) => break,
                                    Err(TryRecvError::Disconnected) => { ended = true; break; }
                                }
                            }
                        }
                    }
                }
                if ended {
                    *player_c.borrow_mut() = None;
                    ui.set_video_playing(false);
                } else if let Some((rgba, w, h)) = latest {
                    if rgba.len() == (w * h * 4) as usize {
                        let mut buf = SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
                        buf.make_mut_bytes().copy_from_slice(&rgba);
                        ui.set_selected_image(slint::Image::from_rgba8(buf));
                    }
                }
                let _ = has_player;
            }
        }
        let cur = ui.get_toast().to_string();
        let mut seen = toast_seen_c.borrow_mut();
        if cur != seen.0 {
            *seen = (cur, Instant::now());
        } else if !cur.is_empty() && seen.1.elapsed() >= Duration::from_millis(2500) {
            ui.set_toast("".into());
            seen.0.clear();
            seen.1 = Instant::now();
        }
    });
    std::mem::forget(timer); // lives for process lifetime; simpler than plumbing

    // Photo capture
    {
        let ui_weak = ui.as_weak();
        let frame_c = last_frame.clone();
        let settings_c = settings.clone();
        ui.on_capture_photo(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(frame) = frame_c.borrow().clone() else {
                ui.set_toast("No frame available yet.".into());
                return;
            };
            let s = settings_c.borrow();
            match s.save_photo(&frame, s.mirror) { // raw frame; mirror applied on save
                Ok(path) => {
                    if s.shutter_sound {
                        play_shutter_sound();
                    }
                    ui.set_toast(format!("Saved {}", path.display()).into());
                    refresh_gallery(&ui, &settings_c.borrow());
                }
                Err(e) => ui.set_toast(format!("Save failed: {e}").into()),
            }
        });
    }

    // Video toggle
    {
        let ui_weak = ui.as_weak();
        let frame_c = last_frame.clone();
        let rec_c = recorder.clone();
        let settings_c = settings.clone();
        ui.on_toggle_record(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            if rec_c.borrow().is_some() {
                let mut rec = rec_c.borrow_mut().take().unwrap();
                rec.fill(900); // pad to real elapsed duration before closing
                let _ = rec.stdin.flush();
                drop(rec.stdin);
                let wait_res = rec.child.wait();
                if let Some((src, raw)) = &rec.prev_mic_volume {
                    audio::set_source_volume(src, *raw);
                }
                match wait_res {
                    Ok(_) => {
                        ui.set_recording(false);
                        ui.set_toast(format!("Video saved: {}", rec.path).into());
                        refresh_gallery(&ui, &settings_c.borrow());
                    }
                    Err(e) => ui.set_toast(format!("ffmpeg error: {e}").into()),
                }
            } else {
                let Some(frame) = frame_c.borrow().clone() else {
                    ui.set_toast("No frame available yet.".into());
                    return;
                };
                let s = settings_c.borrow();
                let path = s.output_path("mp4");
                let mic = if s.audio_muted { None } else { Some(s.mic_source.clone()) };
                // A source run at 100% typically rails (hard clipping = raspy
                // sound; lowering afterwards can't undo it). Cap it for the
                // duration of the recording and restore it on stop.
                const MAX_MIC_RAW: u32 = 11796; // ~18%: even room peaks sit near FS above this
                let mut prev_mic_volume = None;
                if let Some(src) = &mic {
                    // Resolve "default": saved settings keep that literal,
                    // and skipping it left the cap dead (source stayed at
                    // 100% = hard clipping). Cap the real source instead.
                    let resolved = if src == "default" {
                        audio::default_source_name().unwrap_or_else(|| src.clone())
                    } else { src.clone() };
                    if let Some(cur) = audio::get_source_volume(&resolved) {
                        if cur > MAX_MIC_RAW {
                            audio::set_source_volume(&resolved, MAX_MIC_RAW);
                            prev_mic_volume = Some((resolved.clone(), cur));
                        }
                    }
                }
                match start_ffmpeg(&path, frame.width, frame.height, mic.as_deref()) {
                    Ok((child, stdin)) => {
                        // First frame is raw (stored unmirrored): flip it
                        // here if mirroring, exactly like save_photo does.
                        let first_rgba = if s.mirror {
                            flip_horizontal(&frame.rgba, frame.width as usize, frame.height as usize)
                        } else {
                            frame.rgba.clone()
                        };
                        *rec_c.borrow_mut() = Some(Recorder { child, stdin, path: path.display().to_string(), started: Instant::now(), frames_written: 0, last_rgba: first_rgba, mirror: s.mirror, width: frame.width, height: frame.height, prev_mic_volume });
                        ui.set_recording(true);
                        ui.set_toast("Recording…".into());
                    }
                    Err(e) => {
                        if let Some((src, raw)) = &prev_mic_volume {
                            audio::set_source_volume(src, *raw);
                        }
                        ui.set_toast(format!("Could not start ffmpeg: {e}").into());
                    }
                }
            }
        });
    }

    // UI wiring
    {
        let ui_weak = ui.as_weak();
        ui.on_show_page(move |p| {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.set_page(p);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_toggle_mirror(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let m = !settings_c.borrow().mirror;
            settings_c.borrow_mut().mirror = m;
            settings_c.borrow().save();
            ui.set_mirrored(m);
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_toggle_fullscreen(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let fs = !ui.window().is_fullscreen();
            ui.window().set_fullscreen(fs);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let cam_c = cam.clone();
        let settings_c = settings.clone();
        ui.on_camera_changed(move |idx| {
            let Some(ui) = ui_weak.upgrade() else { return };
            settings_c.borrow_mut().camera_index = idx.max(0) as usize;
            settings_c.borrow().save();
            match cam_c.borrow_mut().open(idx.max(0) as usize) {
                Ok(()) => ui.set_toast("Camera switched.".into()),
                Err(e) => ui.set_toast(format!("Camera error: {e}").into()),
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_toggle_mute(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let m = !settings_c.borrow().audio_muted;
            settings_c.borrow_mut().audio_muted = m;
            settings_c.borrow().save();
            ui.set_muted(m);
            ui.set_toast(if m { "Microphone muted for recordings.".into() } else { "Microphone on.".into() });
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        let mics_c = mics.clone();
        ui.on_mic_changed(move |idx| {
            let Some(ui) = ui_weak.upgrade() else { return };
            if let Some(mic) = mics_c.get(idx.max(0) as usize) {
                settings_c.borrow_mut().mic_source = mic.name.clone();
                settings_c.borrow().save();
                ui.set_toast(format!("Microphone: {}", mic.label).into());
            }
        });
    }
    ui.on_save_settings(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            {
                let mut s = settings_c.borrow_mut();
                s.output_dir = ui.get_output_dir().to_string();
                s.name_prefix = ui.get_name_prefix().to_string();
                s.shutter_sound = ui.get_shutter_sound();
                s.audio_muted = ui.get_muted();
                s.save();
            }
            ui.set_toast("Settings saved.".into());
            refresh_gallery(&ui, &settings_c.borrow());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_refresh_gallery(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            refresh_gallery(&ui, &settings_c.borrow());
        });
    }
    ui.on_open_item(|path| { let _ = open_path(&path.to_string()); });
    {
        let ui_weak = ui.as_weak();
        let player_t = video_player.clone();
        ui.on_toggle_playback(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let mut pl = player_t.borrow_mut();
            if let Some(p) = pl.as_mut() {
                p.paused = !p.paused;
                let paused = p.paused;
                // Freeze/thaw ffmpeg+paplay together so A/V stay synced.
                let sig = if paused { "STOP" } else { "CONT" };
                for pid in &p.pids {
                    let _ = Command::new("kill").args([sig, &pid.to_string()])
                        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                        .status();
                }
                drop(pl);
                ui.set_video_playing(!paused);
            } else if ui.get_selected_is_video() {
                // Ended (or never started): restart from the beginning.
                let path = ui.get_selected_path().to_string();
                let player = start_video_player(&path);
                ui.set_video_playing(player.is_some());
                *pl = player;
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let player_v = video_player.clone();
        ui.on_view_item(move |path| {
            let Some(ui) = ui_weak.upgrade() else { return };
            show_item(&ui, &player_v, &path.to_string());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let player_v = video_player.clone();
        let settings_c = settings.clone();
        ui.on_navigate_item(move |delta| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let dir = settings_c.borrow().output_dir.clone();
            let items = collect_items(&dir, &gallery::selected_snapshot());
            if items.is_empty() { return; }
            let cur = ui.get_selected_path().to_string();
            let idx = items.iter().position(|i| i.path.to_string() == cur).unwrap_or(0) as i32;
            let next = (idx + delta).rem_euclid(items.len() as i32) as usize;
            show_item(&ui, &player_v, &items[next].path.to_string());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_select_all(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            if !ui.get_select_mode() { ui.set_select_mode(true); }
            let dir = settings_c.borrow().output_dir.clone();
            let paths: Vec<String> = collect_items(&dir, &gallery::selected_snapshot())
                .iter().map(|i| i.path.to_string()).collect();
            let n = gallery::select_all_paths(paths);
            ui.set_selected_count(n as i32);
            refresh_gallery(&ui, &settings_c.borrow());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_delete_item(move |path| {
            let Some(ui) = ui_weak.upgrade() else { return };
            match delete_path(&path.to_string()) {
                Ok(()) => refresh_gallery(&ui, &settings_c.borrow()),
                Err(e) => ui.set_toast(format!("Delete failed: {e}").into()),
            }
        });
    }

    // --- Gallery Select mode: multi-delete / compress ---
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_toggle_select_mode(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let on = !ui.get_select_mode();
            if !on { gallery::clear_selected(); ui.set_selected_count(0); }
            ui.set_select_mode(on);
            refresh_gallery(&ui, &settings_c.borrow());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_toggle_selected(move |path| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let n = gallery::toggle_selected(&path.to_string());
            ui.set_selected_count(n as i32);
            refresh_gallery(&ui, &settings_c.borrow());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_delete_selected(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let paths = gallery::selected_paths();
            let mut failed = 0;
            for p in &paths { if delete_path(p).is_err() { failed += 1; } }
            gallery::clear_selected();
            ui.set_selected_count(0);
            ui.set_select_mode(false);
            refresh_gallery(&ui, &settings_c.borrow());
            ui.set_toast(if failed == 0 {
                format!("Deleted {} item(s).", paths.len()).into()
            } else {
                format!("Deleted {} item(s), {} failed.", paths.len() - failed, failed).into()
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_c = settings.clone();
        ui.on_compress_selected(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let paths = gallery::selected_paths();
            if paths.is_empty() { return; }
            gallery::clear_selected();
            ui.set_selected_count(0);
            ui.set_select_mode(false);
            refresh_gallery(&ui, &settings_c.borrow());
            ui.set_toast(format!("Compressing {} item(s)…", paths.len()).into());
            let ui_weak2 = ui.as_weak();
            let dir2 = settings_c.borrow().output_dir.clone();
            std::thread::spawn(move || {
                let (mut saved, mut done, mut failed) = (0u64, 0u64, 0u64);
                for p in &paths {
                    match gallery::compress_path(p) {
                        Ok((old, new)) => { saved += old.saturating_sub(new); done += 1; }
                        Err(_) => failed += 1,
                    }
                }
                let msg = format!("Compressed {done} item(s), saved {:.1} MB{}",
                    saved as f64 / 1_048_576.0,
                    if failed > 0 { format!(", {failed} failed") } else { String::new() });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui_weak2.upgrade() else { return };
                    let items = collect_items(&dir2, &gallery::selected_snapshot());
                    ui.set_gallery(ModelRc::new(VecModel::from(items)));
                    ui.set_toast(msg.into());
                });
            });
        });
    }

    ui.run().unwrap();
}

/// Play the freedesktop camera-shutter sound in the background
/// (paplay, falling back to ffplay). Fire-and-forget: never blocks capture.
fn play_shutter_sound() {
    let sound = "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga";
    if !std::path::Path::new(sound).exists() {
        return;
    }
    let _ = Command::new("paplay")
        .arg(sound)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .or_else(|_| {
            Command::new("ffplay")
                .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                .arg(sound)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        });
}

fn set_preview(ui: &MainWindow, frame: &Frame) {
    let mut buf = SharedPixelBuffer::<slint::Rgba8Pixel>::new(frame.width, frame.height);
    buf.make_mut_bytes().copy_from_slice(&frame.rgba);
    ui.set_preview(slint::Image::from_rgba8(buf));
}

fn refresh_gallery(ui: &MainWindow, settings: &Settings) {
    let items = collect_items(&settings.output_dir, &gallery::selected_snapshot());
    ui.set_gallery(ModelRc::new(VecModel::from(items)));
}

fn start_ffmpeg(path: &std::path::Path, w: u32, h: u32, mic: Option<&str>) -> Result<(Child, std::process::ChildStdin), String> {
    // mic: Some(source) records that PulseAudio source as AAC; None = silent video.
    // -shortest ends the (otherwise endless) mic input when the video pipe closes.
    let mut args: Vec<String> = vec![
        "-y".into(), "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(),
        "-s".into(), format!("{w}x{h}"), "-r".into(), "30".into(), "-i".into(), "-".into(),
    ];
    if mic.is_some() {
        args.extend(["-f".into(), "pulse".into(), "-channels".into(), "1".into(), "-i".into(), mic.unwrap().to_string(),
                     "-map".into(), "0:v".into(), "-map".into(), "1:a".into()]);
    } else {
        args.push("-an".into());
    }
    args.extend(["-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(),
                 "-preset".into(), "ultrafast".into()]);
    if mic.is_some() {
        // Cleanup after capture: rumble cut, makeup gain (source was capped
        // low to avoid clipping), denoise at the boosted level, tame the
        // scratchy HF hiss band, then limit peaks.
        args.extend(["-af".into(), "highpass=f=100,volume=10dB,afftdn=nr=12:nf=-25:tn=1,lowpass=f=9000,alimiter=limit=0.89".into(),
                     "-c:a".into(), "aac".into(), "-b:a".into(), "128k".into(), "-shortest".into()]);
    }
    args.extend(["-movflags".into(), "+faststart".into()]);
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .arg(path.to_string_lossy().as_ref())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    Ok((child, stdin))
}
