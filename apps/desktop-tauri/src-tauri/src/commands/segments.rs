//! Parallel segment-export backend (Tauri port of the Electron
//! `main/sidecar/segment-session.ts` + `main/ipc/segment-export.ts` slice).
//!
//! Commands (register all three in the single `generate_handler![...]` in
//! `src/lib.rs`, declare `pub mod segments;` in `commands/mod.rs`, and call
//! `.manage(commands::segments::SegmentState::default())` on the builder):
//!
//! - `segment_plan_check(settings_json)` -> `{ blocked: Option<String> }`:
//!   pure eligibility check; ports `segmentExportBlocker`
//!   (`packages/core/src/export/segment-plan.ts`) over raw settings JSON.
//! - `segment_spawn(app, state, session_id, segment_index, ffmpeg_args,
//!   output_path)` -> `SegmentSpawnResult`: spawns the resolved ffmpeg for one
//!   segment, tracks its child handle in `State`, and emits
//!   `segment://<session_id>/<segment_index>/stderr` (payload
//!   `{ sessionId, segmentIndex, text }`, one event per raw stderr read) and
//!   `segment://<session_id>/<segment_index>/exit` (payload
//!   `{ sessionId, segmentIndex, outputPath, code, success, cancelled,
//!   stderrTail }`). Session ids are interpolated verbatim, so callers must
//!   pass path-safe ids (Electron uses UUIDs).
//! - `segment_cancel(state, session_id)` -> `SegmentCancelResult`: marks the
//!   session cancelled and kills every tracked child of that session
//!   (segment encodes), mirroring `SegmentSession.cancel()`.
//!
//! Eligibility parity (what `segment_plan_check` does and does not port):
//! ported, in Electron order: `parallelSegments == "off"`, `segmentWindow`
//! present, codec allow-list (`h264`/`h265`/`hevc`/`prores`), ProRes 4444 /
//! 4444xq profiles, two-pass VBR (`rateControl`/`bitrateMode` == `"vbr2"`),
//! HDR (`hdr` present and not `"none"`), 10-bit (`colorDepth > 8`), AI
//! upscaling enabled, embedded captions (the field is `embedded`, *not*
//! `embed` — see the note in segment-plan.ts), any `broadcast` delivery, the
//! mp4/mov format allow-list, and smart render that may apply
//! (`smartRender` not explicitly `false` with ProRes or `encodeMode ==
//! "smallest"`). Missing optional fields never block: absent `codec` /
//! `format` fall back to the `DEFAULT_VIDEO_SETTINGS` values (`h264` /
//! `mp4`), and stringly-typed values (`"10"`, `"true"`) are read leniently.
//! NOT ported (no project/machine context in a settings-only check):
//! `decideSegments` length/tiling rules (`MIN_PARALLEL_SECONDS`, cut
//! frames, forbidden history-effect spans), worker-count sizing, and the
//! resolved-args rejections Electron adds in `startSegmentExport` after
//! `resolveExportArgs` (`color`/`alpha`/`dolby`/`scan`/`vr`, encoder
//! probing, hardware-encoder worker cap, chapter file handling).
//!
//! Join / session parity gaps (deliberate in this backend-only slice):
//! - Electron joins non-ProRes (MPEG-TS) segments by byte-appending them
//!   (their timestamps are pinned to the output grid) and then muxes the
//!   separately rendered audio WAV in the same final pass, with chapters,
//!   an `hvc1` tag for HEVC, `-video_track_timescale` and clamped audio
//!   bitrate via `buildAssembleArgs`. ProRes segments use the concat
//!   demuxer. No join command is provided in this module; joining lives
//!   in `export_segments`.
//! - MXF OP-Atom (one file per essence track: `<name>_V01.mxf`,
//!   `<name>_A01.mxf`, ...) is unsupported beyond being blocked:
//!   `broadcast` and non-mp4/mov `format` checks reject it in
//!   `segment_plan_check`, and a single-output concat join cannot
//!   represent it anyway.
//! - Electron `ExportJob` pipes raw RGBA frames into ffmpeg's stdin
//!   (`-i pipe:0`); this slice spawns with stdin nulled, so `ffmpeg_args`
//!   must be self-contained (inputs ffmpeg opens itself) until a frame-feed
//!   command lands. `output_path` is informational (returned in results /
//!   exit payloads, parent directory created if missing); callers include
//!   the real output path inside `ffmpeg_args`, as `buildFfmpegArgs` does.
//! - No segment bookkeeping: tiling validation, per-segment exact frame
//!   counts (`SegmentSession.complete`), take-next scheduling and the
//!   audio-render window are Electron `segment-export.ts` / frontend
//!   concerns (T18). Cancelled session ids are retained for the process
//!   life (ids are one-shot UUIDs); there is no dispose command here.
//! - ffmpeg resolution duplicates the small `resolveFfmpegPath` helper
//!   locally (Electron: `OPENREEL_FFMPEG_PATH` dev override, then the
//!   bundled binary): debug-only env override, then `ffmpeg[.exe]` /
//!   triple-suffixed names next to the current executable (Tauri
//!   `externalBin` layout) and under its `binaries/` subdir, then a bare
//!   `ffmpeg` name resolved via `PATH`. It does not use the
//!   `tauri-plugin-shell` sidecar resolver; swap `resolve_ffmpeg_path` if
//!   the shell-wide helper (T4) standardises on that.

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use tauri::{Emitter, State};

