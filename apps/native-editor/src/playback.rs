//! Continuous decode pump (T686): one long-lived ffmpeg process streams
//! raw RGBA frames for the preview pane, replacing the per-frame ffmpeg
//! spawns in `preview.rs` (which remain the current display path; this
//! module is deliberately not wired into `PreviewPane`/`app.rs` yet).
//!
//! How it works:
//! - [`FramePump::start`] spawns a supervisor thread via
//!   `std::thread::Builder` (so a failed thread spawn is a recoverable
//!   [`PlaybackError::Spawn`] instead of a panic) and blocks only until
//!   that thread reports ffmpeg itself spawned. The supervisor spawns
//!   ffmpeg inside its own thread, mirroring how `preview.rs` spawns
//!   ffmpeg inside its grab worker.
//! - The supervisor owns the ffmpeg `Child` and polls it with
//!   `try_wait` every ~10 ms, exactly like
//!   `grab_frame_rgba_with_crop_timed` in `preview.rs`: when the shared
//!   `Arc<AtomicBool>` cancel flag is set it kills and reaps the child.
//!   There is deliberately no total timeout (unlike the one-frame grab
//!   timeout in `preview.rs`): a pump's lifetime is the stream itself,
//!   bounded by EOF, [`FramePump::stop`], or drop.
//! - ffmpeg's stdout is read by a reader thread in exact
//!   `width * height * 4` chunks (`read_exact`); a partial trailing
//!   chunk at EOF is dropped. Frames go over a bounded sync channel so
//!   a slow consumer applies backpressure to ffmpeg instead of queueing
//!   unbounded frames in memory.
//! - ffmpeg's stderr is drained concurrently by a thread that keeps
//!   only a bounded tail (converted with the same ~1600-char collapsed
//!   tail handling as `preview.rs`), so a chatty ffmpeg cannot deadlock
//!   on a full pipe or grow memory without bound. The tail is exposed
//!   via [`FramePump::stderr_tail`] once the pump ends.
//!
//! [`FramePump::poll_latest`] drains the channel to the newest frame,
//! dropping stale ones — the display-side counterpart of the coalescing
//! `preview.rs` does while a grab is in flight. `PumpedFrame::pts_sec`
//! is relative to the first pumped frame (`index / fps`); the absolute
//! media time is approximately `config.start_sec + pts_sec` (the input
//! seek lands at or after `start_sec` — see [`build_decode_args`]).
//!
//! Status / what remains (follow-up wiring, not in this module):
//! - Nothing here is hooked into `PreviewPane`, `app.rs`, or the
//!   transport yet: the pane still shows stills from per-frame grabs.
//!   Wiring needs to (re)start the pump on source/seek changes, pace
//!   pumped frames against the playhead clock, and upload the newest
//!   RGBA as a texture each egui frame.
//! - Audio is out of scope: the pump is video-only (`-an`); lip-sync /
//!   an audio clock would be a separate stream from the app side.
//! - `pts_sec` assumes the constant `fps` in [`FramePumpConfig`]; VFR
//!   sources would need real timestamps from ffmpeg (not parsed here).

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Largest width/height a pump config is clamped to (sanitised).
pub const MAX_DIMENSION: u32 = 8192;
/// Frame rate used when a config's `fps` is not finite or outside
/// `0.0 < fps <= 240.0`.
pub const DEFAULT_FPS: f64 = 30.0;
/// Upper bound on one decoded RGBA frame's byte size (512 MiB).
/// [`frame_bytes`] returns `None` above this.
pub const MAX_FRAME_BYTES: usize = 512 * 1024 * 1024;
/// Capacity of the bounded frame channel between the reader thread and
/// the consumer: when full, the reader blocks and ffmpeg stalls on the
/// stdout pipe (backpressure) instead of frames queueing in memory.
pub const PUMP_CHANNEL_CAPACITY: usize = 4;

