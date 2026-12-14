//! Preview pane spike (T502): decode one video frame with ffmpeg and show
//! it in egui, with transport controls.
//!
//! How it works:
//! - [`PreviewPane::set_source`] / [`PreviewPane::load_source`] take a media
//!   path plus the probed dimensions (probing itself is out of scope here).
//! - Whenever the playhead crosses into a new frame (transport buttons,
//!   seek slider, playback tick, or an external [`TransportState`] mutation
//!   such as a timeline scrub), [`PreviewPane::ui`] spawns a `std::thread`
//!   that runs ffmpeg blocking, reads one raw RGBA frame from its stdout
//!   pipe, and sends an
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
//! frame index, a plain `scale=<probe w>:<probe h>` filter, optionally
//! preceded by a `crop=...` filter built from [`crate::crop::CropRect`]
//! (see [`crop_filter_string`]; no rotation or
//! colour-matrix handling), 8-bit `rgba` only (no
//! `rgba64le`), no frame cache and no past-end bisection. Playback is a
//! slideshow paced by ffmpeg spawns, not a decode stream.
//!
//! Playback loop (T526): [`PreviewPane::ui`] derives `dt` from the diff of
//! egui input time (`InputState::time`) between frames (the previous frame's
//! time is stored in the pane; the first frame and non-monotonic/non-finite
//! clocks yield `dt == 0`, and the anchor is updated every frame — even
//! while paused — so resuming does not jump). It then calls
//! [`PreviewPane::tick`], which advances the transport and requests a grab
//! only when the playhead crosses into a new frame (see [`should_grab`] /
//! [`frame_index`]), reusing the one-grab-in-flight machinery.
//!
//! Limitation (slideshow vs realtime): each displayed frame is still a
//! separate ffmpeg spawn + seek, so the achievable display rate is bounded
//! by grab latency — typically well below the source fps. The playhead
//! keeps realtime pace from the input clock, intermediate frames are
//! dropped/coalesced while a grab is in flight, and there is no audio.
//! True realtime playback would need a persistent decode stream (one
//! long-lived ffmpeg process feeding frames continuously).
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

use crate::crop::CropRect;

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

/// Effective frame rate: the stored value when finite and positive,
/// otherwise the 30 fps default used across this module.
fn effective_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        30.0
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
        self.playhead_sec += delta_frames as f64 / effective_fps(self.frame_rate);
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
    // egui 0.29: `ColorImage::new(size, color)` is a single-fill ctor;
    // `from_rgba_unmultiplied` is the bulk RGBA ctor (same per-pixel
    // `Color32::from_rgba_unmultiplied` conversion internally; its
    // `w*h*4 == rgba.len()` assert is guaranteed by the check above).
    Ok(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &rgba[..expected],
    ))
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

/// ffmpeg `crop` filter for `crop`, or `None` when there is nothing to
/// crop (no rect, or a full-frame/identity rect after sanitising).
/// Pure. The expression keeps ffmpeg's `iw`/`ih` (input size) symbols so
/// it resolves against the decoded frame, whatever size was probed:
/// `crop=iw*(1-l-r):ih*(1-t-b):iw*l:ih*t` for per-edge shaves
/// `l`/`t`/`r`/`b`, taken from the sanitised rect
/// ([`CropRect::sanitized`]) — so non-finite edges fall back to `0.0` and
/// over-full edge pairs are scaled back to leave a visible sliver instead
/// of producing a non-positive crop size.
pub fn crop_filter_string(crop: Option<&CropRect>) -> Option<String> {
    let crop = crop?.sanitized();
    if crop == CropRect::default() {
        return None;
    }
    Some(format!(
        "crop=iw*(1-{left}-{right}):ih*(1-{top}-{bottom}):iw*{left}:ih*{top}",
        left = crop.left,
        right = crop.right,
        top = crop.top,
        bottom = crop.bottom,
    ))
}