/// Electron keeps the last 4096 characters of stderr for error messages
/// (`tail = (tail + text).slice(-4096)` in segment-session.ts).
const STDERR_TAIL_BYTES: usize = 4096;

type ChildArc = Arc<Mutex<Child>>;
type SegmentKey = (String, u32);

struct SegmentInner {
    children: Mutex<HashMap<SegmentKey, ChildArc>>,
    cancelled: Mutex<HashSet<String>>,
}

impl Default for SegmentInner {
    fn default() -> Self {
        Self {
            children: Mutex::new(HashMap::new()),
            cancelled: Mutex::new(HashSet::new()),
        }
    }
}

/// Managed state for the segment commands: live ffmpeg children keyed by
/// `(session_id, segment_index)`, plus the set of cancelled session ids.
/// Register with `.manage(SegmentState::default())` in `crate::run`.
pub struct SegmentState {
    inner: Arc<SegmentInner>,
}

impl Default for SegmentState {
    fn default() -> Self {
        Self {
            inner: Arc::new(SegmentInner::default()),
        }
    }
}

impl SegmentState {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Lock without panicking the calling thread on a poisoned mutex: a killed
/// or panicked sibling thread must not take the other segment threads down.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Append `text` to a stderr tail, keeping only the last `keep` bytes
/// (trimmed to a char boundary), like the Electron `slice(-4096)`.
fn push_tail(tail: &mut String, text: &str, keep: usize) {
    tail.push_str(text);
    if tail.len() > keep {
        let mut start = tail.len() - keep;
        while start < tail.len() && !tail.is_char_boundary(start) {
            start += 1;
        }
        tail.drain(..start);
    }
}

fn is_cancelled(inner: &SegmentInner, session_id: &str) -> bool {
    lock(&inner.cancelled).contains(session_id)
}

/// Insert a spawned child; returns false (and inserts nothing) when a child
/// for the same key is already tracked.
fn register_child(inner: &SegmentInner, key: &SegmentKey, child: &ChildArc) -> bool {
    let mut children = lock(&inner.children);
    if children.contains_key(key) {
        return false;
    }
    children.insert(key.clone(), child.clone());
    true
}

/// Remove the map entry for `key` only if it still holds `child` (a respawn
/// for the same segment must not be evicted by the previous waiter's exit).
fn remove_child(inner: &SegmentInner, key: &SegmentKey, child: &ChildArc) {
    let mut children = lock(&inner.children);
    let is_same = children
        .get(key)
        .map(|current| Arc::ptr_eq(current, child))
        .unwrap_or(false);
    if is_same {
        children.remove(key);
    }
}

/// Create the parent directory of an output path if it has one and it does
/// not exist yet (Electron pre-creates the session scratch dir; here the
/// caller owns paths, so this is best-effort convenience only).
fn ensure_parent_dir(path: &str) {
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
}

/// Optional per-chunk stderr callback.
type StderrChunkHandler = Arc<dyn Fn(&str) + Send + Sync>;

/// Drain a child's stderr into a shared tail, optionally forwarding each
/// raw chunk to `on_chunk` (used to emit the per-segment stderr events).
/// Returns the reader handle so waiters can join it after the child exits
/// (the pipe reaches EOF then, so the join cannot hang on a dead child).
fn spawn_stderr_reader(
    stderr: Option<std::process::ChildStderr>,
    tail: Arc<Mutex<String>>,
    on_chunk: Option<StderrChunkHandler>,
) -> Option<thread::JoinHandle<()>> {
    let mut stderr = stderr?;
    Some(thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    push_tail(&mut lock(&tail), &text, STDERR_TAIL_BYTES);
                    if let Some(on_chunk) = &on_chunk {
                        on_chunk(&text);
                    }
                }
            }
        }
    }))
}

