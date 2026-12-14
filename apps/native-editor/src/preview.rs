//! Preview pane spike (T502): decode one video frame with ffmpeg and show
//! it in egui, with transport controls.
//!
//! How it works:
//! - [`PreviewPane::set_source`] / [`PreviewPane::load_source`] take a media
//!   path plus the probed dimensions (probing itself is out of scope here).
//! - Whenever the playhead moves (transport buttons, seek slider, playback
//!   tick, or an external [`TransportState`] mutation such as a timeline
//!   scrub), [`PreviewPane::ui`] spawns a `std::thread` that runs ffmpeg
//!   blocking, reads one raw RGBA frame from its stdout pipe, and sends an
//!   [`egui::ColorImage`] back over an mpsc channel.
//! - `ui` polls that channel every frame and uploads the image as an
//!   [`egui::TextureHandle`] with `Context::load_texture`.
//!
//! Reuse notes (from `apps/desktop-tauri/src-tauri/src/commands/media_ops.rs`
//! `media_native_frame` / `decode_one_frame`, read for this spike): the
//! one-shot shape is the same — spawn ffmpeg per requested frame, require a
//! full `width * height * 4` bytes on stdout (extra bytes truncated), and
//! surface a collapsed ffmpeg-stderr tail on failure. Deliberate minimal
//! divergences: seek directly by time (`-ss` before `-i`) instead of by
//! frame index, a plain `scale=<probe w>:<probe h>` filter (no rotation or
//! colour-matrix handling), 8-bit `rgba` only (no
//! `rgba64le`), no frame cache and no past-end bisection. Playback is a
//! slideshow paced by ffmpeg spawns, not a decode stream.
//!
//! ffmpeg lookup: `OPENREEL_FFMPEG`, then the desktop-tauri spellings
//! `OPENREEL_FFMPEG_PATH` / `OPENEDITOR_FFMPEG_PATH`, then bare `"ffmpeg"`
//! on PATH.

use egui::{
    Align2, Button, Color32, ColorImage, Context, FontId, Label, Pos2, Rect, Sense, Slider,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Transport state
// ---------------------------------------------------------------------------

/// Playhead/playback state shared between the preview pane and (later) a
/// timeline. `duration_sec == 0.0` means "unknown": the playhead is then
/// only clamped at zero.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportState {
    pub playhead_sec: f64,
    pub playing: bool,
    pub duration_sec: f64,
    /// Used by frame stepping; defaults to 30 fps until a probe provides
    /// the real rate.
    pub frame_rate: f64,
}

fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