/// Poll interval when waiting on the ffmpeg child (mirrors
/// `preview.rs`'s `FFMPEG_POLL_INTERVAL`).
const FFMPEG_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How much recent stderr the drain thread retains before converting it
/// to a tail string (bounds memory for a long-running pump).
const STDERR_KEEP_BYTES: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a [`FramePump`] could not be started.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackError {
    /// ffmpeg (or a worker thread needed to run it) could not be spawned.
    Spawn(String),
    /// The supplied config/program is unusable before any spawn attempt.
    InvalidConfig(String),
    /// One frame would exceed [`MAX_FRAME_BYTES`].
    FrameTooLarge,
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(msg) => write!(f, "failed to start playback decode pump: {msg}"),
            Self::InvalidConfig(msg) => {
                write!(f, "invalid playback pump configuration: {msg}")
            }
            Self::FrameTooLarge => {
                write!(f, "frame size exceeds the {MAX_FRAME_BYTES}-byte cap")
            }
        }
    }
}

impl Error for PlaybackError {}

// ---------------------------------------------------------------------------
// Configuration (pure helpers)
// ---------------------------------------------------------------------------

/// Sanitised frame rate: the value when finite and `0.0 < fps <= 240.0`,
/// otherwise [`DEFAULT_FPS`]. Note out-of-band rates fall back to the
/// default rather than clamping to the band edge.
fn sanitize_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 && fps <= 240.0 {
        fps
    } else {
        DEFAULT_FPS
    }
}