/// Bundled-ffmpeg resolution, duplicated locally per the T4 pattern (see the
/// module docs): `OPENREEL_FFMPEG_PATH` in debug builds, `ffmpeg[.exe]` /
/// `ffmpeg-<target-triple>[.exe]` next to the current executable and under
/// its `binaries/` subdir (Tauri `externalBin` puts the sidecar next to the
/// app binary with the triple stripped), else a bare name for `PATH`.
fn resolve_ffmpeg_path() -> PathBuf {
    #[cfg(debug_assertions)]
    {
        if let Ok(override_path) = std::env::var("OPENREEL_FFMPEG_PATH") {
            if !override_path.trim().is_empty() {
                return PathBuf::from(override_path);
            }
        }
    }
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let triple_name = format!(
        "ffmpeg-{}{}",
        target_triple(),
        if cfg!(windows) { ".exe" } else { "" }
    );
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
            bases.push(dir.join("binaries"));
        }
    }
    for base in &bases {
        for name in [exe_name, triple_name.as_str()] {
            let candidate = base.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn target_triple() -> String {
    if cfg!(all(windows, target_arch = "x86_64")) {
        return "x86_64-pc-windows-msvc".to_string();
    }
    if cfg!(all(windows, target_arch = "aarch64")) {
        return "aarch64-pc-windows-msvc".to_string();
    }
    if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        return "x86_64-apple-darwin".to_string();
    }
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return "aarch64-apple-darwin".to_string();
    }
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return "x86_64-unknown-linux-gnu".to_string();
    }
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        return "aarch64-unknown-linux-gnu".to_string();
    }
    format!(
        "{}-unknown-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    )
}

// ---------------------------------------------------------------------------
// segment_plan_check
// ---------------------------------------------------------------------------

/// Result of `segment_plan_check`: `blocked` is the Electron blocker string,
/// or `None` when the settings may be split into parallel segments.
#[derive(Clone, Debug, Serialize)]
pub struct SegmentPlanCheckResult {
    pub blocked: Option<String>,
}

/// JS truthiness for a settings field read leniently from JSON: absent /
/// `null` / `false` / `""` / `0` are falsy, any object or array is truthy
/// (matching the Electron checks on `segmentWindow` / `broadcast`).
fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(_) => true,
    }
}

/// Lower-cased, trimmed string field, or `None` when absent / not a string /
/// empty after trimming.
fn normalized_str(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_ascii_lowercase())
    }
}

/// Display form of a JSON value for blocker messages (Electron interpolates
/// the raw codec/format with `.toUpperCase()`).
fn json_display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => "unknown".to_string(),
    }
}

/// Numeric field read leniently: JSON numbers, or numeric strings like "10".
fn json_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn blocked(message: &str) -> SegmentPlanCheckResult {
    SegmentPlanCheckResult {
        blocked: Some(message.to_string()),
    }
}