impl TransportState {
    pub fn new(duration_sec: f64) -> Self {
        Self {
            playhead_sec: 0.0,
            playing: false,
            duration_sec: sanitize_sec(duration_sec),
            frame_rate: 30.0,
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn toggle_playing(&mut self) {
        self.playing = !self.playing;
    }

    pub fn seek(&mut self, sec: f64) {
        self.playhead_sec = sanitize_sec(sec);
        self.clamp_playhead();
    }

    /// Step by `delta_frames` frames (at [`Self::frame_rate`]); pauses, like
    /// most editors' frame-step keys.
    pub fn step_frame(&mut self, delta_frames: i32) {
        self.pause();
        let fps = if self.frame_rate.is_finite() && self.frame_rate > 0.0 {
            self.frame_rate
        } else {
            30.0
        };
        self.playhead_sec += delta_frames as f64 / fps;
        self.clamp_playhead();
    }

    pub fn step_forward(&mut self) {
        self.step_frame(1);
    }

    pub fn step_back(&mut self) {
        self.step_frame(-1);
    }

    /// Advance the playhead by `dt_sec` when playing. Stops (and pauses) at
    /// the end of a known duration.
    pub fn tick(&mut self, dt_sec: f64) {
        if !self.playing || !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        self.playhead_sec += dt_sec;
        if self.duration_sec > 0.0 && self.playhead_sec >= self.duration_sec {
            self.playhead_sec = self.duration_sec;
            self.playing = false;
        }
    }

    pub fn clamp_playhead(&mut self) {
        self.playhead_sec = sanitize_sec(self.playhead_sec);
        if self.duration_sec > 0.0 && self.playhead_sec > self.duration_sec {
            self.playhead_sec = self.duration_sec;
        }
    }
}

impl Default for TransportState {
    fn default() -> Self {
        Self::new(0.0)
    }
}

// ---------------------------------------------------------------------------
// Source (probe results passed in by the caller)
// ---------------------------------------------------------------------------

/// A media file to preview, with the dimensions a probe reported. The frame
/// grab asks ffmpeg for exactly this size, so the dims must be the decoded
/// frame size (after any rotation the probe applied).
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewSource {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub duration_sec: f64,
    pub frame_rate: f64,
}

impl PreviewSource {
    pub fn new(path: impl Into<PathBuf>, width: u32, height: u32) -> Self {
        Self {
            path: path.into(),
            width,
            height,
            duration_sec: 0.0,
            frame_rate: 30.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

/// Exact byte count of one 8-bit RGBA frame, or `None` for zero/overflowing
/// dimensions.
pub fn expected_rgba_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Validate raw ffmpeg `rgba` output against the expected frame size and
/// convert it to an [`egui::ColorImage`].
///
/// Mirrors desktop-tauri's `decode_one_frame`: a buffer *shorter* than
/// `width * height * 4` is an error, extra trailing bytes are truncated.
pub fn rgba_to_color_image(rgba: &[u8], width: u32, height: u32) -> Result<ColorImage, String> {
    let expected = expected_rgba_bytes(width, height).ok_or_else(|| {
        format!("invalid frame dimensions {width}x{height} (zero or overflowing size)")
    })?;
    if rgba.len() < expected {
        return Err(format!(
            "raw RGBA buffer too short for {width}x{height} frame: got {} bytes, \
             expected at least {expected}",
            rgba.len()
        ));
    }
    let pixels: Vec<Color32> = rgba[..expected]
        .chunks_exact(4)
        .map(|px| Color32::from_rgba_unmultiplied(px[0], px[1], px[2], px[3]))
        .collect();
    debug_assert_eq!(pixels.len(), (width as usize) * (height as usize));
    Ok(ColorImage::new([width as usize, height as usize], pixels))
}

/// ffmpeg binary to run: `OPENREEL_FFMPEG`, then `OPENREEL_FFMPEG_PATH` /
/// `OPENEDITOR_FFMPEG_PATH` (the desktop-tauri spellings), else `"ffmpeg"`.
pub fn ffmpeg_path() -> PathBuf {
    for key in [
        "OPENREEL_FFMPEG",
        "OPENREEL_FFMPEG_PATH",
        "OPENEDITOR_FFMPEG_PATH",
    ] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return PathBuf::from(v.trim());
            }
        }
    }
    PathBuf::from("ffmpeg")
}

/// argv for a one-frame raw-RGBA grab at `time_sec` (negative/non-finite
/// times clamp to 0). Input seeking (`-ss` before `-i`) keeps the spawn
/// fast; ffmpeg decodes-and-discards to the requested time.
pub fn build_frame_args(path: &Path, time_sec: f64, width: u32, height: u32) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-ss".to_string(),
        format!("{:.6}", sanitize_sec(time_sec)),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-vf".to_string(),
        format!("scale={width}:{height}"),
        "-pix_fmt".to_string(),
        "rgba".to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-".to_string(),
    ]
}

/// Largest size with `src`'s aspect ratio that fits inside `avail`
/// (letterboxed; upscaling allowed). Zero for invalid inputs.
pub fn fit_size(src: Vec2, avail: Vec2) -> Vec2 {
    if src.x <= 0.0 || src.y <= 0.0 || avail.x <= 0.0 || avail.y <= 0.0 {
        return Vec2::ZERO;
    }
    let scale = (avail.x / src.x).min(avail.y / src.y);
    Vec2::new(src.x * scale, src.y * scale)
}

/// `mm:ss.s` label for a time in seconds (minutes may exceed 59).
pub fn format_timecode(sec: f64) -> String {
    let sec = sanitize_sec(sec);
    let minutes = (sec / 60.0) as u64;
    let rem = sec - minutes as f64 * 60.0;
    format!("{minutes:02}:{rem:04.1}")
}