/// Sanitised start/seek position: finite and positive values pass
/// through, everything else (negative, NaN, infinite) becomes `0.0`.
fn sanitize_start(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Sanitised dimension: clamped into `1..=MAX_DIMENSION` (so `0` becomes
/// `1` and anything above the cap becomes the cap).
fn sanitize_dim(dim: u32) -> u32 {
    dim.clamp(1, MAX_DIMENSION)
}

/// What to decode: `source` at `width`x`height`, assumed constant
/// `fps`, starting near `start_sec`. Fields are stored raw; callers
/// (and [`build_decode_args`]/[`FramePump::start`] internally) work with
/// the [`sanitized`](FramePumpConfig::sanitized) copy.
#[derive(Debug, Clone, PartialEq)]
pub struct FramePumpConfig {
    pub source: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub start_sec: f64,
}

impl FramePumpConfig {
    /// A copy with clamped dimensions (`1..=8192`), a sane frame rate
    /// (finite, `0.0 < fps <= 240.0`, else 30), and a finite
    /// non-negative start. The source path is unchanged — an empty path
    /// is rejected by [`FramePump::start`] instead, since there is no
    /// sensible replacement value for it.
    pub fn sanitized(&self) -> Self {
        Self {
            source: self.source.clone(),
            width: sanitize_dim(self.width),
            height: sanitize_dim(self.height),
            fps: sanitize_fps(self.fps),
            start_sec: sanitize_start(self.start_sec),
        }
    }
}

/// Exact byte count of one 8-bit RGBA frame at `width`x`height`, or
/// `None` for zero dimensions, `usize` overflow, or a frame larger than
/// [`MAX_FRAME_BYTES`] (512 MiB). Checked arithmetic throughout.
pub fn frame_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bytes > MAX_FRAME_BYTES {
        None
    } else {
        Some(bytes)
    }
}

/// argv for the streaming decode behind [`FramePump::start`], built from
/// the sanitised config. Pure.
///
/// Shape (mirrors `preview.rs::build_frame_args_os`, minus its
/// one-frame limit): `-ss <start>` *before* `-i <source>` is ffmpeg
/// input seeking — ffmpeg packet-seeks near `start_sec` and
/// decodes-and-discards to it, so the first pumped frame lands at or
/// just after `start_sec` (fast, but not frame-accurate). The output is
/// scaled to exactly `width`x`height` and written as raw `rgba` to
/// stdout, indefinitely: there is deliberately **no** `-frames:v`
/// limit, so the pump streams until EOF (end of media) or it is stopped.
pub fn build_decode_args(config: &FramePumpConfig) -> Vec<OsString> {
    let config = config.sanitized();
    let s = |v: &str| OsString::from(v);
    vec![
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-nostdin"),
        s("-ss"),
        OsString::from(format!("{:.6}", config.start_sec)),
        s("-i"),
        config.source.as_os_str().to_os_string(),
        s("-map"),
        s("0:v:0"),
        s("-an"),
        s("-sn"),
        s("-dn"),
        s("-vf"),
        OsString::from(format!("scale={}:{}", config.width, config.height)),
        s("-f"),
        s("rawvideo"),
        s("-pix_fmt"),
        s("rgba"),
        s("-"),
    ]
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

/// One decoded frame from the pump. `rgba` is exactly
/// `width * height * 4` bytes (the configured size). `pts_sec` is
/// relative to the first pumped frame (`index / fps`); add the config's
/// `start_sec` for approximate absolute media time.
#[derive(Debug, Clone, PartialEq)]
pub struct PumpedFrame {
    pub index: u64,
    pub pts_sec: f64,
    pub rgba: Vec<u8>,
}

// ---------------------------------------------------------------------------
// Reader loop (generic over Read for testability)
// ---------------------------------------------------------------------------

/// Read exact `frame_size`-byte chunks from `reader` and send them as
/// [`PumpedFrame`]s until EOF, a read error, the `cancel` flag, or the
/// receiver going away — then return, dropping `tx` and so closing the
/// channel. A partial trailing chunk at EOF is dropped, never padded.
///
/// `cancel` is checked before each read and again before each send, so
/// a fast reader stops promptly when cancelled mid-stream. A reader
/// blocked *inside* `read_exact` is not woken by the flag; in the real
/// pump the supervisor kills ffmpeg, which closes the pipe and ends the
/// read. `fps` is sanitised the same way as in [`FramePumpConfig`].
/// Blocking: call on a worker thread (or directly in tests).
fn pump_reader<R: Read>(
    mut reader: R,
    frame_size: usize,
    fps: f64,
    tx: SyncSender<PumpedFrame>,
    cancel: &AtomicBool,
) {
    if frame_size == 0 {
        return;
    }
    let fps = sanitize_fps(fps);
    let mut index: u64 = 0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let mut rgba = vec![0u8; frame_size];
        // EOF (incl. a partial trailing frame) or any I/O error ends the
        // stream; whatever partial bytes landed in `rgba` are dropped.
        if reader.read_exact(&mut rgba).is_err() {
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let frame = PumpedFrame {
            index,
            pts_sec: index as f64 / fps,
            rgba,
        };
        if tx.send(frame).is_err() {
            break;
        }
        index = index.saturating_add(1);
    }
}

// ---------------------------------------------------------------------------
// stderr handling (mirrors preview.rs)
// ---------------------------------------------------------------------------

/// Last ~1600 chars of ffmpeg stderr, whitespace-collapsed for one-line
/// errors (same handling as `preview.rs::stderr_tail`).
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let mut start = text.len().saturating_sub(1600);
    // `start` is a byte index: advance past any multi-byte char it lands
    // inside.
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = &text[start..];
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drain a pipe to EOF, retaining only the last [`STDERR_KEEP_BYTES`]
/// bytes, so a long-running pump's stderr memory stays bounded.
fn drain_stderr_tail<R: Read>(mut reader: R) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > STDERR_KEEP_BYTES {
                    let excess = buf.len() - STDERR_KEEP_BYTES;
                    buf.drain(..excess);
                }
            }
            Err(_) => break,
        }
    }
    buf
}

// ---------------------------------------------------------------------------
// Supervisor thread (owns the child; mirrors preview.rs grab worker)
// ---------------------------------------------------------------------------