/// argv for a one-frame raw-RGBA grab at `time_sec` (negative/non-finite
/// times clamp to 0). Input seeking (`-ss` before `-i`) keeps the spawn
/// fast; ffmpeg decodes-and-discards to the requested time.
///
/// When `crop` yields a filter (see [`crop_filter_string`]), it is
/// inserted in the `-vf` chain immediately before `scale=...`, so it
/// operates on the decoded (input-sized) frame and the cropped region
/// is then scaled to `width`x`height`. A `None`/full-frame crop leaves
/// the chain as a plain `scale=...`.
pub fn build_frame_args(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Vec<String> {
    let vf = match crop_filter_string(crop) {
        Some(filter) => format!("{filter},scale={width}:{height}"),
        None => format!("scale={width}:{height}"),
    };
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
        vf,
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

/// Index of the frame containing `playhead_sec` at `fps`:
/// `floor(sanitized_playhead * effective_fps)`. Negative/non-finite
/// playheads sanitize to frame 0; an invalid `fps` falls back to 30 (see
/// `effective_fps`). This assumes a constant frame rate — for VFR
/// sources it is an approximation, like [`TransportState::step_frame`].
pub fn frame_index(playhead_sec: f64, fps: f64) -> i64 {
    (sanitize_sec(playhead_sec) * effective_fps(fps)).floor() as i64
}

/// Frame-boundary grab decision: a grab is needed when no frame has been
/// requested yet ([`None`]) or when the playhead has crossed into a
/// different frame than `last_frame` — forwards *or* backwards (e.g. a
/// scrub/seek), not only forwards. Pure; the caller handles the
/// one-grab-in-flight limit.
pub fn should_grab(playhead_sec: f64, last_frame: Option<i64>, fps: f64) -> bool {
    match last_frame {
        None => true,
        Some(last) => frame_index(playhead_sec, fps) != last,
    }
}

/// Delta between successive egui input-clock samples (`InputState.time`
/// values, in seconds). The first sample, a backwards jump, and
/// non-finite inputs all yield `0.0` rather than a negative/huge step, so
/// playback never jumps on a clock hiccup. Callers re-anchor to the
/// latest finite sample every frame.
fn input_time_dt(prev: Option<f64>, now_sec: f64) -> f64 {
    match prev {
        Some(prev) if prev.is_finite() && now_sec.is_finite() && now_sec >= prev => {
            now_sec - prev
        }
        _ => 0.0,
    }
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
    grab_frame_rgba_with_crop(ffmpeg, path, time_sec, width, height, None)
}

/// Like [`grab_frame_rgba_with`], but applying `crop` (see
/// [`crop_filter_string`]) to the decoded frame before it is scaled to
/// `width`x`height`. Blocking: call on a worker thread.
pub fn grab_frame_rgba_with_crop(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Result<Vec<u8>, String> {
    let expected = expected_rgba_bytes(width, height)
        .ok_or_else(|| format!("invalid frame dimensions {width}x{height}"))?;
    if !time_sec.is_finite() {
        return Err(format!("frame time must be finite, got {time_sec}"));
    }
    let args = build_frame_args(path, time_sec, width, height, crop);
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
    grab_frame_with_crop(path, time_sec, width, height, None)
}

/// Like [`grab_frame`], but applying `crop` (see [`crop_filter_string`])
/// to the decoded frame before it is scaled to `width`x`height`.
pub fn grab_frame_with_crop(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Result<ColorImage, String> {
    let rgba = grab_frame_rgba_with_crop(&ffmpeg_path(), path, time_sec, width, height, crop)?;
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
/// playhead crosses a frame boundary (or the source changes).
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
    /// Frame index of the most recently *spawned* grab (set in
    /// `spawn_grab`, whether or not that grab later succeeds — a failing
    /// frame is not retried until the playhead crosses a boundary or a
    /// forced retry clears it). Compared via [`should_grab`].
    last_grabbed_frame: Option<i64>,
    /// Previous frame's egui input-clock sample (`InputState.time`, secs),
    /// for deriving the playback `dt` in [`Self::ui`]. Updated every
    /// `ui` call, playing or not; `None` until the first finite sample.
    prev_input_time: Option<f64>,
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
            last_grabbed_frame: None,
            prev_input_time: None,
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
            frame_rate: effective_fps(source.frame_rate),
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
        self.last_grabbed_frame = None;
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
        self.last_grabbed_frame = None;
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

    /// Frame index of the most recently spawned grab, if any (see the
    /// field docs; cleared by a source load/clear or a forced retry).
    pub fn last_grabbed_frame(&self) -> Option<i64> {
        self.last_grabbed_frame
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

    /// Playback `dt` from the newest egui input-clock sample: diff against
    /// the previous frame's sample (stored in the pane) and re-anchor.
    /// Called once per [`Self::ui`] frame, playing or not — anchoring
    /// while paused is what keeps the first `dt` after pressing Play
    /// small instead of spanning the whole pause.
    fn delta_from_input_time(&mut self, now_sec: f64) -> f64 {
        let dt = input_time_dt(self.prev_input_time, now_sec);
        self.prev_input_time = if now_sec.is_finite() {
            Some(now_sec)
        } else {
            None
        };
        dt
    }

    /// Advance playback by `dt_sec` (drive this once per frame while
    /// playing; [`Self::ui`] does so from the input-clock diff — see
    /// `delta_from_input_time`). `ctx` is only threaded through to
    /// the existing one-in-flight grab machinery (repaint requests).
    ///
    /// When paused this is a no-op. When playing it delegates to
    /// [`TransportState::tick`] (which pauses at the end of a known
    /// duration), then requests a grab only if the playhead crossed into
    /// a new frame since the last spawned grab ([`should_grab`]); the
    /// request itself still respects the one-in-flight limit, so frames
    /// are coalesced — never queued — while a grab is outstanding. The
    /// end-of-media playhead remains eligible for a final grab on the
    /// tick that pauses (subject to that same in-flight limit). While
    /// still playing (with a valid source) a repaint is requested so the
    /// loop keeps running in reactive (eframe) mode.
    pub fn tick(&mut self, dt_sec: f64, ctx: &Context) {
        if !self.transport.playing {
            return;
        }
        self.transport.tick(dt_sec);
        if should_grab(
            self.transport.playhead_sec,
            self.last_grabbed_frame,
            self.transport.frame_rate,
        ) {
            self.request_frame_if_needed(ctx);
        }
        if self.transport.playing
            && self
                .source
                .as_ref()
                .is_some_and(|s| s.width > 0 && s.height > 0)
        {
            ctx.request_repaint();
        }
    }

    /// Spawn a grab for the current playhead if the source is valid, no grab
    /// is in flight, the playhead is in a different frame than the last
    /// spawned grab ([`should_grab`] — this also covers paused scrub/step
    /// moves), and this exact millisecond position was not already
    /// attempted. (Both checks are on the *attempted* frame, so a failing
    /// ffmpeg is not retried every frame — cross a frame boundary or call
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
        if !should_grab(
            self.transport.playhead_sec,
            self.last_grabbed_frame,
            self.transport.frame_rate,
        ) {
            return;
        }
        let key = request_key(&source, self.transport.playhead_sec);
        if self.last_attempted_key.as_ref() == Some(&key) {
            return;
        }
        self.spawn_grab(ctx, &source, key);
    }

    /// Force a fresh grab at the current playhead (e.g. a Retry button):
    /// clears both the attempted-position key and the grabbed-frame
    /// tracker so neither dedupe blocks the retry. (If a grab is already
    /// in flight the request is dropped by the one-in-flight check, and
    /// the cleared tracker simply re-grabs once it lands.)
    pub fn request_frame_now(&mut self, ctx: &Context) {
        self.last_attempted_key = None;
        self.last_grabbed_frame = None;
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
        self.last_grabbed_frame = Some(frame_index(
            self.transport.playhead_sec,
            self.transport.frame_rate,
        ));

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
        // Playback dt from the egui input clock (`InputState.time`), diffed
        // against the previous frame's sample stored in the pane — not
        // `predicted_dt`, which is an estimate of the *next* frame. The
        // anchor updates every frame (see `delta_from_input_time`), and
        // `tick` is a no-op while paused, so the Play button below starts
        // advancing from the next frame with a normal-sized dt.
        let now = ui.input(|i| i.time);
        let dt = self.delta_from_input_time(now);
        self.tick(dt, ui.ctx());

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
                        // Full-texture UV rect (0..=1); Pos2 has no ONE const in 0.29.
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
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
                    self.last_grabbed_frame = None;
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
        let args = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720, None);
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
            let args = build_frame_args(Path::new("in.mov"), t, 640, 360, None);
            assert!(args.join(" ").contains("-ss 0.000000"), "{t}");
        }
    }

    // --- crop filter (T604) -------------------------------------------------

    #[test]
    fn crop_filter_string_full_frame_is_none() {
        assert_eq!(crop_filter_string(None), None);
        assert_eq!(crop_filter_string(Some(&CropRect::default())), None);
        let zero = CropRect {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(crop_filter_string(Some(&zero)), None);
    }

    #[test]
    fn crop_filter_string_uses_input_size_expression() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        assert_eq!(
            crop_filter_string(Some(&crop)).as_deref(),
            Some("crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2")
        );
    }

    #[test]
    fn crop_filter_string_keeps_zero_edges_and_sanitizes() {
        let left_only = CropRect::new(0.25, 0.0, 0.0, 0.0);
        assert_eq!(
            crop_filter_string(Some(&left_only)).as_deref(),
            Some("crop=iw*(1-0.25-0):ih*(1-0-0):iw*0.25:ih*0")
        );
        // Sanitising: non-finite / negative edges collapse to identity.
        let bad = CropRect {
            left: f32::NAN,
            top: -1.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(crop_filter_string(Some(&bad)), None);
        // ... and an over-range edge clamps to the 0.9 maximum.
        let clamped = CropRect::new(2.0, 0.0, 0.0, 0.0);
        assert_eq!(
            crop_filter_string(Some(&clamped)).as_deref(),
            Some("crop=iw*(1-0.9-0):ih*(1-0-0):iw*0.9:ih*0")
        );
    }

    #[test]
    fn frame_args_insert_crop_before_scale() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let args = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720, Some(&crop));
        let j = args.join(" ");
        assert!(
            j.contains(
                "-vf crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=1280:720 \
                 -pix_fmt rgba"
            ),
            "{j}"
        );
        let vf = args.iter().position(|a| a == "-vf").unwrap();
        let chain = &args[vf + 1];
        assert!(
            chain.find("crop=").unwrap() < chain.find("scale=").unwrap(),
            "{chain}"
        );
    }

    #[test]
    fn frame_args_full_frame_crop_omits_crop_filter() {
        let full = CropRect::default();
        for crop in [None, Some(&full)] {
            let args = build_frame_args(Path::new("in.mov"), 0.0, 640, 360, crop);
            let vf = args.iter().position(|a| a == "-vf").unwrap();
            assert_eq!(args[vf + 1], "scale=640:360", "{args:?}");
        }
    }

    #[test]
    fn grab_with_crop_missing_ffmpeg_is_an_error_not_a_panic() {
        let crop = CropRect::new(0.1, 0.1, 0.1, 0.1);
        let err = grab_frame_rgba_with_crop(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
            Some(&crop),
        )
        .expect_err("spawn must fail");
        assert!(err.contains("could not run ffmpeg"), "{err}");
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

    // --- frame-boundary grab decision (T526) --------------------------------

    #[test]
    fn frame_index_floors_at_fps_boundaries() {
        // 10 fps: frame N spans [N/10, (N+1)/10).
        assert_eq!(frame_index(0.0, 10.0), 0);
        assert_eq!(frame_index(0.09, 10.0), 0);
        assert_eq!(frame_index(0.1, 10.0), 1);
        assert_eq!(frame_index(0.19, 10.0), 1);
        assert_eq!(frame_index(0.25, 10.0), 2);
        assert_eq!(frame_index(1.05, 10.0), 10);
    }

    #[test]
    fn should_grab_never_grabbed_always_grabs() {
        assert!(should_grab(0.0, None, 30.0));
        assert!(should_grab(5.0, None, 30.0));
        assert!(should_grab(f64::NAN, None, 30.0));
    }

    #[test]
    fn should_grab_only_on_frame_crossing() {
        // Same frame as the last grab: no new grab (10 fps).
        assert!(!should_grab(0.0, Some(0), 10.0));
        assert!(!should_grab(0.09, Some(0), 10.0));
        assert!(!should_grab(0.19, Some(1), 10.0));
        assert!(!should_grab(0.25, Some(2), 10.0));
        // Crossing forward (by one or several frames): grab.
        assert!(should_grab(0.1, Some(0), 10.0));
        assert!(should_grab(0.25, Some(1), 10.0));
        assert!(should_grab(1.05, Some(0), 10.0));
        // Crossing backwards (scrub/seek/step back): also grab.
        assert!(should_grab(0.0, Some(1), 10.0));
        assert!(should_grab(0.05, Some(9), 10.0));
    }

    #[test]
    fn should_grab_invalid_fps_falls_back_to_30() {
        // Fallback 30 fps: frame 0 spans [0, 1/30), frame 1 starts ~0.0333.
        for fps in [0.0, -24.0, f64::NAN, f64::INFINITY] {
            assert!(!should_grab(0.03, Some(0), fps), "fps={fps}");
            assert!(should_grab(0.04, Some(0), fps), "fps={fps}");
            assert_eq!(frame_index(0.04, fps), 1, "fps={fps}");
        }
    }

    #[test]
    fn should_grab_fractional_fps_and_bad_playheads() {
        // 29.97 fps: frame 0 ends at ~0.03337s (margins chosen off-boundary).
        assert!(!should_grab(0.033, Some(0), 29.97));
        assert!(should_grab(0.034, Some(0), 29.97));
        // Negative/non-finite playheads sanitize to frame 0.
        for t in [-5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(frame_index(t, 30.0), 0, "t={t}");
            assert!(!should_grab(t, Some(0), 30.0), "t={t}");
            assert!(should_grab(t, Some(3), 30.0), "t={t}");
        }
    }

    #[test]
    fn input_time_dt_first_backwards_and_bad_samples_are_zero() {
        assert_eq!(input_time_dt(None, 10.0), 0.0);
        assert_eq!(input_time_dt(Some(10.0), 10.0), 0.0);
        assert!((input_time_dt(Some(10.0), 10.016) - 0.016).abs() < 1e-12);
        assert_eq!(input_time_dt(Some(10.0), 9.0), 0.0, "backwards clock");
        assert_eq!(input_time_dt(Some(10.0), f64::NAN), 0.0);
        assert_eq!(input_time_dt(Some(f64::NAN), 10.0), 0.0);
        assert_eq!(input_time_dt(Some(10.0), f64::INFINITY), 0.0);
    }

    #[test]
    fn pane_input_clock_anchors_every_frame_and_reanchors_on_jumps() {
        let mut pane = PreviewPane::default();
        // First finite sample only anchors; then plain diffs.
        assert_eq!(pane.delta_from_input_time(100.0), 0.0);
        assert!((pane.delta_from_input_time(100.25) - 0.25).abs() < 1e-12);
        // Backwards jump: dt 0 and the anchor follows the new sample, so
        // paused wall time never leaks into a later dt.
        assert_eq!(pane.delta_from_input_time(50.0), 0.0);
        assert!((pane.delta_from_input_time(50.5) - 0.5).abs() < 1e-12);
        // Non-finite sample clears the anchor; next finite one re-anchors.
        assert_eq!(pane.delta_from_input_time(f64::NAN), 0.0);
        assert_eq!(pane.delta_from_input_time(1000.0), 0.0);
        assert!((pane.delta_from_input_time(1000.016) - 0.016).abs() < 1e-9);
    }

    #[test]
    fn pane_tick_advances_only_while_playing_and_stops_at_end() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        pane.transport = TransportState::new(1.0);
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 0.0, "paused tick is a no-op");
        pane.transport.play();
        pane.tick(0.25, &ctx);
        assert!((pane.transport.playhead_sec - 0.25).abs() < 1e-9);
        pane.tick(f64::NAN, &ctx);
        assert!((pane.transport.playhead_sec - 0.25).abs() < 1e-9, "bad dt ignored");
        pane.tick(10.0, &ctx);
        assert_eq!(pane.transport.playhead_sec, 1.0);
        assert!(!pane.transport.playing, "tick pauses at end of duration");
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 1.0);
        // No source loaded: tick never spawns a grab.
        assert!(!pane.is_decoding());
        assert_eq!(pane.last_grabbed_frame(), None);
    }

    #[test]
    fn request_frame_now_clears_frame_tracker_so_retry_can_refire() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some((PathBuf::from("clip.mov"), 250, 4, 4));
        pane.request_frame_now(&ctx);
        assert_eq!(pane.last_grabbed_frame(), None);
        assert!(pane.last_attempted_key.is_none());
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
        pane.last_grabbed_frame = Some(42);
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
        assert_eq!(pane.last_grabbed_frame(), None, "frame tracker resets per source");
        assert_eq!(pane.placeholder_text(), "No frame decoded yet");
    }
}