// ---------------------------------------------------------------------------
// Blocking frame grab (runs on the worker thread)
// ---------------------------------------------------------------------------

/// Last ~1600 chars of ffmpeg stderr, whitespace-collapsed for one-line
/// errors (mirrors `media_ops::stderr_tail`).
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let start = text.len().saturating_sub(1600);
    let tail = text.get(start..).unwrap_or(text);
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Run ffmpeg at `ffmpeg` and read one raw RGBA frame for `path` at
/// `time_sec`, at `width`x`height`. Blocking: call on a worker thread.
/// Returns exactly `width * height * 4` bytes (extra stdout truncated).
pub fn grab_frame_rgba_with(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let expected = expected_rgba_bytes(width, height)
        .ok_or_else(|| format!("invalid frame dimensions {width}x{height}"))?;
    if !time_sec.is_finite() {
        return Err(format!("frame time must be finite, got {time_sec}"));
    }
    let args = build_frame_args(path, time_sec, width, height);
    let output = Command::new(ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            format!(
                "could not run ffmpeg at {}: {e} (set OPENREEL_FFMPEG)",
                ffmpeg.display()
            )
        })?;
    if !output.status.success() {
        let code = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "killed by signal".to_string());
        let tail = stderr_tail(&output.stderr);
        return Err(if tail.is_empty() {
            format!("ffmpeg exited with code {code}")
        } else {
            format!("ffmpeg exited with code {code}: {tail}")
        });
    }
    if output.stdout.len() < expected {
        return Err(format!(
            "ffmpeg produced {} bytes of raw video, expected at least {expected} \
             for a {width}x{height} RGBA frame",
            output.stdout.len()
        ));
    }
    Ok(output.stdout[..expected].to_vec())
}

/// Blocking one-frame grab + decode to [`egui::ColorImage`], using
/// [`ffmpeg_path`]. Runs on the caller's thread (spawn it yourself, or use
/// [`PreviewPane`] which does).
pub fn grab_frame(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
) -> Result<ColorImage, String> {
    let rgba = grab_frame_rgba_with(&ffmpeg_path(), path, time_sec, width, height)?;
    rgba_to_color_image(&rgba, width, height)
}

// ---------------------------------------------------------------------------
// Preview pane
// ---------------------------------------------------------------------------

struct FrameMessage {
    seq: u64,
    result: Result<ColorImage, String>,
}

/// Dedupe key for "the frame at the current playhead was already requested".
type RequestKey = (PathBuf, i64, u32, u32);

fn request_key(source: &PreviewSource, playhead_sec: f64) -> RequestKey {
    let millis = (sanitize_sec(playhead_sec) * 1000.0).round() as i64;
    (source.path.clone(), millis, source.width, source.height)
}

/// Stateful preview pane: current frame texture, transport, and the
/// worker-thread/channel plumbing. Drive it with [`Self::ui`] each frame;
/// it polls the frame channel and requests a new frame whenever the
/// playhead (or source) changes.
pub struct PreviewPane {
    pub transport: TransportState,
    source: Option<PreviewSource>,
    texture: Option<TextureHandle>,
    texture_size: [u32; 2],
    rx: Option<Receiver<FrameMessage>>,
    in_flight: bool,
    pending_seq: Option<u64>,
    next_seq: u64,
    last_attempted_key: Option<RequestKey>,
    last_error: Option<String>,
}

impl Default for PreviewPane {
    fn default() -> Self {
        Self {
            transport: TransportState::default(),
            source: None,
            texture: None,
            texture_size: [0, 0],
            rx: None,
            in_flight: false,
            pending_seq: None,
            next_seq: 0,
            last_attempted_key: None,
            last_error: None,
        }
    }
}