/// Body of the `openreel-playback-supervisor` thread: spawn ffmpeg,
/// start the stderr-drain and stdout-reader threads, report the child
/// pid (or the spawn error) over `startup_tx`, then poll the child with
/// `try_wait` until it exits or `cancel` is set — killing and reaping
/// it on cancel, exactly like `preview.rs::grab_frame_rgba_with_crop_timed`
/// — and finally join both helper threads. Joining the stderr thread
/// before returning guarantees `stderr_text` holds the tail by the time
/// [`FramePump::is_alive`] reports `false`.
#[allow(clippy::too_many_arguments)]
fn pump_supervisor(
    ffmpeg_program: OsString,
    args: Vec<OsString>,
    frame_size: usize,
    fps: f64,
    tx: SyncSender<PumpedFrame>,
    cancel: Arc<AtomicBool>,
    stderr_text: Arc<Mutex<String>>,
    startup_tx: Sender<Result<u32, String>>,
) {
    let mut child = match Command::new(&ffmpeg_program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = startup_tx.send(Err(format!(
                "could not run ffmpeg at {}: {e} (set OPENREEL_FFMPEG)",
                Path::new(&ffmpeg_program).display()
            )));
            return;
        }
    };
    let child_pid = child.id();
    let (stdout_pipe, stderr_pipe) = match (child.stdout.take(), child.stderr.take()) {
        (Some(out), Some(err)) => (out, err),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = startup_tx.send(Err(
                "ffmpeg stdout/stderr pipe unavailable".to_string(),
            ));
            return;
        }
    };

    // Drain stderr concurrently; otherwise a full pipe buffer would
    // block ffmpeg while we wait for exit (preview.rs drain pattern).
    let stderr_out = Arc::clone(&stderr_text);
    let stderr_handle = match std::thread::Builder::new()
        .name("openreel-playback-stderr".to_string())
        .spawn(move || {
            let bytes = drain_stderr_tail(stderr_pipe);
            if let Ok(mut slot) = stderr_out.lock() {
                *slot = stderr_tail(&bytes);
            }
        }) {
        Ok(handle) => handle,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = startup_tx.send(Err(format!(
                "could not spawn playback stderr thread: {e}"
            )));
            return;
        }
    };

    let reader_cancel = Arc::clone(&cancel);
    let reader_handle = match std::thread::Builder::new()
        .name("openreel-playback-reader".to_string())
        .spawn(move || pump_reader(stdout_pipe, frame_size, fps, tx, &reader_cancel))
    {
        Ok(handle) => handle,
        Err(e) => {
            cancel.store(true, Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            let _ = startup_tx.send(Err(format!(
                "could not spawn playback reader thread: {e}"
            )));
            return;
        }
    };

    let _ = startup_tx.send(Ok(child_pid));

    // Poll loop mirroring preview.rs: cancel kills + reaps promptly;
    // a `try_wait` error does the same rather than leaking the child.
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => std::thread::sleep(FFMPEG_POLL_INTERVAL),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    // The child is dead/exited, so both pipes are at EOF (stderr) or
    // closed (stdout): the reader finishes via EOF, cancel, or a failed
    // send once the consumer drops its receiver in `stop`.
    let _ = reader_handle.join();
    let _ = stderr_handle.join();
}

// ---------------------------------------------------------------------------
// FramePump
// ---------------------------------------------------------------------------

/// A running decode pump: one ffmpeg child (owned by the supervisor
/// thread), a reader thread streaming [`PumpedFrame`]s over a bounded
/// channel, and the shared cancel flag. Drive it with
/// [`poll_latest`](FramePump::poll_latest) each UI frame; call
/// [`stop`](FramePump::stop) (or just drop it — `Drop` stops it) to
/// kill ffmpeg and join all threads.
pub struct FramePump {
    config: FramePumpConfig,
    rx: Option<Receiver<PumpedFrame>>,
    handle: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    child_pid: Option<u32>,
    stderr_text: Arc<Mutex<String>>,
}