/// Port of `segmentExportBlocker` over raw settings JSON (see module docs
/// for the exact rule list and the deliberate gaps). Field reads are lenient:
/// missing optional fields use `DEFAULT_VIDEO_SETTINGS` semantics and never
/// block on their own; comparisons trim and ignore ASCII case.
#[tauri::command]
pub fn segment_plan_check(settings_json: Value) -> SegmentPlanCheckResult {
    let get = |key: &str| settings_json.get(key);

    if normalized_str(get("parallelSegments")).as_deref() == Some("off") {
        return blocked("Parallel segments are turned off.");
    }
    if json_truthy(get("segmentWindow")) {
        return blocked("This is already a segment of a parallel export.");
    }

    // Codec: absent/null/empty defaults to h264 (DEFAULT_VIDEO_SETTINGS);
    // a present non-string is unusable and blocks with its display form.
    let (codec, codec_display) = match get("codec") {
        None | Some(Value::Null) => ("h264".to_string(), "H264".to_string()),
        Some(Value::String(s)) if s.trim().is_empty() => {
            ("h264".to_string(), "H264".to_string())
        }
        Some(Value::String(s)) => (
            s.trim().to_ascii_lowercase(),
            s.trim().to_uppercase(),
        ),
        Some(other) => (String::new(), json_display(other).trim().to_uppercase()),
    };
    if !matches!(codec.as_str(), "h264" | "h265" | "hevc" | "prores") {
        return blocked(&format!("{codec_display} is encoded as one stream."));
    }
    if codec == "prores"
        && matches!(
            normalized_str(get("proresProfile")).as_deref(),
            Some("4444" | "4444xq")
        )
    {
        return blocked("ProRes 4444 is encoded as one stream.");
    }

    // Two-pass VBR: `rateControl` directly, or via `bitrateMode` >
    // `effectiveRateControl` (types.ts) when rateControl is absent.
    if normalized_str(get("rateControl")).as_deref() == Some("vbr2")
        || (normalized_str(get("rateControl")).is_none()
            && normalized_str(get("bitrateMode")).as_deref() == Some("vbr2"))
    {
        return blocked("Two-pass VBR needs the whole timeline in one encode.");
    }

    let hdr_blocked = match get("hdr") {
        Some(Value::String(s)) => {
            let t = s.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("none")
        }
        Some(Value::Bool(b)) => *b,
        _ => false,
    };
    if hdr_blocked {
        return blocked("HDR output is encoded as one stream.");
    }

    if json_number(get("colorDepth")).map(|d| d > 8.0).unwrap_or(false) {
        return blocked("10-bit output is encoded as one stream.");
    }

    let upscaling_blocked = get("upscaling")
        .and_then(|u| u.get("enabled"))
        .map(|enabled| {
            matches!(enabled, Value::Bool(true))
                || enabled
                    .as_str()
                    .map(|s| s.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false)
        })
        .unwrap_or(false);
    if upscaling_blocked {
        return blocked("AI upscaling keeps state between frames.");
    }

    // Captions: the per-track field is `embedded` ("none" | "subtitle" |
    // "cea608") — the previous `embed` check never matched, so embedded
    // captions slipped into parallel segment export (segment-plan.ts).
    // Ported exactly: a track blocks when `embedded` is truthy and not
    // "none" (a boolean true therefore blocks, as in JS).
    let captions_blocked = get("captions")
        .and_then(|c| c.get("tracks"))
        .and_then(Value::as_array)
        .map(|tracks| {
            tracks.iter().any(|track| match track.get("embedded") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => false,
                Some(Value::Bool(true)) => true,
                Some(Value::String(s)) => {
                    let t = s.trim();
                    !t.is_empty() && !t.eq_ignore_ascii_case("none")
                }
                Some(_) => true,
            })
        })
        .unwrap_or(false);
    if captions_blocked {
        return blocked("Embedded captions are written by one encode.");
    }

    if json_truthy(get("broadcast")) {
        return blocked("Broadcast delivery is written by one encode.");
    }

    // Format: absent/null/empty defaults to mp4 (DEFAULT_VIDEO_SETTINGS).
    let (format, format_display) = match get("format") {
        None | Some(Value::Null) => ("mp4".to_string(), "MP4".to_string()),
        Some(Value::String(s)) if s.trim().is_empty() => {
            ("mp4".to_string(), "MP4".to_string())
        }
        Some(Value::String(s)) => (
            s.trim().to_ascii_lowercase(),
            s.trim().to_uppercase(),
        ),
        Some(other) => (String::new(), json_display(other).trim().to_uppercase()),
    };
    if !matches!(format.as_str(), "mp4" | "mov") {
        return blocked(&format!("{format_display} is written by one encode."));
    }

    // Smart render copies untouched source runs on the desktop (always for
    // ProRes, with the "smallest" encode mode for H.264 / HEVC); only an
    // explicit `smartRender: false` turns that off (Electron `!== false`).
    let smart_off = matches!(get("smartRender"), Some(Value::Bool(false)));
    let smart_may_apply = !smart_off
        && (codec == "prores"
            || normalized_str(get("encodeMode")).as_deref() == Some("smallest"));
    if smart_may_apply {
        return blocked(
            "Smart render may copy parts of the sources; turn it off to render in parallel segments.",
        );
    }

    SegmentPlanCheckResult { blocked: None }
}