impl PreviewPane {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load a media file with caller-probed dimensions (duration/frame-rate
    /// stay at their current transport values — set them via
    /// `pane.transport`, or use [`Self::load_source`]).
    pub fn set_source(&mut self, path: impl Into<PathBuf>, width: u32, height: u32) {
        let frame_rate = self.transport.frame_rate;
        let duration_sec = self.transport.duration_sec;
        let mut source = PreviewSource::new(path, width, height);
        source.frame_rate = frame_rate;
        source.duration_sec = duration_sec;
        self.load_source(source);
    }

    /// Load a fully probed [`PreviewSource`]: resets the playhead and
    /// playback, drops any in-flight grab and the current texture.
    pub fn load_source(&mut self, source: PreviewSource) {
        self.transport = TransportState {
            playhead_sec: 0.0,
            playing: false,
            duration_sec: sanitize_sec(source.duration_sec),
            frame_rate: if source.frame_rate.is_finite() && source.frame_rate > 0.0 {
                source.frame_rate
            } else {
                30.0
            },
        };
        self.source = Some(source);
        self.texture = None;
        self.texture_size = [0, 0];
        // Dropping the receiver makes any in-flight worker's send fail
        // quietly; its result must not land on the new source.
        self.rx = None;
        self.in_flight = false;
        self.pending_seq = None;
        self.last_attempted_key = None;
        self.last_error = None;
    }

    pub fn clear_source(&mut self) {
        self.source = None;
        self.texture = None;
        self.texture_size = [0, 0];
        self.rx = None;
        self.in_flight = false;
        self.pending_seq = None;
        self.last_attempted_key = None;
        self.last_error = None;
    }

    pub fn source(&self) -> Option<&PreviewSource> {
        self.source.as_ref()
    }

    pub fn texture(&self) -> Option<&TextureHandle> {
        self.texture.as_ref()
    }

    pub fn texture_size(&self) -> Vec2 {
        Vec2::new(self.texture_size[0] as f32, self.texture_size[1] as f32)
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn is_decoding(&self) -> bool {
        self.in_flight
    }

    /// Drain the frame channel (called internally by [`Self::ui`]; safe to
    /// call separately first). While a grab is outstanding this schedules a
    /// repaint in 16 ms so the result lands promptly without busy-spinning.
    pub fn poll(&mut self, ctx: &Context) {
        let Some(rx) = self.rx.take() else {
            return;
        };
        let mut keep_rx = true;
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    keep_rx = false;
                    self.in_flight = false;
                    let expected = self.pending_seq.take();
                    if expected == Some(msg.seq) {
                        match msg.result {
                            Ok(image) => {
                                self.texture_size = [image.size[0] as u32, image.size[1] as u32];
                                self.texture = Some(ctx.load_texture(
                                    "openreel-preview-frame",
                                    image,
                                    TextureOptions::LINEAR,
                                ));
                                self.last_error = None;
                            }
                            Err(e) => {
                                self.last_error = Some(e);
                            }
                        }
                    }
                    break;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(16));
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    keep_rx = false;
                    self.in_flight = false;
                    if self.pending_seq.take().is_some() {
                        self.last_error = Some(
                            "preview frame grab thread ended without a result".to_string(),
                        );
                    }
                    break;
                }
            }
        }
        if keep_rx {
            self.rx = Some(rx);
        }
    }

    /// Spawn a grab for the current playhead if the source is valid, no grab
    /// is in flight, and this exact frame was not already attempted. (The
    /// key check is on the *attempted* frame, so a failing ffmpeg is not
    /// retried every frame — move the playhead or call
    /// [`Self::request_frame_now`] to retry.)
    pub fn request_frame_if_needed(&mut self, ctx: &Context) {
        if self.in_flight {
            return;
        }
        let Some(source) = self.source.clone() else {
            return;
        };
        if source.width == 0 || source.height == 0 {
            return;
        }
        let key = request_key(&source, self.transport.playhead_sec);
        if self.last_attempted_key.as_ref() == Some(&key) {
            return;
        }
        self.spawn_grab(ctx, &source, key);
    }

    /// Force a fresh grab at the current playhead (e.g. a Retry button).
    pub fn request_frame_now(&mut self, ctx: &Context) {
        self.last_attempted_key = None;
        self.request_frame_if_needed(ctx);
    }

    fn spawn_grab(&mut self, ctx: &Context, source: &PreviewSource, key: RequestKey) {
        self.next_seq += 1;
        let seq = self.next_seq;
        let (tx, rx): (Sender<FrameMessage>, Receiver<FrameMessage>) = channel();
        self.rx = Some(rx);
        self.in_flight = true;
        self.pending_seq = Some(seq);
        self.last_attempted_key = Some(key);
        self.last_error = None;

        let path = source.path.clone();
        let time_sec = self.transport.playhead_sec;
        let (width, height) = (source.width, source.height);
        std::thread::spawn(move || {
            let result = grab_frame_rgba_with(&ffmpeg_path(), &path, time_sec, width, height)
                .and_then(|rgba| rgba_to_color_image(&rgba, width, height));
            let _ = tx.send(FrameMessage { seq, result });
        });
        ctx.request_repaint();
    }

    fn placeholder_text(&self) -> String {
        match &self.source {
            None => "Open a media file to preview".to_string(),
            Some(src) if src.width == 0 || src.height == 0 => {
                "Source dimensions unavailable".to_string()
            }
            Some(_) if self.in_flight => "Decoding frame...".to_string(),
            Some(_) if self.last_error.is_some() => "Frame unavailable".to_string(),
            Some(_) => "No frame decoded yet".to_string(),
        }
    }

    /// Draw the pane (letterboxed frame or placeholder) plus the transport
    /// bar (step-back, play/pause, step-forward, seek slider, timecode).
    /// Advances playback, polls the frame channel, and requests a new frame
    /// if the playhead moved. Call once per egui frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        let dt = ui.input(|i| i.predicted_dt).as_secs_f64();
        self.transport.tick(dt);

        let has_source = self.source.is_some();
        let duration = self.transport.duration_sec;

        ui.vertical(|ui| {
            // --- picture area -------------------------------------------------
            let avail = ui.available_size();
            let pane_height = (avail.y - 42.0).max(48.0);
            let (rect, _response) =
                ui.allocate_exact_size(Vec2::new(avail.x, pane_height), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 4.0, Color32::from_gray(22));

            let mut drew_texture = false;
            if let Some(texture) = &self.texture {
                let fitted = fit_size(self.texture_size(), rect.size());
                if fitted.x > 0.0 && fitted.y > 0.0 {
                    painter.image(
                        texture.id(),
                        Rect::from_center_size(rect.center(), fitted),
                        Rect::from_min_max(Pos2::ZERO, Pos2::ONE),
                        Color32::WHITE,
                    );
                    drew_texture = true;
                }
            }
            if !drew_texture {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    self.placeholder_text(),
                    FontId::proportional(15.0),
                    Color32::from_gray(160),
                );
            }

            if let Some(err) = self.last_error.clone() {
                ui.add(Label::new(err).wrap());
            }

            // --- transport bar ------------------------------------------------
            ui.horizontal(|ui| {
                let play_label = if self.transport.playing {
                    "Pause"
                } else {
                    "Play"
                };
                if ui
                    .add_enabled(has_source, Button::new(play_label))
                    .clicked()
                {
                    self.transport.toggle_playing();
                }
                if ui
                    .add_enabled(has_source, Button::new("Step -"))
                    .clicked()
                {
                    self.transport.step_frame(-1);
                }
                if ui
                    .add_enabled(has_source, Button::new("Step +"))
                    .clicked()
                {
                    self.transport.step_frame(1);
                }
                if duration > 0.0 {
                    let mut playhead = self.transport.playhead_sec;
                    let response = ui.add(
                        Slider::new(&mut playhead, 0.0..=duration).show_value(false),
                    );
                    if response.changed() {
                        self.transport.seek(playhead);
                    }
                }
                ui.label(format!(
                    "{} / {}",
                    format_timecode(self.transport.playhead_sec),
                    format_timecode(self.transport.duration_sec)
                ));
                if self.last_error.is_some() && ui.button("Retry").clicked() {
                    self.last_attempted_key = None;
                }
            });
        });

        self.request_frame_if_needed(ui.ctx());
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- raw RGBA -> ColorImage validation ---------------------------------

    #[test]
    fn rgba_to_color_image_exact_pixels() {
        let rgba = [
            255, 0, 0, 255, // red
            0, 255, 0, 128, // translucent green
            0, 0, 255, 255, // blue
            10, 20, 30, 40, // arbitrary
        ];
        let image = rgba_to_color_image(&rgba, 2, 2).expect("2x2 RGBA");
        assert_eq!(image.size, [2, 2]);
        assert_eq!(image.pixels.len(), 4);
        assert_eq!(image.pixels[0], Color32::from_rgba_unmultiplied(255, 0, 0, 255));
        assert_eq!(image.pixels[1], Color32::from_rgba_unmultiplied(0, 255, 0, 128));
        assert_eq!(image.pixels[3], Color32::from_rgba_unmultiplied(10, 20, 30, 40));
    }

    #[test]
    fn rgba_to_color_image_truncates_extra_bytes() {
        // desktop-tauri semantics: stdout may carry more than one frame's
        // worth of bytes; only the first frame is used.
        let mut rgba = vec![7u8; 4 * 3 * 2]; // 3x2 frame + a second frame's worth
        rgba[0] = 99;
        let image = rgba_to_color_image(&rgba, 3, 2).expect("truncated to one frame");
        assert_eq!(image.pixels.len(), 6);
        assert_eq!(image.pixels[0], Color32::from_rgba_unmultiplied(99, 7, 7, 7));
    }

    #[test]
    fn rgba_to_color_image_rejects_short_buffer() {
        let err = rgba_to_color_image(&[0u8; 15], 2, 2).expect_err("15 < 2*2*4");
        assert!(err.contains("too short"), "{err}");
        let err = rgba_to_color_image(&[], 1, 1).expect_err("empty buffer");
        assert!(err.contains("too short"), "{err}");
    }

    #[test]
    fn rgba_to_color_image_rejects_zero_and_overflowing_dims() {
        for (w, h) in [(0, 10), (10, 0), (0, 0)] {
            let err = rgba_to_color_image(&[0u8; 64], w, h).expect_err("zero dimension");
            assert!(err.contains("invalid frame dimensions"), "{err}");
        }
        let err =
            rgba_to_color_image(&[0u8; 16], u32::MAX, u32::MAX).expect_err("overflowing dims");
        assert!(err.contains("invalid frame dimensions"), "{err}");
        assert_eq!(expected_rgba_bytes(0, 5), None);
        assert_eq!(expected_rgba_bytes(2, 2), Some(16));
        assert_eq!(expected_rgba_bytes(u32::MAX, u32::MAX), None);
    }

    // --- ffmpeg argv --------------------------------------------------------

    #[test]
    fn frame_args_seek_and_rawvideo_pipe() {
        let args = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720);
        let j = args.join(" ");
        assert!(j.contains("-ss 1.500000 -i in.mov"), "{j}");
        assert!(j.contains("-map 0:v:0 -an -sn -dn"), "{j}");
        assert!(j.contains("-vf scale=1280:720 -pix_fmt rgba -frames:v 1 -f rawvideo -"), "{j}");
        // Seek is input seeking: -ss must come before -i.
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < i, "{j}");
    }

    #[test]
    fn frame_args_clamp_bad_times_to_zero() {
        for t in [-5.0, f64::NAN, f64::INFINITY] {
            let args = build_frame_args(Path::new("in.mov"), t, 640, 360);
            assert!(args.join(" ").contains("-ss 0.000000"), "{t}");
        }
    }

    #[test]
    fn grab_with_missing_ffmpeg_is_an_error_not_a_panic() {
        let err = grab_frame_rgba_with(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
        )
        .expect_err("spawn must fail");
        assert!(err.contains("could not run ffmpeg"), "{err}");
    }

    #[test]
    fn grab_rejects_bad_dims_and_nonfinite_time_without_spawning() {
        let ffmpeg = Path::new("ffmpeg");
        assert!(grab_frame_rgba_with(ffmpeg, Path::new("in.mov"), 0.0, 0, 4).is_err());
        assert!(grab_frame_rgba_with(ffmpeg, Path::new("in.mov"), f64::NAN, 4, 4).is_err());
    }

    // --- transport ----------------------------------------------------------

    #[test]
    fn transport_step_frame_uses_frame_rate_and_clamps() {
        let mut t = TransportState::new(2.0);
        t.frame_rate = 25.0;
        t.seek(1.0);
        t.step_frame(1);
        assert!((t.playhead_sec - 1.04).abs() < 1e-9, "{}", t.playhead_sec);
        assert!(!t.playing, "stepping pauses");
        t.step_frame(-3);
        assert!((t.playhead_sec - (1.04 - 0.12)).abs() < 1e-9);
        t.seek(1.99);
        t.step_forward();
        t.step_forward();
        assert_eq!(t.playhead_sec, 2.0, "clamped at duration");
        t.step_back();
        for _ in 0..100 {
            t.step_back();
        }
        assert_eq!(t.playhead_sec, 0.0, "clamped at zero");
    }

    #[test]
    fn transport_tick_advances_only_while_playing_and_stops_at_end() {
        let mut t = TransportState::new(1.0);
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 0.0, "paused tick is a no-op");
        t.play();
        t.tick(0.25);
        assert!((t.playhead_sec - 0.25).abs() < 1e-9);
        t.tick(10.0);
        assert_eq!(t.playhead_sec, 1.0);
        assert!(!t.playing, "pause at end of known duration");
        t.toggle_playing();
        assert!(t.playing);
        t.pause();
        assert!(!t.playing);
    }

    #[test]
    fn transport_unknown_duration_never_clamps_above() {
        let mut t = TransportState::default();
        assert_eq!(t.duration_sec, 0.0);
        t.seek(12345.0);
        assert_eq!(t.playhead_sec, 12345.0);
        t.seek(-3.0);
        assert_eq!(t.playhead_sec, 0.0);
        t.seek(f64::NAN);
        assert_eq!(t.playhead_sec, 0.0);
    }

    // --- layout / labels ----------------------------------------------------

    #[test]
    fn fit_size_letterboxes_and_rejects_invalid() {
        let fitted = fit_size(Vec2::new(1920.0, 1080.0), Vec2::new(100.0, 100.0));
        assert!((fitted.x - 100.0).abs() < 1e-4, "{fitted}");
        assert!((fitted.y - 56.25).abs() < 1e-4, "{fitted}");
        let portrait = fit_size(Vec2::new(1080.0, 1920.0), Vec2::new(100.0, 100.0));
        assert!((portrait.x - 56.25).abs() < 1e-4, "{portrait}");
        assert!((portrait.y - 100.0).abs() < 1e-4, "{portrait}");
        // Upscaling to fill the pane is allowed.
        let up = fit_size(Vec2::new(10.0, 10.0), Vec2::new(50.0, 50.0));
        assert_eq!(up, Vec2::new(50.0, 50.0));
        assert_eq!(fit_size(Vec2::ZERO, Vec2::new(50.0, 50.0)), Vec2::ZERO);
        assert_eq!(fit_size(Vec2::new(10.0, 10.0), Vec2::ZERO), Vec2::ZERO);
    }

    #[test]
    fn timecode_format() {
        assert_eq!(format_timecode(0.0), "00:00.0");
        assert_eq!(format_timecode(65.5), "01:05.5");
        assert_eq!(format_timecode(600.0), "10:00.0");
        assert_eq!(format_timecode(-2.0), "00:00.0");
    }

    #[test]
    fn load_source_resets_transport_and_texture_state() {
        let mut pane = PreviewPane::default();
        pane.transport.play();
        pane.transport.seek(5.0);
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert_eq!(pane.transport.playhead_sec, 0.0);
        assert!(!pane.transport.playing);
        assert_eq!(pane.transport.duration_sec, 12.0);
        assert_eq!(pane.transport.frame_rate, 24.0);
        assert!(pane.texture().is_none());
        assert!(pane.last_error().is_none());
        assert!(!pane.is_decoding());
        assert_eq!(pane.placeholder_text(), "No frame decoded yet");
    }
}