impl FramePump {
    /// Start pumping `config.source` with the ffmpeg binary at
    /// `ffmpeg_program`. Blocks until ffmpeg has spawned (or failed):
    /// the supervisor thread reports the child pid over a startup
    /// channel before entering its poll loop, while thread-spawn
    /// failures surface immediately — so every failure to get a process
    /// going is a [`PlaybackError`] here rather than a silently dead
    /// pump. The first *frame* is not awaited. The config is sanitised
    /// internally; an empty source path or ffmpeg program is
    /// [`PlaybackError::InvalidConfig`] before anything spawns.
    pub fn start(
        config: FramePumpConfig,
        ffmpeg_program: &OsStr,
    ) -> Result<Self, PlaybackError> {
        if config.source.as_os_str().is_empty() {
            return Err(PlaybackError::InvalidConfig(
                "source path is empty".to_string(),
            ));
        }
        if ffmpeg_program.is_empty() {
            return Err(PlaybackError::InvalidConfig(
                "ffmpeg program is empty".to_string(),
            ));
        }
        let config = config.sanitized();
        let frame_size = frame_bytes(config.width, config.height)
            .ok_or(PlaybackError::FrameTooLarge)?;
        let args = build_decode_args(&config);
        let fps = config.fps;

        let (tx, rx) = sync_channel(PUMP_CHANNEL_CAPACITY);
        let cancel = Arc::new(AtomicBool::new(false));
        let stderr_text = Arc::new(Mutex::new(String::new()));
        let (startup_tx, startup_rx) = channel();

        let supervisor_cancel = Arc::clone(&cancel);
        let supervisor_stderr = Arc::clone(&stderr_text);
        let ffmpeg_program = ffmpeg_program.to_os_string();
        // `Builder::spawn` (not `thread::spawn`) so a refused thread
        // start is a recoverable error instead of a panic — and no
        // ffmpeg child exists yet at this point, so nothing can leak.
        let handle = std::thread::Builder::new()
            .name("openreel-playback-supervisor".to_string())
            .spawn(move || {
                pump_supervisor(
                    ffmpeg_program,
                    args,
                    frame_size,
                    fps,
                    tx,
                    supervisor_cancel,
                    supervisor_stderr,
                    startup_tx,
                );
            })
            .map_err(|e| {
                PlaybackError::Spawn(format!(
                    "could not spawn playback supervisor thread: {e}"
                ))
            })?;

        match startup_rx.recv() {
            Ok(Ok(child_pid)) => Ok(Self {
                config,
                rx: Some(rx),
                handle: Some(handle),
                cancel,
                child_pid: Some(child_pid),
                stderr_text,
            }),
            Ok(Err(msg)) => {
                let _ = handle.join();
                Err(PlaybackError::Spawn(msg))
            }
            Err(_) => {
                let _ = handle.join();
                Err(PlaybackError::Spawn(
                    "playback supervisor exited during startup".to_string(),
                ))
            }
        }
    }

    /// The sanitised config this pump is running (or ran) with.
    pub fn config(&self) -> &FramePumpConfig {
        &self.config
    }

    /// Pid of the ffmpeg child while running; `None` before startup
    /// completes or after [`stop`](FramePump::stop).
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// Collapsed-tail of ffmpeg's stderr, filled in when the pump ends
    /// (empty while running, and when ffmpeg printed nothing). Surface
    /// this when [`poll_latest`](FramePump::poll_latest) dries up with
    /// [`is_alive`](FramePump::is_alive) false, mirroring how
    /// `preview.rs` reports a failed grab.
    pub fn stderr_tail(&self) -> String {
        self.stderr_text
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// Whether the supervisor thread is still running (i.e. ffmpeg has
    /// not exited and the pump has not been stopped). Once this flips
    /// to `false`, any queued frames are still drainable via
    /// [`poll_latest`](FramePump::poll_latest) until the channel is
    /// exhausted.
    pub fn is_alive(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Drain the frame channel to the newest frame, dropping stale
    /// ones. Returns `None` when no new frame has arrived (or the pump
    /// has ended and the queue is exhausted).
    pub fn poll_latest(&mut self) -> Option<PumpedFrame> {
        let rx = self.rx.as_ref()?;
        let mut latest = None;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(frame) => latest = Some(frame),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            // Queue is drained and the sender is gone; release the
            // receiver so later polls short-circuit to `None`.
            self.rx = None;
        }
        latest
    }

    /// Stop the pump: set the cancel flag (the supervisor kills and
    /// reaps ffmpeg within one poll interval), drop the receiver so a
    /// reader blocked on the bounded channel unblocks, and join the
    /// supervisor thread. Idempotent; also run by `Drop`.
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.rx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.child_pid = None;
    }
}

impl Drop for FramePump {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn config(source: &str, width: u32, height: u32, fps: f64, start_sec: f64) -> FramePumpConfig {
        FramePumpConfig {
            source: PathBuf::from(source),
            width,
            height,
            fps,
            start_sec,
        }
    }