// ---------------------------------------------------------------------------
// segment_spawn / segment_cancel
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentSpawnResult {
    pub session_id: String,
    pub segment_index: u32,
    pub output_path: String,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentStderrPayload {
    pub session_id: String,
    pub segment_index: u32,
    /// One raw stderr read (may split lines and contain `\r` progress
    /// updates); frontends parse `frame=` progress from this if needed.
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentExitPayload {
    pub session_id: String,
    pub segment_index: u32,
    pub output_path: String,
    pub code: Option<i32>,
    /// Process exit success and the session was not cancelled (Electron's
    /// assemble path rejects with "Export cancelled" when cancelled).
    pub success: bool,
    pub cancelled: bool,
    pub stderr_tail: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentCancelResult {
    pub session_id: String,
    /// Children that were sent kill signals (already-exited children that
    /// the waiter has not reaped yet are not counted).
    pub killed: usize,
}

/// Spawn the resolved ffmpeg for one segment.
///
/// `ffmpeg_args` are passed to ffmpeg verbatim and must be complete,
/// including the final output path (mirroring Electron, where
/// `argsFor(segment)` rewrites `outputPath` before `buildFfmpegArgs`);
/// `output_path` is tracked/reported and its parent directory is created
/// if missing. Stdin/stdout are nulled (Electron pipes raw frames on
/// stdin — see the module-doc gap). Emits `segment://<session>/<index>/stderr`
/// per stderr read and `.../exit` when the child ends; the child is
/// tracked in `State` until then so `segment_cancel` can kill it.
#[tauri::command]
pub fn segment_spawn(
    app: tauri::AppHandle,
    state: State<'_, SegmentState>,
    session_id: String,
    segment_index: u32,
    ffmpeg_args: Vec<String>,
    output_path: String,
) -> Result<SegmentSpawnResult, String> {
    if session_id.trim().is_empty() {
        return Err("segment_spawn: session_id is empty".to_string());
    }
    if ffmpeg_args.is_empty() {
        return Err("segment_spawn: ffmpeg_args is empty".to_string());
    }
    if is_cancelled(&state.inner, &session_id) {
        return Err("Export cancelled".to_string());
    }
    let key: SegmentKey = (session_id.clone(), segment_index);
    {
        let children = lock(&state.inner.children);
        if children.contains_key(&key) {
            return Err(format!(
                "segment {segment_index} of session {session_id} is already running"
            ));
        }
    }

    ensure_parent_dir(&output_path);
    let ffmpeg = resolve_ffmpeg_path();
    let child = Command::new(&ffmpeg)
        .args(&ffmpeg_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn ffmpeg ({}): {e}", ffmpeg.display()))?;
    let pid = child.id();

    let child_arc: ChildArc = Arc::new(Mutex::new(child));
    if !register_child(&state.inner, &key, &child_arc) {
        // Lost a race with a concurrent spawn for the same segment.
        {
            let mut raced = lock(&child_arc);
            let _ = raced.kill();
        }
        return Err(format!(
            "segment {segment_index} of session {session_id} is already running"
        ));
    }

    let tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let stderr = {
        let mut guard = lock(&child_arc);
        guard.stderr.take()
    };
    let on_chunk: StderrChunkHandler = {
        let app = app.clone();
        let session_id = session_id.clone();
        Arc::new(move |text: &str| {
            let _ = app.emit(
                &format!("segment://{session_id}/{segment_index}/stderr"),
                SegmentStderrPayload {
                    session_id: session_id.clone(),
                    segment_index,
                    text: text.to_string(),
                },
            );
        })
    };
    let reader = spawn_stderr_reader(stderr, tail.clone(), Some(on_chunk));

    // Waiter: polls `try_wait` (the cancel path needs the same handle to
    // kill), then joins the stderr reader and emits the exit event.
    let inner = state.inner.clone();
    let waiter_child = child_arc.clone();
    let waiter_key = key.clone();
    let waiter_session = session_id.clone();
    let waiter_output = output_path.clone();
    let waiter_tail = tail.clone();
    let waiter_app = app.clone();
    thread::spawn(move || {
        let status: Option<std::process::ExitStatus> = loop {
            let polled = {
                let mut guard = lock(&waiter_child);
                guard.try_wait()
            };
            match polled {
                Ok(Some(exited)) => break Some(exited),
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break None,
            }
        };
        if let Some(reader) = reader {
            let _ = reader.join();
        }
        remove_child(&inner, &waiter_key, &waiter_child);
        let cancelled = is_cancelled(&inner, &waiter_session);
        let success = status
            .as_ref()
            .map(|s| s.success())
            .unwrap_or(false)
            && !cancelled;
        let _ = waiter_app.emit(
            &format!(
                "segment://{}/{segment_index}/exit",
                waiter_key.0
            ),
            SegmentExitPayload {
                session_id: waiter_session,
                segment_index: waiter_key.1,
                output_path: waiter_output,
                code: status.as_ref().and_then(|s| s.code()),
                success,
                cancelled,
                stderr_tail: lock(&waiter_tail).clone(),
            },
        );
    });

    Ok(SegmentSpawnResult {
        session_id,
        segment_index,
        output_path,
        pid: Some(pid),
    })
}

/// Kill every tracked ffmpeg child of `session_id` (segment encodes),
/// after marking the session cancelled so late exits report
/// "Export cancelled" (Electron `SegmentSession.cancel()` sets the flag
/// before `kill("SIGKILL")`).
/// Idempotent: an unknown or already-finished session kills 0 children.
#[tauri::command]
pub fn segment_cancel(
    state: State<'_, SegmentState>,
    session_id: String,
) -> Result<SegmentCancelResult, String> {
    if session_id.trim().is_empty() {
        return Err("segment_cancel: session_id is empty".to_string());
    }
    let killed = cancel_session_children(&state, &session_id);
    Ok(SegmentCancelResult { session_id, killed })
}

/// Mark `session_id` cancelled and kill every tracked child of it (segment
/// encodes), returning how many were sent kill
/// signals. The `segment_cancel` command body, extracted so
/// `export_segments` teardown (its `fail`/`cancel`, which Electron runs via
/// `cancelSegmentJobs`) can reach the same children without holding this
/// module's `State` (T448). Idempotent: unknown/finished sessions kill 0.
pub(crate) fn cancel_session_children(state: &SegmentState, session_id: &str) -> usize {
    {
        let mut cancelled = lock(&state.inner.cancelled);
        cancelled.insert(session_id.to_string());
    }
    // Clone the handles first so the map lock is not held while taking the
    // per-child locks (the waiter takes them in the opposite order).
    let targets: Vec<ChildArc> = {
        let children = lock(&state.inner.children);
        children
            .iter()
            .filter(|(key, _)| key.0 == session_id)
            .map(|(_, child)| child.clone())
            .collect()
    };
    let mut killed = 0usize;
    for target in &targets {
        let mut guard = lock(target);
        match guard.try_wait() {
            Ok(Some(_)) => {}
            _ => {
                if guard.kill().is_ok() {
                    killed += 1;
                }
            }
        }
    }
    killed
}