    fn args_strings(config: &FramePumpConfig) -> Vec<String> {
        build_decode_args(config)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn frame(index: u64, byte: u8) -> PumpedFrame {
        PumpedFrame {
            index,
            pts_sec: index as f64 / 25.0,
            rgba: vec![byte; 4],
        }
    }

    /// A `FramePump` backed only by a hand-fed channel (no threads), for
    /// testing `poll_latest`/`is_alive`/`stop` without ffmpeg.
    fn test_pump(rx: Receiver<PumpedFrame>) -> FramePump {
        FramePump {
            config: config("unused.mp4", 2, 2, 25.0, 0.0),
            rx: Some(rx),
            handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
            child_pid: None,
            stderr_text: Arc::new(Mutex::new(String::new())),
        }
    }

    fn collect_frames(rx: &Receiver<PumpedFrame>) -> Vec<PumpedFrame> {
        let mut frames = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(frame) => frames.push(frame),
                Err(_) => break,
            }
        }
        frames
    }

    // --- config sanitising -------------------------------------------------

    #[test]
    fn sanitized_clamps_dimensions_to_positive_cap() {
        let clean = config("a.mp4", 640, 360, 25.0, 1.0).sanitized();
        assert_eq!((clean.width, clean.height), (640, 360));

        let zero = config("a.mp4", 0, 0, 25.0, 1.0).sanitized();
        assert_eq!((zero.width, zero.height), (1, 1));

        let over = config("a.mp4", 9000, u32::MAX, 25.0, 1.0).sanitized();
        assert_eq!((over.width, over.height), (MAX_DIMENSION, MAX_DIMENSION));

        let edge = config("a.mp4", 1, MAX_DIMENSION, 25.0, 1.0).sanitized();
        assert_eq!((edge.width, edge.height), (1, MAX_DIMENSION));
    }

    #[test]
    fn sanitized_fps_falls_back_to_default_outside_band() {
        for fps in [0.0, -5.0, f64::NAN, f64::INFINITY, 241.0, 1000.0] {
            assert_eq!(
                config("a.mp4", 2, 2, fps, 0.0).sanitized().fps,
                DEFAULT_FPS,
                "fps {fps}"
            );
        }
        for fps in [0.5, 25.0, 240.0] {
            assert_eq!(config("a.mp4", 2, 2, fps, 0.0).sanitized().fps, fps);
        }
    }

    #[test]
    fn sanitized_start_clamps_to_finite_non_negative() {
        for start in [-1.0, f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
            assert_eq!(
                config("a.mp4", 2, 2, 25.0, start).sanitized().start_sec,
                0.0,
                "start {start}"
            );
        }
        assert_eq!(config("a.mp4", 2, 2, 25.0, 12.5).sanitized().start_sec, 12.5);
        assert_eq!(config("a.mp4", 2, 2, 25.0, -0.0).sanitized().start_sec, 0.0);
    }

    #[test]
    fn sanitized_does_not_mutate_original_and_keeps_source() {
        let raw = config("dir/a.mp4", 0, 999_999, f64::NAN, -3.0);
        let clean = raw.sanitized();
        assert_eq!(raw.width, 0);
        assert_eq!(raw.height, 999_999);
        assert!(raw.fps.is_nan());
        assert_eq!(raw.start_sec, -3.0);
        assert_eq!(clean.source, PathBuf::from("dir/a.mp4"));
    }

    // --- decode args --------------------------------------------------------

    #[test]
    fn build_decode_args_shape_and_seek_before_input() {
        let args = args_strings(&config("clip.mp4", 640, 360, 25.0, 2.5));
        assert_eq!(
            args,
            vec![
                "-hide_banner", "-loglevel", "error", "-nostdin", "-ss", "2.500000", "-i",
                "clip.mp4", "-map", "0:v:0", "-an", "-sn", "-dn", "-vf", "scale=640:360", "-f",
                "rawvideo", "-pix_fmt", "rgba", "-",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
        );
        // Input seeking: `-ss` (with its value) precedes `-i`.
        let ss = args.iter().position(|a| a == "-ss").expect("-ss present");
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert!(ss < i, "-ss at {ss} must precede -i at {i}");
        // Streaming pump: no one-frame limit like the preview grab.
        assert!(!args.iter().any(|a| a == "-frames:v"), "no frame limit: {args:?}");
        assert_eq!(args.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn build_decode_args_uses_sanitised_values() {
        let args = args_strings(&config("clip.mp4", 0, 99_999, f64::NAN, -3.0));
        assert!(args.iter().any(|a| a == "scale=1:8192"), "{args:?}");
        let ss = args.iter().position(|a| a == "-ss").expect("-ss present");
        assert_eq!(args[ss + 1], "0.000000");
    }

    // --- frame_bytes --------------------------------------------------------

    #[test]
    fn frame_bytes_exact_sizes() {
        assert_eq!(frame_bytes(1, 1), Some(4));
        assert_eq!(frame_bytes(2, 2), Some(16));
        assert_eq!(frame_bytes(1920, 1080), Some(1920 * 1080 * 4));
        // Exactly at the 512 MiB cap is allowed.
        assert_eq!(frame_bytes(16384, 8192), Some(MAX_FRAME_BYTES));
    }

    #[test]
    fn frame_bytes_rejects_zero_overflow_and_over_cap() {
        assert_eq!(frame_bytes(0, 5), None);
        assert_eq!(frame_bytes(5, 0), None);
        assert_eq!(frame_bytes(0, 0), None);
        // Over the 512 MiB cap.
        assert_eq!(frame_bytes(16384, 16384), None);
        assert_eq!(frame_bytes(8192, 16385), None);
        // Checked-multiplication overflow.
        assert_eq!(frame_bytes(u32::MAX, u32::MAX), None);
        assert_eq!(frame_bytes(u32::MAX, 1 << 20), None);
    }

    // --- reader loop --------------------------------------------------------

    #[test]
    fn reader_emits_frames_with_index_and_pts() {
        let data: Vec<u8> = [10u8, 20, 30].iter().flat_map(|b| [*b; 4]).collect();
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        pump_reader(Cursor::new(data), 4, 25.0, tx, &cancel);

        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 3);
        for (n, expected_byte) in [10u8, 20, 30].iter().enumerate() {
            let frame = &frames[n];
            assert_eq!(frame.index, n as u64);
            assert!(
                (frame.pts_sec - n as f64 / 25.0).abs() < 1e-12,
                "frame {n} pts {}",
                frame.pts_sec
            );
            assert_eq!(frame.rgba, vec![*expected_byte; 4]);
        }
    }

    #[test]
    fn reader_drops_partial_trailing_frame_at_eof() {
        let mut data = vec![7u8; 8]; // two full 4-byte frames
        data.extend_from_slice(&[9, 9]); // partial third frame
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        pump_reader(Cursor::new(data), 4, 25.0, tx, &cancel);

        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].index, 1);
    }

    #[test]
    fn reader_with_pre_set_cancel_emits_nothing() {
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(true);
        pump_reader(Cursor::new(vec![1u8; 40]), 4, 25.0, tx, &cancel);
        assert!(collect_frames(&rx).is_empty());
    }

    #[test]
    fn reader_cancel_mid_stream_stops_promptly() {
        // 10k synthetic frames: without cancellation the reader would
        // run for a while; with the bounded channel it also blocks on
        // send until we drain, so both stop paths are exercised.
        let data = vec![3u8; 4 * 10_000];
        let (tx, rx) = sync_channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let reader_cancel = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            pump_reader(Cursor::new(data), 4, 25.0, tx, &reader_cancel)
        });

        for _ in 0..3 {
            rx.recv_timeout(Duration::from_secs(5))
                .expect("frame before cancel");
        }
        cancel.store(true, Ordering::SeqCst);

        // Drain until the channel disconnects; the reader must notice
        // the flag (between frames) and exit promptly, not stream all
        // 10k frames.
        let mut drained = 0usize;
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(_) => drained += 1,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("reader did not stop promptly after cancel")
                }
            }
        }
        handle.join().expect("reader thread finishes");
        assert!(drained < 10_000, "cancel should cut the stream short");
    }

    #[test]
    fn reader_sanitises_invalid_fps_for_pts() {
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        pump_reader(Cursor::new(vec![1u8; 8]), 4, f64::NAN, tx, &cancel);
        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 2);
        assert!((frames[1].pts_sec - 1.0 / DEFAULT_FPS).abs() < 1e-12);
    }

    // --- poll_latest ----------------------------------------------------------

    #[test]
    fn poll_latest_keeps_only_newest_frame() {
        let (tx, rx) = channel();
        tx.send(frame(0, 10)).expect("send 0");
        tx.send(frame(1, 20)).expect("send 1");
        tx.send(frame(2, 30)).expect("send 2");
        drop(tx);

        let mut pump = test_pump(rx);
        let latest = pump.poll_latest().expect("newest frame");
        assert_eq!(latest.index, 2);
        assert_eq!(latest.rgba, vec![30u8; 4]);
        // Stale frames were dropped and the channel is exhausted.
        assert!(pump.poll_latest().is_none());
    }

    #[test]
    fn poll_latest_empty_channel_is_none_and_stop_is_idempotent() {
        let (tx, rx) = channel();
        let mut pump = test_pump(rx);
        assert!(pump.poll_latest().is_none());
        assert!(!pump.is_alive());
        pump.stop();
        pump.stop();
        assert!(pump.poll_latest().is_none());
        drop(tx);
    }

    // --- stderr helpers -----------------------------------------------------

    #[test]
    fn stderr_tail_collapses_whitespace() {
        assert_eq!(stderr_tail(b"  line one\n\tline   two  "), "line one line two");
        assert_eq!(stderr_tail(b""), "");
        assert_eq!(stderr_tail(b" \n\t "), "");
    }

    #[test]
    fn drain_stderr_tail_keeps_only_recent_bytes() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let drained = drain_stderr_tail(Cursor::new(data.clone()));
        assert_eq!(drained.len(), STDERR_KEEP_BYTES);
        assert_eq!(drained.as_slice(), &data[data.len() - STDERR_KEEP_BYTES..]);
    }

    // --- start validation (no real ffmpeg spawned) --------------------------

    #[test]
    fn start_rejects_empty_source_and_program() {
        let empty_source = config("", 64, 64, 30.0, 0.0);
        match FramePump::start(empty_source, OsStr::new("ffmpeg")) {
            Err(PlaybackError::InvalidConfig(msg)) => {
                assert!(msg.contains("source"), "{msg}")
            }
            Err(other) => panic!("expected InvalidConfig, got {other}"),
            Ok(_) => panic!("expected InvalidConfig, got a running pump"),
        }

        match FramePump::start(config("a.mp4", 64, 64, 30.0, 0.0), OsStr::new("")) {
            Err(PlaybackError::InvalidConfig(msg)) => {
                assert!(msg.contains("ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected InvalidConfig, got {other}"),
            Ok(_) => panic!("expected InvalidConfig, got a running pump"),
        }
    }

    #[test]
    fn start_with_missing_ffmpeg_is_spawn_error() {
        // The binary does not exist, so no real ffmpeg runs: this only
        // exercises the supervisor's spawn-failure handshake.
        match FramePump::start(
            config("a.mp4", 64, 64, 30.0, 0.0),
            OsStr::new("openreel-definitely-missing-ffmpeg-t686"),
        ) {
            Err(PlaybackError::Spawn(msg)) => {
                assert!(msg.contains("could not run ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected Spawn, got {other}"),
            Ok(_) => panic!("expected Spawn, got a running pump"),
        }
    }

    // --- error type ---------------------------------------------------------

    #[test]
    fn playback_error_display_and_error_trait() {
        assert!(PlaybackError::Spawn("boom".to_string())
            .to_string()
            .contains("boom"));
        assert!(PlaybackError::InvalidConfig("bad".to_string())
            .to_string()
            .contains("bad"));
        assert!(PlaybackError::FrameTooLarge
            .to_string()
            .contains(&MAX_FRAME_BYTES.to_string()));
        let _: &dyn Error = &PlaybackError::FrameTooLarge;
    }
}
