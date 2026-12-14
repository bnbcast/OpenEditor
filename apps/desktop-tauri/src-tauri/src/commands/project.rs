//! Project Manager (estimate / copy-start / cancel) + parallel segment-export
//! window skeleton — Tauri port of the Electron main-process modules:
//!
//! - `apps/desktop/src/main/project-manager/ipc.ts` — estimate/start/cancel
//!   handlers (jobs map, broadcast of `ProjectManagerEvent` to all windows).
//! - `apps/desktop/src/main/project-manager/runner.ts` — `parseProject`,
//!   `scanProject`, disk guard (~1.25x estimate + 8 MiB), `uniqueDir`,
//!   copy-with-progress via `.part` + rename, transcode/trim/proxy via
//!   `runFfmpeg(buildConsolidateArgs(...))` + `presetCodecArgs`/`proxyCodecArgs`,
//!   render-cache copy, `applyPlan` rewrite, writes `<name>.oreel`, and deletes
//!   the folder it created on failure/cancel.
//! - `apps/desktop/src/shared/project-manager.ts` — the 512 MiB cap on the
//!   project JSON string (`z.string().max(512 * 1024 * 1024)`).
//! - `apps/desktop/src/main/ipc/segment-export.ts` — hidden worker windows
//!   (`#/export-segment-worker/<session>/<video|audio>`), one audio window,
//!   worker init/next/audio-chunk/audio-finish/fail, assembly + teardown.
//! - `apps/desktop/src/main/sidecar/segment-session.ts` — `SegmentSession`
//!   tiling validation, per-segment ffmpeg args/files, lossless join
//!   (video stream-copy + muxed audio), `cancel()` kills the ffmpeg join.
//!
//! Commands for the single `generate_handler![…]` in `crate::run`
//! (`src/lib.rs`); the integrator must also declare `pub mod project;` in
//! `src/commands/mod.rs`. No Tauri state setup (`.manage(..)`) is needed:
//! the project-job cancel flags live in a process-global static below.
//! ```text
//! commands::project::project_estimate,
//! commands::project::project_start,
//! commands::project::project_cancel,
//! commands::project::segment_export_start,
//! commands::project::segment_export_cancel,
//! ```
//!
//! JS signatures (Tauri converts snake_case params to camelCase):
//! ```text
//! invoke("project_estimate", { projectJsonPathOrValue, mode })
//!   // -> { files: [{ path, size, exists }], totalBytes, missing: string[],
//!   //      note?: string }
//! invoke("project_start", { jobId, projectPath, targetDir, mode })
//!   // mode "copy" | "collect" | "transcode" | "proxy" | "trim" |
//!   // "consolidate" (trim aliases: "transcode-trim" / "consolidate-trim").
//!   // Runs to completion in this call (async command, off the main thread),
//!   // emitting
//!   //   listen(`project://${jobId}/progress`)
//!   //     -> { jobId, phase, fraction, label, itemIndex, itemCount,
//!   //          currentPath?, destDir?, projectPath?, error? }
//!   // -> { jobId, destDir, projectPath, filesCopied, bytesCopied, missing,
//!   //      notes? }  (`notes` only when non-empty: proxy/trim copy fallbacks
//!   //      and other per-file mode decisions, never silent)
//! invoke<boolean>("project_cancel", { jobId })  // true iff a job was signalled
//! invoke("segment_export_start", { sessionId, jobId?, workers? })
//!   // -> { sessionId, label, jobId?, workers? } + emits
//!   //   listen(`segment-export://${sessionId}/ready`)
//! invoke<boolean>("segment_export_cancel", { sessionId })
//!   // true iff a hidden worker window existed and was closed
//! ```
//!
//! ## Copied (Phase B skeleton)
//!
//! - Estimate: loads the project from a file path OR a raw JSON string
//!   (512 MiB read cap, mirroring the Electron zod cap), walks the JSON for
//!   `sourceFile.path` / `proxy.path` string values (de-duplicated, order
//!   preserved), stats each, returns sizes + `missing`.
//! - Start, copy mode: registers an `AtomicBool` cancel flag, creates
//!   `targetDir/Media`, copies each existing source preserving its basename
//!   (collisions suffixed `_2`, `_3`, … — a simplification of Electron's
//!   `uniqueRel`), chunked through a `.part` file renamed on completion,
//!   checking the cancel flag between files and between chunks. Progress
//!   events mirror the Electron phases (`scanning`/`running`/`finalizing`/
//!   `done`/`error`/`cancelled`). Finally writes the rewritten project as
//!   `<name>.oreel` in `targetDir` (via `.oreel.part` + rename): path
//!   rewriting replaces only whole JSON string tokens exactly equal to a
//!   produced file's old path (its quoted, JSON-escaped form; T471 — the
//!   former raw substring replace also rewrote that path inside longer
//!   sibling paths and free-text values). Deliberately simple; see the
//!   deferred list for what Electron's `applyPlan` does instead. Missing
//!   sources are skipped and left unchanged in the rewritten JSON
//!   (Electron marks them `offline`).
//! - Start, transcode / proxy / trim modes (T96): per media-library item
//!   (`nativeSource.path || sourceFile.path`, mirroring Electron's
//!   `pathOfItem`; kind from the item `type`, else extension) spawn the
//!   local `resolve_ffmpeg` helper (T4 `media.rs` pattern) writing
//!   `<dest>.part`, renamed on success (removed on error/cancel):
//!   - `transcode`: video -> `libx264 -preset medium -crf 18 -pix_fmt
//!     yuv420p -movflags +faststart` + `aac 256k`, `Media/<stem>.mp4`
//!     (Electron's `presetCodecArgs("h264")` in `ffmpeg-args.ts` is the same
//!     shape at crf 14; crf 18 here is the T96 spec). Audio-only ->
//!     `pcm_s16le` WAV (Electron's `audioOnly` branch). Images / unknown
//!     kinds are copied unchanged with a `notes` entry (Electron also
//!     copies images in consolidate mode).
//!   - `proxy`: video only -> `scale=960:-2`, `libx264 -preset veryfast
//!     -crf 28` (Electron proxy codec preset, T96 crf) + `-an`,
//!     `Media/<stem>.mp4`. Non-video items are copied unchanged and noted
//!     in the result `notes`.
//!   - `trim` / `consolidate`: like transcode, additionally input-seeked
//!     with `-ss <start> -t <dur>` per file when the project JSON has clip
//!     ranges for it — objects with string `mediaId` + numeric
//!     `inPoint`/`outPoint` in `timeline.tracks[].clips[]` or
//!     `sequences[].timeline.tracks[].clips[]` (Electron `usage.ts`
//!     source ranges; subclip media ids resolve to their parent item).
//!     Overlapping ranges merge; several disjoint ranges are joined as
//!     one span (min start .. max end, noted). If NO collected file has
//!     any clip range, the mode returns `Err` honest BEFORE `targetDir`
//!     is created — there is no silent whole-file "trim". Files with no
//!     range in an otherwise trimmable project are transcoded whole and
//!     noted.
//!   Progress reuses the existing `scanning`/`running`/`finalizing`/
//!   `done`/`error`/`cancelled` phases (within-file fraction from
//!   ffmpeg `-progress pipe:1` `out_time_*` over the item's metadata
//!   duration, when known). Cancel is checked between files and polled
//!   while ffmpeg runs; the running `Child` lives in a per-job
//!   `Mutex<Option<Child>>` registry slot so `project_cancel` can kill it
//!   immediately (the poll loop also kills on the flag).
//! - Cancel: sets the job's flag (and kills the current ffmpeg child, if
//!   any); the copy/ffmpeg loops observe it and abort.
//! - Segment export: creates ONE hidden (`visible(false)`) Tauri webview
//!   window for the session, emits a `ready` event, and cancel closes the
//!   window by its deterministic label.
//!
//! ## Deferred (honest gaps — NOT silently degraded)
//!
//! - Planning/probing: no ffprobe `DiskInfo`, no core `planProjectManager`
//!   (sequence selection, `excludeUnused`, handles, rename-to-clip-names),
//!   no `proxy.previewPath` twin, no render-cache copy, and no probe-based
//!   stream mapping (ffmpeg modes assume the item kind: `-map 0:v:0` +
//!   optional audio for video, first audio stream for audio-only).
//!   Consequently `project_estimate` reports on-disk SOURCE sizes even for
//!   a transcode/proxy/trim mode (flagged via its `note` field) — it is
//!   not Electron's preset-based estimate. Trim output is NOT
//!   offset-adjusted in the rewritten JSON (see rewrite fidelity below):
//!   clip `inPoint`s still address the untrimmed source timeline.
//! - Disk guard: Electron refuses to start when free space < 1.25x estimate
//!   + 8 MiB. Deferred here: std has no portable statfs/free-space API and
//!   no new crates are allowed in this skeleton; callers can compare
//!   `project_estimate.totalBytes` themselves.
//! - Cleanup on cancel/error: targetDir is caller-owned here, so partial
//!   copies are left in place (only the in-flight `.part` file is removed).
//!   Electron deletes the unique folder it created; this skeleton never
//!   deletes a caller-provided directory.
//! - Rewrite fidelity: textual replacement only — no new project id/name,
//!   no dropped media, no metadata refresh (Electron `applyPlan`). The
//!   replacement is exact-token (a whole quoted JSON string equal to the
//!   old path, in canonical serde escaping), so a path occurring as a
//!   substring of a longer path/value is left alone; a path string stored
//!   with non-canonical escapes (e.g. `\/` or `\uXXXX`) would be missed.
//! - Segment rendering (Phase C): no session state is stored, no segments
//!   are validated/handed out, no extra video workers or the audio window
//!   are spawned, there are no worker init/next/audio-chunk/finish/fail
//!   commands, and there is no `SegmentSession` assembly (ffmpeg join),
//!   encoder probing, power hold or scratch temp dir. `job_id`/`workers`
//!   are accepted and echoed/clamped only.
//!   Integration FB: the window URL below is the skeleton placeholder
//!   `index.html#/segment-worker`. The web app's real worker dispatch is
//!   `#/export-segment-worker/<sessionId>/<video|audio>`
//!   (`apps/web/src/services/export-queue/segment-worker-protocol.ts`,
//!   handled in `apps/web/src/main.tsx`) — Electron loads exactly that hash
//!   in its hidden windows. Phase C must either switch this URL to that
//!   per-role hash or add a `#/segment-worker` route alias before real
//!   segment rendering is wired through this command.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

/// Mirrors `projectJson` in `apps/desktop/src/shared/project-manager.ts`:
/// the project JSON (as a string, or the file holding it) is capped at 512 MiB.
const MAX_PROJECT_BYTES: u64 = 512 * 1024 * 1024;

const CANCELLED_MESSAGE: &str = "project job cancelled";

// ---------------------------------------------------------------------------
// Shared project loading / media-path collection
// ---------------------------------------------------------------------------

/// Loads `(text, value)` for a project given either as a raw JSON string
/// (what the Electron renderer sends) or as a path to a `.oreel`/JSON file.
/// The 512 MiB cap is checked against the input length / file metadata
/// before reading; a file that grows between the check and the read is a
/// documented skeleton limitation (Electron caps the string it already has).
fn load_project(input: &str) -> Result<(String, Value), String> {
    let trimmed = input.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if trimmed.len() as u64 > MAX_PROJECT_BYTES {
            return Err(format!(
                "project JSON exceeds the {} MiB cap",
                MAX_PROJECT_BYTES / 1024 / 1024
            ));
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("invalid project JSON: {err}"))?;
        return Ok((trimmed.to_string(), value));
    }
    let path = Path::new(trimmed);
    let metadata = std::fs::metadata(path)
        .map_err(|err| format!("cannot read project file {}: {err}", path.display()))?;
    if metadata.len() > MAX_PROJECT_BYTES {
        return Err(format!(
            "project file {} exceeds the {} MiB cap",
            path.display(),
            MAX_PROJECT_BYTES / 1024 / 1024
        ));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("cannot read project file {}: {err}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|err| format!("invalid project JSON in {}: {err}", path.display()))?;
    Ok((text, value))
}

/// The project object itself: Electron's `parseProject` unwraps a top-level
/// `{ project: … }` envelope when the top level has no `mediaLibrary`.
fn project_root(value: &Value) -> &Value {
    if value.get("mediaLibrary").is_none() {
        if let Some(project) = value.get("project") {
            return project;
        }
    }
    value
}

/// Collects media paths by walking every JSON value looking for `sourceFile`
/// and `proxy` objects and taking their string `path` — the Rust skeleton
/// analogue of Electron's `pathOfItem` (`nativeSource?.path || sourceFile?.path`)
/// plus the proxy path from `diskInfoFor`. De-duplicated, order preserved.
/// (`nativeSource` and `proxy.previewPath` are deferred; see module docs.)
fn collect_media_paths(value: &Value) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>, seen: &mut HashSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key == "sourceFile" || key == "proxy" {
                        if let Some(path) = child.get("path").and_then(Value::as_str) {
                            if !path.is_empty() && seen.insert(path.to_string()) {
                                out.push(path.to_string());
                            }
                        }
                    }
                    walk(child, out, seen);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, out, seen);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    walk(value, &mut out, &mut seen);
    out
}

/// `(size, exists)` for a media path; directories and missing files are
/// reported as `(0, false)` (Electron's `diskInfoFor` requires `isFile()`).
fn stat_file(path: &str) -> (u64, bool) {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => (metadata.len(), true),
        _ => (0, false),
    }
}

// ---------------------------------------------------------------------------
// project_estimate
// ---------------------------------------------------------------------------

/// Electron/Task mode names. Electron itself uses `collect` (copy) vs
/// `consolidate` (transcode, optionally trimmed); the task adds the
/// `copy`/`transcode`/`trim`/`proxy` aliases. `trim` and `consolidate`
/// (plus the explicit `*-trim` spellings) are the trimmed transcode class.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProjectMode {
    Copy,
    Transcode,
    Proxy,
    Trim,
}

impl ProjectMode {
    fn as_str(self) -> &'static str {
        match self {
            ProjectMode::Copy => "copy",
            ProjectMode::Transcode => "transcode",
            ProjectMode::Proxy => "proxy",
            ProjectMode::Trim => "trim",
        }
    }
}

fn classify_mode(mode: &str) -> Result<ProjectMode, String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "copy" | "collect" => Ok(ProjectMode::Copy),
        "transcode" => Ok(ProjectMode::Transcode),
        "proxy" => Ok(ProjectMode::Proxy),
        "trim" | "consolidate" | "transcode-trim" | "consolidate-trim" => Ok(ProjectMode::Trim),
        other => Err(format!(
            "unknown project mode '{other}' (expected 'copy', 'transcode', 'proxy', 'trim' or 'consolidate')"
        )),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEstimateFile {
    pub path: String,
    pub size: u64,
    pub exists: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEstimate {
    pub files: Vec<ProjectEstimateFile>,
    pub total_bytes: u64,
    pub missing: Vec<String>,
    /// Present only for a transcode-class mode: sizes are then source-file
    /// sizes, NOT a transcode estimate (see module docs). Never silent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `invoke('project_estimate', { projectJsonPathOrValue, mode })` ->
/// `{ files: [{ path, size, exists }], totalBytes, missing }` — a stat-only
/// skeleton of Electron's estimate (which probes media, plans copy vs
/// transcode per item and estimates preset output sizes). Nothing is written.
#[tauri::command]
pub async fn project_estimate(
    project_json_path_or_value: String,
    mode: String,
) -> Result<ProjectEstimate, String> {
    let classification = classify_mode(&mode)?;
    let (_text, value) = load_project(&project_json_path_or_value)?;
    let mut files = Vec::new();
    let mut missing = Vec::new();
    let mut total_bytes: u64 = 0;
    for path in collect_media_paths(&value) {
        let (size, exists) = stat_file(&path);
        if exists {
            total_bytes += size;
        } else {
            missing.push(path.clone());
        }
        files.push(ProjectEstimateFile { path, size, exists });
    }
    let note = match classification {
        ProjectMode::Copy => None,
        other => Some(format!(
            "{} mode: sizes are source-file sizes, not a transcode/proxy/trim estimate",
            other.as_str()
        )),
    };
    Ok(ProjectEstimate {
        files,
        total_bytes,
        missing,
        note,
    })
}

// ---------------------------------------------------------------------------
// project_start / project_cancel
// ---------------------------------------------------------------------------

/// Running-job cancel flags, keyed by job id. Process-global (no Tauri
/// managed state to wire in `lib.rs`); removed when a job finishes.
fn job_flags() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static FLAGS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    FLAGS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_flags() -> std::sync::MutexGuard<'static, HashMap<String, Arc<AtomicBool>>> {
    job_flags().lock().unwrap_or_else(|err| err.into_inner())
}

fn register_job(job_id: &str) -> Result<Arc<AtomicBool>, String> {
    let flag = Arc::new(AtomicBool::new(false));
    let mut flags = lock_flags();
    if flags.contains_key(job_id) {
        return Err(format!("project job '{job_id}' is already running"));
    }
    flags.insert(job_id.to_string(), flag.clone());
    Ok(flag)
}

fn unregister_job(job_id: &str) {
    lock_flags().remove(job_id);
    lock_children().remove(job_id);
}

/// Running ffmpeg children, keyed by job id: one `Mutex<Option<Child>>`
/// slot per job (the `ingest.rs` `JobControl` pattern, kept separate from
/// the cancel-flag map so copy mode needs no child). The ffmpeg poll loop
/// registers its `Child` here and brief-locks it only for `try_wait`;
/// `project_cancel` brief-locks the same slot to `kill()` it, so neither
/// side ever waits on the child while holding the lock.
fn job_children() -> &'static Mutex<HashMap<String, Arc<Mutex<Option<Child>>>>> {
    static CHILDREN: OnceLock<Mutex<HashMap<String, Arc<Mutex<Option<Child>>>>>> = OnceLock::new();
    CHILDREN.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_children() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Mutex<Option<Child>>>>> {
    job_children().lock().unwrap_or_else(|err| err.into_inner())
}

fn child_slot(job_id: &str) -> Arc<Mutex<Option<Child>>> {
    lock_children()
        .entry(job_id.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(None)))
        .clone()
}

fn lock_child_slot(
    slot: &Arc<Mutex<Option<Child>>>,
) -> std::sync::MutexGuard<'_, Option<Child>> {
    slot.lock().unwrap_or_else(|err| err.into_inner())
}

/// Stores `child` in the job's slot, killing any stale predecessor first
/// (the sequential per-file loop clears the slot after every run, so a
/// live predecessor here would be a leaked encode — never orphan it).
fn store_child(slot: &Arc<Mutex<Option<Child>>>, child: Child) {
    let mut guard = lock_child_slot(slot);
    if let Some(mut stale) = guard.take() {
        let _ = stale.kill();
        let _ = stale.wait();
    }
    *guard = Some(child);
}

/// Kills the job's currently running ffmpeg child, if any. No-op when the
/// job is copying (or between files). Already-exited children are left
/// for the poll loop's `try_wait` to reap.
fn kill_current_child(job_id: &str) {
    let slot = match lock_children().get(job_id) {
        Some(slot) => slot.clone(),
        None => return,
    };
    let mut guard = lock_child_slot(&slot);
    if let Some(child) = guard.as_mut() {
        match child.try_wait() {
            Ok(Some(_)) => {}
            _ => {
                let _ = child.kill();
            }
        }
    }
}

/// `invoke('project_cancel', { jobId })` -> whether a running job was
/// signalled. The copy loop checks the flag between files and between
/// 1 MiB chunks; the ffmpeg loop polls it, and the running child (in the
/// job's `Mutex<Option<Child>>` slot) is killed here immediately — then
/// aborts with the `cancelled` progress phase.
#[tauri::command]
pub fn project_cancel(job_id: String) -> bool {
    let signalled = match lock_flags().get(&job_id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    };
    if signalled {
        kill_current_child(&job_id);
    }
    signalled
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProgress {
    pub job_id: String,
    /// Electron phases: "scanning" | "running" | "finalizing" | "done" |
    /// "error" | "cancelled".
    pub phase: String,
    /// 0..1 of the whole job.
    pub fraction: f64,
    pub label: String,
    pub item_index: usize,
    pub item_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn emit_progress(
    app: &tauri::AppHandle,
    job_id: &str,
    phase: &str,
    fraction: f64,
    label: &str,
    item_index: usize,
    item_count: usize,
    current_path: Option<String>,
    dest_dir: Option<String>,
    project_path: Option<String>,
    error: Option<String>,
) {
    let payload = ProjectProgress {
        job_id: job_id.to_string(),
        phase: phase.to_string(),
        fraction: fraction.clamp(0.0, 1.0),
        label: label.to_string(),
        item_index,
        item_count,
        current_path,
        dest_dir,
        project_path,
        error,
    };
    // Event name mirrors the task contract: `project://<jobId>/progress`.
    // Emit failures (no listener yet) must not fail the copy job.
    let _ = app.emit(&format!("project://{job_id}/progress"), payload);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStartResult {
    pub job_id: String,
    pub dest_dir: String,
    pub project_path: String,
    /// Files produced in `Media/` — copied in copy mode, transcoded /
    /// proxied / trimmed (or copy-fallback) outputs in the ffmpeg modes.
    pub files_copied: usize,
    /// Bytes written to those outputs (source bytes in copy mode,
    /// output-file sizes after an ffmpeg run).
    pub bytes_copied: u64,
    pub missing: Vec<String>,
    /// Per-file mode decisions that are not the mode's headline behaviour
    /// (e.g. a non-video file copied unchanged in proxy mode, a whole-file
    /// transcode in trim mode). Omitted from the JSON when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `invoke('project_start', { jobId, projectPath, targetDir, mode })`.
///
/// All modes run to completion inside this call: Tauri executes `async`
/// commands off the main thread, so `project_cancel` can still be invoked
/// while files copy/encode. `trim`/`consolidate` reject up front (before
/// `targetDir` is created) when the project has no per-clip trim ranges
/// for the collected media — no silent whole-file degrade (see module
/// docs). `projectPath` accepts a `.oreel`/JSON file path or the raw
/// project JSON string, exactly like `project_estimate`.
#[tauri::command]
pub async fn project_start(
    app: tauri::AppHandle,
    job_id: String,
    project_path: String,
    target_dir: String,
    mode: String,
) -> Result<ProjectStartResult, String> {
    let classification = classify_mode(&mode)?;
    if job_id.trim().is_empty() {
        return Err("jobId must not be empty".to_string());
    }
    if target_dir.trim().is_empty() {
        return Err("targetDir must not be empty".to_string());
    }
    let flag = register_job(&job_id)?;
    emit_progress(
        &app,
        &job_id,
        "scanning",
        0.0,
        "Reading the media",
        0,
        0,
        None,
        Some(target_dir.clone()),
        None,
        None,
    );
    let result = match classification {
        ProjectMode::Copy => run_project_copy(&app, &flag, &job_id, &project_path, &target_dir),
        other => run_project_ffmpeg(
            &app,
            &flag,
            &job_id,
            &project_path,
            &target_dir,
            other,
        ),
    };
    unregister_job(&job_id);
    match &result {
        Ok(done) => emit_progress(
            &app,
            &job_id,
            "done",
            1.0,
            "Done",
            done.files_copied + done.missing.len(),
            done.files_copied + done.missing.len(),
            None,
            Some(done.dest_dir.clone()),
            Some(done.project_path.clone()),
            None,
        ),
        Err(message) if message == CANCELLED_MESSAGE => emit_progress(
            &app,
            &job_id,
            "cancelled",
            0.0,
            "Cancelled",
            0,
            0,
            None,
            Some(target_dir.clone()),
            None,
            None,
        ),
        Err(message) => emit_progress(
            &app,
            &job_id,
            "error",
            0.0,
            "Failed",
            0,
            0,
            None,
            Some(target_dir.clone()),
            None,
            Some(message.clone()),
        ),
    }
    result
}

/// The copy-mode body of `project_start`. Errors propagate to the caller,
/// which emits the terminal (`done`/`error`/`cancelled`) progress event.
fn run_project_copy(
    app: &tauri::AppHandle,
    cancelled: &AtomicBool,
    job_id: &str,
    project_path: &str,
    target_dir: &str,
) -> Result<ProjectStartResult, String> {
    let (text, value) = load_project(project_path)?;
    let sources = collect_media_paths(&value);
    let item_count = sources.len();

    let target = PathBuf::from(target_dir);
    let media_dir = target.join("Media");
    std::fs::create_dir_all(&media_dir)
        .map_err(|err| format!("cannot create {}: {err}", media_dir.display()))?;

    // Pre-stat for the progress denominator (existing sources only).
    let mut stats: Vec<(u64, bool)> = Vec::with_capacity(item_count);
    let mut total_bytes: u64 = 0;
    for source in &sources {
        let (size, exists) = stat_file(source);
        if exists {
            total_bytes += size;
        }
        stats.push((size, exists));
    }

    let mut taken: HashSet<String> = HashSet::new();
    let mut replacements: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut files_copied: usize = 0;
    let mut bytes_copied: u64 = 0;
    let mut completed_bytes: u64 = 0;

    for (index, source) in sources.iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(CANCELLED_MESSAGE.to_string());
        }
        let (_preflight_size, exists) = stats[index];
        if !exists {
            // Electron leaves offline items in place with a warning; the
            // skeleton skips the copy and keeps the original path text.
            missing.push(source.clone());
            emit_progress(
                app,
                job_id,
                "running",
                fraction_of(completed_bytes, total_bytes, index, item_count),
                &format!("missing: {source}"),
                index + 1,
                item_count,
                Some(source.clone()),
                Some(target_dir.to_string()),
                None,
                None,
            );
            continue;
        }

        let dest = unique_media_dest(&media_dir, source, &mut taken);
        let dest = match dest {
            Some(dest) => dest,
            None => {
                missing.push(source.clone());
                continue;
            }
        };

        emit_progress(
            app,
            job_id,
            "running",
            fraction_of(completed_bytes, total_bytes, index, item_count),
            source,
            index + 1,
            item_count,
            Some(source.clone()),
            Some(target_dir.to_string()),
            None,
            None,
        );

        let copied = copy_file_cancellable(
            app,
            cancelled,
            job_id,
            source,
            &dest,
            target_dir,
            index + 1,
            item_count,
            completed_bytes,
            total_bytes,
        )?;
        bytes_copied += copied;
        completed_bytes += copied;
        files_copied += 1;
        replacements.push((source.clone(), dest.display().to_string()));
        emit_progress(
            app,
            job_id,
            "running",
            fraction_of(completed_bytes, total_bytes, index, item_count),
            source,
            index + 1,
            item_count,
            Some(source.clone()),
            Some(target_dir.to_string()),
            None,
            None,
        );
    }

    write_rewritten_project(
        app,
        cancelled,
        job_id,
        text,
        &value,
        &target,
        target_dir,
        replacements,
        files_copied,
        bytes_copied,
        missing,
        Vec::new(),
        item_count,
    )
}

/// Shared tail of every `project_start` mode: cancel check, `finalizing`
/// progress, rewrite each produced file's source path in the JSON *text*
/// (deliberately simple vs Electron's structured `applyPlan`) via
/// [`rewrite_project_paths`]: only a whole quoted JSON string token equal
/// to the old path is replaced, so the path inside a longer sibling path
/// (`…\a.mp4.bak`), a derived path (`…\a.mp4.proxy.mp4`), or a free-text
/// value is left untouched. Writes `<name>.oreel` via `.oreel.part` +
/// rename. (`notes` is empty for copy mode — copy needs no fallbacks.)
#[allow(clippy::too_many_arguments)]
fn write_rewritten_project(
    app: &tauri::AppHandle,
    cancelled: &AtomicBool,
    job_id: &str,
    text: String,
    value: &Value,
    target: &Path,
    target_dir: &str,
    replacements: Vec<(String, String)>,
    files_copied: usize,
    bytes_copied: u64,
    missing: Vec<String>,
    notes: Vec<String>,
    item_count: usize,
) -> Result<ProjectStartResult, String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    emit_progress(
        app,
        job_id,
        "finalizing",
        0.98,
        "Writing the project",
        item_count,
        item_count,
        None,
        Some(target_dir.to_string()),
        None,
        None,
    );

    let rewritten = rewrite_project_paths(&text, &replacements);

    let stem = sanitize_file_stem(project_root(value).get("name").and_then(Value::as_str));
    let project_out = target.join(format!("{stem}.oreel"));
    let part_out = PathBuf::from(format!("{}.part", project_out.display()));
    std::fs::write(&part_out, &rewritten)
        .map_err(|err| format!("cannot write {}: {err}", part_out.display()))?;
    if let Err(err) = std::fs::rename(&part_out, &project_out) {
        let _ = std::fs::remove_file(&part_out);
        return Err(format!("cannot write {}: {err}", project_out.display()));
    }

    Ok(ProjectStartResult {
        job_id: job_id.to_string(),
        dest_dir: target.display().to_string(),
        project_path: project_out.display().to_string(),
        files_copied,
        bytes_copied,
        missing,
        notes,
    })
}

fn fraction_of(done_bytes: u64, total_bytes: u64, index: usize, item_count: usize) -> f64 {
    if total_bytes > 0 {
        (done_bytes as f64 / total_bytes as f64).clamp(0.0, 0.99)
    } else if item_count > 0 {
        (index as f64 / item_count as f64).clamp(0.0, 0.99)
    } else {
        0.0
    }
}

/// `Media/<basename>` for a source, de-collided with `_2`, `_3`, … suffixes
/// (simplified `uniqueRel` from core's plan.ts). `None` only when the source
/// path has no usable file name.
fn unique_media_dest(
    media_dir: &Path,
    source: &str,
    taken: &mut HashSet<String>,
) -> Option<PathBuf> {
    unique_media_dest_with_ext(media_dir, source, taken, None)
}

/// Same as [`unique_media_dest`], but the output extension is replaced
/// (`Some("mp4")` -> `Media/<stem>.mp4`, collisions `<stem>_2.mp4`, …) —
/// used by the ffmpeg modes whose outputs change container.
fn unique_media_dest_with_ext(
    media_dir: &Path,
    source: &str,
    taken: &mut HashSet<String>,
    new_ext: Option<&str>,
) -> Option<PathBuf> {
    let source_path = Path::new(source);
    let base = source_path.file_name()?.to_str()?.to_string();
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("media")
        .to_string();
    let ext = match new_ext {
        Some(new_ext) => format!(".{new_ext}"),
        None => source_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default(),
    };
    let mut n: usize = 0;
    loop {
        let name = if n == 0 {
            if new_ext.is_none() {
                base.clone()
            } else {
                format!("{stem}{ext}")
            }
        } else {
            format!("{stem}_{}{ext}", n + 1)
        };
        // Windows filesystems are case-insensitive; compare lowercased.
        if taken.insert(name.to_ascii_lowercase()) {
            return Some(media_dir.join(name));
        }
        n += 1;
    }
}

/// Rewrites produced files' source paths in the project JSON *text* by
/// exact-token replacement (T471): a replacement fires only where a whole
/// quoted JSON string (`"<json-escaped old path>"`, e.g.
/// `"C:\\media\\a.mp4"` as written by JSON.stringify/serde) appears. The
/// former raw `str::replace` of the bare path also fired inside longer
/// values that merely contained the path as a substring — a sibling file
/// `C:\media\a.mp4.bak`, a derived proxy/preview path
/// `C:\media\a.mp4.proxy.mp4` (not itself produced here), or free text
/// mentioning the path — silently repointing/corrupting those values, and
/// a short relative path (`a.mp4`) rewrote every mention of the filename.
///
/// Single left-to-right pass over the *original* text: inserted text is
/// never rescanned, so a destination that coincides with another entry's
/// source cannot cascade. Tokens are tried longest-first (quoted tokens
/// cannot partially overlap, so this only pins down priority). Everything
/// outside a matched token — formatting, key order, numbers, and paths
/// stored with non-canonical escapes — is preserved byte-for-byte.
fn rewrite_project_paths(text: &str, replacements: &[(String, String)]) -> String {
    let mut tokens: Vec<(String, String)> = Vec::with_capacity(replacements.len());
    for (old_path, new_path) in replacements {
        if old_path.is_empty() {
            continue;
        }
        tokens.push((
            format!("\"{}\"", json_escaped_inner(old_path)),
            format!("\"{}\"", json_escaped_inner(new_path)),
        ));
    }
    if tokens.is_empty() {
        return text.to_string();
    }
    tokens.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('"') {
            let matched = tokens
                .iter()
                .find(|(old_token, _)| rest.starts_with(old_token.as_str()))
                .map(|(old_token, new_token)| (old_token.len(), new_token.clone()));
            match matched {
                Some((len, new_token)) => {
                    out.push_str(&new_token);
                    rest = &rest[len..];
                }
                // Not a path token: copy the quote (a 1-byte boundary)
                // and rescan from the next character.
                None => {
                    out.push('"');
                    rest = stripped;
                }
            }
            continue;
        }
        // Copy verbatim up to the next candidate token start. `"` is
        // ASCII, so its byte index is always a char boundary.
        let upto = rest.find('"').unwrap_or(rest.len());
        out.push_str(&rest[..upto]);
        rest = &rest[upto..];
    }
    out
}

/// The inside of a JSON string literal for `path` (quotes stripped), e.g.
/// `C:\media\a.mp4` -> `C:\\media\\a.mp4` as it appears in saved JSON text.
fn json_escaped_inner(path: &str) -> String {
    let quoted = serde_json::to_string(path).unwrap_or_else(|_| path.to_string());
    quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(&quoted)
        .to_string()
}

/// Electron `uniqueDir` name sanitising (invalid filename chars -> `_`),
/// also used for the `.oreel` file stem (`${name}.oreel` in runner.ts).
fn sanitize_file_stem(name: Option<&str>) -> String {
    let cleaned: String = name
        .unwrap_or("")
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' ) || (c as u32) < 0x20 {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "Project".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Chunked copy to `<dest>.part`, renamed over `dest` when whole — the
/// skeleton analogue of Electron's `copyFileWithProgress` (source is only
/// read; the `.part` is removed on error/cancel). Checks the cancel flag
/// between chunks and emits byte-weighted `running` progress.
/// Returns the number of bytes copied.
#[allow(clippy::too_many_arguments)]
fn copy_file_cancellable(
    app: &tauri::AppHandle,
    cancelled: &AtomicBool,
    job_id: &str,
    source: &str,
    dest: &Path,
    target_dir: &str,
    item_index: usize,
    item_count: usize,
    completed_bytes: u64,
    total_bytes: u64,
) -> Result<u64, String> {
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let mut reader =
        File::open(source).map_err(|err| format!("cannot read {source}: {err}"))?;
    let mut writer = File::create(&part)
        .map_err(|err| format!("cannot write {}: {err}", part.display()))?;
    let mut buffer = [0u8; 1024 * 1024];
    let mut copied: u64 = 0;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            drop(writer);
            drop(reader);
            let _ = std::fs::remove_file(&part);
            return Err(CANCELLED_MESSAGE.to_string());
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|err| format!("cannot read {source}: {err}"))?;
        if read == 0 {
            break;
        }
        if let Err(err) = writer.write_all(&buffer[..read]) {
            drop(writer);
            drop(reader);
            let _ = std::fs::remove_file(&part);
            return Err(format!("cannot write {}: {err}", part.display()));
        }
        copied += read as u64;
        let fraction = if total_bytes > 0 {
            ((completed_bytes + copied) as f64 / total_bytes as f64).clamp(0.0, 0.99)
        } else {
            fraction_of(completed_bytes, total_bytes, item_index, item_count)
        };
        emit_progress(
            app,
            job_id,
            "running",
            fraction,
            source,
            item_index,
            item_count,
            Some(source.to_string()),
            Some(target_dir.to_string()),
            None,
            None,
        );
    }
    drop(writer);
    drop(reader);
    if let Err(err) = std::fs::rename(&part, dest) {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "cannot move {} into place at {}: {err}",
            part.display(),
            dest.display()
        ));
    }
    Ok(copied)
}

// ---------------------------------------------------------------------------
// ffmpeg modes: transcode / proxy / trim (T96)
// ---------------------------------------------------------------------------

/// Media kind of one structured source — from the media-library item's
/// `type` (`"video" | "audio" | "image"`, MediaItem in `types/project.ts`)
/// when present, else from the file extension.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourceKind {
    Video,
    Audio,
    Image,
    Unknown,
}

fn kind_from_extension(path: &str) -> SourceKind {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "ts" | "mts" | "m2ts" | "wmv"
        | "flv" | "mxf" | "3gp" | "mpg" | "mpeg" => SourceKind::Video,
        "mp3" | "wav" | "aac" | "flac" | "ogg" | "oga" | "m4a" | "aiff" | "aif" | "opus"
        | "wma" => SourceKind::Audio,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg" | "heic"
        | "heif" | "avif" | "dng" | "cr2" | "nef" | "arw" => SourceKind::Image,
        _ => SourceKind::Unknown,
    }
}

/// One media-library file for the ffmpeg modes: its item id (for trim
/// ranges), on-disk path (`nativeSource.path || sourceFile.path`, exactly
/// Electron's `pathOfItem`), kind, and `metadata.duration` (progress
/// denominator only; 0 = unknown).
struct MediaSourceEntry {
    media_id: Option<String>,
    path: String,
    kind: SourceKind,
    duration: f64,
}

fn collect_structured_sources(value: &Value) -> Vec<MediaSourceEntry> {
    let root = project_root(value);
    let mut out: Vec<MediaSourceEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(items) = root
        .get("mediaLibrary")
        .and_then(|library| library.get("items"))
        .and_then(Value::as_array)
    {
        for item in items {
            // A subclip is a window onto its parent's file: no file of its
            // own (Electron's scan skips subclips the same way).
            if item
                .get("subclip")
                .map(|subclip| subclip.is_object())
                .unwrap_or(false)
            {
                continue;
            }
            let path = item
                .get("nativeSource")
                .and_then(|native| native.get("path"))
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .or_else(|| {
                    item.get("sourceFile")
                        .and_then(|source| source.get("path"))
                        .and_then(Value::as_str)
                        .filter(|path| !path.is_empty())
                });
            let Some(path) = path else { continue };
            if !seen.insert(path.to_string()) {
                continue;
            }
            let kind = match item.get("type").and_then(Value::as_str) {
                Some("video") => SourceKind::Video,
                Some("audio") => SourceKind::Audio,
                Some("image") => SourceKind::Image,
                _ => kind_from_extension(path),
            };
            let duration = item
                .get("metadata")
                .and_then(|metadata| metadata.get("duration"))
                .and_then(Value::as_f64)
                .filter(|duration| *duration > 0.0)
                .unwrap_or(0.0);
            out.push(MediaSourceEntry {
                media_id: item.get("id").and_then(Value::as_str).map(str::to_string),
                path: path.to_string(),
                kind,
                duration,
            });
        }
    }
    if out.is_empty() {
        // No (usable) media library: fall back to the copy-mode path walk
        // so bare/synthetic projects still transcode by extension kind.
        out = collect_media_paths(value)
            .into_iter()
            .map(|path| MediaSourceEntry {
                kind: kind_from_extension(&path),
                path,
                media_id: None,
                duration: 0.0,
            })
            .collect();
    }
    out
}

/// One used source range, seconds in the *source file* (`Clip.inPoint` /
/// `Clip.outPoint` in `types/timeline.ts`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct TrimRange {
    start: f64,
    end: f64,
}

impl TrimRange {
    fn duration(self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

/// Per-source-file trim ranges keyed by source path, from every clip object
/// in the project: string `mediaId` + numeric `inPoint`/`outPoint` (found
/// in `timeline.tracks[].clips[]` and `sequences[].timeline.tracks[].clips[]`
/// — the ranges Electron's `collectMediaUsage` in `usage.ts` pushes per
/// clip). A clip of a subclip item resolves to the subclip's parent item
/// (usage.ts `baseId`), subclip window objects themselves carry no
/// `mediaId` and are not ranges. Overlapping/touching ranges merge;
/// identical ranges from the active timeline + its stored sequence copy
/// de-duplicate through the merge.
fn collect_trim_ranges(
    value: &Value,
    entries: &[MediaSourceEntry],
) -> HashMap<String, Vec<TrimRange>> {
    let root = project_root(value);
    let mut base_by_id: HashMap<String, String> = HashMap::new();
    if let Some(items) = root
        .get("mediaLibrary")
        .and_then(|library| library.get("items"))
        .and_then(Value::as_array)
    {
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let base = item
                .get("subclip")
                .and_then(|subclip| subclip.get("parentId"))
                .and_then(Value::as_str)
                .filter(|parent| !parent.is_empty())
                .unwrap_or(id);
            base_by_id.insert(id.to_string(), base.to_string());
        }
    }

    fn walk_trim(
        value: &Value,
        base_by_id: &HashMap<String, String>,
        out: &mut HashMap<String, Vec<TrimRange>>,
        depth: usize,
    ) {
        if depth > 128 {
            return;
        }
        match value {
            Value::Object(map) => {
                let media_id = map.get("mediaId").and_then(Value::as_str);
                let in_point = map.get("inPoint").and_then(Value::as_f64);
                let out_point = map.get("outPoint").and_then(Value::as_f64);
                if let (Some(media_id), Some(start), Some(end)) = (media_id, in_point, out_point)
                {
                    if start >= 0.0 && end > start {
                        let base = base_by_id
                            .get(media_id)
                            .map(String::as_str)
                            .unwrap_or(media_id);
                        out.entry(base.to_string())
                            .or_default()
                            .push(TrimRange { start, end });
                    }
                }
                for child in map.values() {
                    walk_trim(child, base_by_id, out, depth + 1);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk_trim(item, base_by_id, out, depth + 1);
                }
            }
            _ => {}
        }
    }

    let mut by_base: HashMap<String, Vec<TrimRange>> = HashMap::new();
    walk_trim(root, &base_by_id, &mut by_base, 0);

    let mut by_path: HashMap<String, Vec<TrimRange>> = HashMap::new();
    for entry in entries {
        let Some(media_id) = &entry.media_id else {
            continue;
        };
        let base = base_by_id.get(media_id).unwrap_or(media_id);
        let Some(raw) = by_base.get(base) else {
            continue;
        };
        let mut ranges = raw.clone();
        ranges.sort_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut merged: Vec<TrimRange> = Vec::with_capacity(ranges.len());
        for range in ranges {
            match merged.last_mut() {
                Some(last) if range.start <= last.end => {
                    if range.end > last.end {
                        last.end = range.end;
                    }
                }
                _ => merged.push(range),
            }
        }
        if !merged.is_empty() {
            by_path.insert(entry.path.clone(), merged);
        }
    }
    by_path
}

/// The single `-ss`/`-t` span for a file's merged ranges: first start to
/// last end. The second element is the merged-range count (>1 = disjoint
/// ranges joined into one span, reported in the result notes).
fn trim_span(ranges: &[TrimRange]) -> Option<(TrimRange, usize)> {
    let last = ranges.last()?;
    Some((
        TrimRange {
            start: ranges[0].start,
            end: last.end,
        },
        ranges.len(),
    ))
}

fn fmt_seconds(value: f64) -> String {
    format!("{:.6}", value.max(0.0))
}

/// `["-y", "-hide_banner", "-nostdin", "-loglevel", "error"]` plus the
/// input-seek pair for a trim (`-ss`/`-t` before `-i`, as Electron's
/// `buildConsolidateArgs` does per segment).
fn ffmpeg_base_args(range: Option<TrimRange>) -> Vec<String> {
    let mut args: Vec<String> = ["-y", "-hide_banner", "-nostdin", "-loglevel", "error"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    if let Some(range) = range {
        args.push("-ss".to_string());
        args.push(fmt_seconds(range.start));
        args.push("-t".to_string());
        args.push(fmt_seconds(range.duration()));
    }
    args
}

fn push_args(args: &mut Vec<String>, rest: &[&str]) {
    args.extend(rest.iter().map(|arg| arg.to_string()));
}

/// Transcode (and trim re-encode) video args: mirroring Electron's
/// `presetCodecArgs("h264")` (`libx264 -preset medium`, `yuv420p`,
/// `+faststart`, `aac 256k`, mp4) at the T96 crf 18 (Electron: crf 14).
/// `-progress pipe:1 -nostats` trails the output like Electron's builders.
fn transcode_video_args(src: &str, out: &str, range: Option<TrimRange>) -> Vec<String> {
    let mut args = ffmpeg_base_args(range);
    push_args(
        &mut args,
        &[
            "-i", src, "-map", "0:v:0", "-map", "0:a?", "-c:v", "libx264", "-preset",
            "medium", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-c:a",
            "aac", "-b:a", "256k", "-f", "mp4", out, "-progress", "pipe:1", "-nostats",
        ],
    );
    args
}

/// Audio-only transcode args: Electron's `audioOnly` branch
/// (`-c:a pcm_s16le`, WAV, first audio stream only).
fn transcode_audio_args(src: &str, out: &str, range: Option<TrimRange>) -> Vec<String> {
    let mut args = ffmpeg_base_args(range);
    push_args(
        &mut args,
        &[
            "-i", src, "-map", "0:a:0", "-c:a", "pcm_s16le", "-f", "wav", out, "-progress",
            "pipe:1", "-nostats",
        ],
    );
    args
}

/// Proxy args (T96): scale to 960 wide (even height for yuv420p),
/// `libx264 -preset veryfast -crf 28` (Electron proxy preset, T96 crf),
/// no audio (`-an`), mp4.
fn proxy_video_args(src: &str, out: &str) -> Vec<String> {
    let mut args = ffmpeg_base_args(None);
    push_args(
        &mut args,
        &[
            "-i", src, "-map", "0:v:0", "-vf", "scale=960:-2", "-c:v", "libx264", "-preset",
            "veryfast", "-crf", "28", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-an",
            "-f", "mp4", out, "-progress", "pipe:1", "-nostats",
        ],
    );
    args
}

/// `out_time_us=<microseconds>` / `out_time_ms=<microseconds>` progress
/// line -> seconds (both keys are microseconds in ffmpeg; Electron's
/// `parseProgressSeconds` reads them identically).
fn parse_progress_seconds_from_line(line: &str) -> Option<f64> {
    let rest = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?;
    let micros: i64 = rest.trim().parse().ok()?;
    if micros < 0 {
        None
    } else {
        Some(micros as f64 / 1_000_000.0)
    }
}

/// Runs one ffmpeg encode to completion:
/// - spawns with piped stdout (`-progress`) + stderr, draining both on
///   threads (stderr kept as a 4096-char tail for the error message,
///   like Electron's `runFfmpeg`);
/// - registers the `Child` in the job's `Mutex<Option<Child>>` slot so
///   `project_cancel` can kill it immediately;
/// - polls `try_wait` (brief slot locks only) and the cancel flag —
///   on cancel it also kills via the slot, then reports
///   [`CANCELLED_MESSAGE`] once the child has exited;
/// - calls `on_progress` with the within-file fraction (0..1, from
///   `out_time_*` / `duration_hint`) whenever it advances.
///
/// The caller owns the output `.part` file (removal on error/cancel).
fn run_ffmpeg_cancellable<F: Fn(f64)>(
    ffmpeg: &Path,
    args: &[String],
    cancelled: &AtomicBool,
    slot: &Arc<Mutex<Option<Child>>>,
    duration_hint: f64,
    on_progress: F,
) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn ffmpeg ({}): {err}", ffmpeg.display()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    store_child(slot, child);

    // Stderr drain: 4096-char tail for the failure message.
    let tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let stderr_reader = stderr.map(|stream| {
        let tail = tail.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let text = String::from_utf8_lossy(&buffer[..read]);
                        let mut guard = tail.lock().unwrap_or_else(|err| err.into_inner());
                        guard.push_str(&text);
                        if guard.len() > 4096 {
                            let mut start = guard.len() - 4096;
                            while !guard.is_char_boundary(start) {
                                start += 1;
                            }
                            guard.drain(..start);
                        }
                    }
                }
            }
        })
    });

    // Progress drain: latest out_time in seconds.
    let latest_seconds: Arc<Mutex<f64>> = Arc::new(Mutex::new(0.0));
    let progress_reader = stdout.map(|stream| {
        let latest_seconds = latest_seconds.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Some(seconds) = parse_progress_seconds_from_line(&line) {
                            let mut guard =
                                latest_seconds.lock().unwrap_or_else(|err| err.into_inner());
                            if seconds > *guard {
                                *guard = seconds;
                            }
                        }
                    }
                }
            }
        })
    });

    let mut last_emitted = -1.0f64;
    let status_code: Option<i32> = loop {
        if cancelled.load(Ordering::Relaxed) {
            // `project_cancel` usually wins this race and kills first;
            // killing again (or on an already-exited child) is harmless.
            let mut guard = lock_child_slot(slot);
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
        if duration_hint > 0.0 {
            let seconds = *latest_seconds.lock().unwrap_or_else(|err| err.into_inner());
            if seconds > last_emitted {
                last_emitted = seconds;
                on_progress((seconds / duration_hint).clamp(0.0, 0.99));
            }
        }
        let polled = {
            let mut guard = lock_child_slot(slot);
            match guard.as_mut() {
                Some(child) => child.try_wait(),
                None => Ok(None),
            }
        };
        match polled {
            Ok(Some(status)) => break status.code(),
            Ok(None) => thread::sleep(Duration::from_millis(80)),
            Err(err) => {
                let _ = lock_child_slot(slot).take();
                if let Some(reader) = stderr_reader {
                    let _ = reader.join();
                }
                if let Some(reader) = progress_reader {
                    let _ = reader.join();
                }
                return Err(format!("failed to wait for ffmpeg ({}): {err}", ffmpeg.display()));
            }
        }
    };

    // Reaped by try_wait above; drop the slot entry and join the drains
    // (both pipes reach EOF once the child is gone).
    let _ = lock_child_slot(slot).take();
    if let Some(reader) = stderr_reader {
        let _ = reader.join();
    }
    if let Some(reader) = progress_reader {
        let _ = reader.join();
    }

    if cancelled.load(Ordering::Relaxed) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    match status_code {
        Some(0) => Ok(()),
        Some(code) => {
            let tail_text = tail.lock().unwrap_or_else(|err| err.into_inner()).clone();
            let mut lines: Vec<&str> = tail_text.trim().lines().collect();
            if lines.len() > 2 {
                lines.drain(..lines.len() - 2);
            }
            Err(format!(
                "ffmpeg exited with code {code}: {}",
                lines.join(" ")
            ))
        }
        None => Err(format!(
            "ffmpeg was killed by a signal: {}",
            tail.lock().unwrap_or_else(|err| err.into_inner()).trim()
        )),
    }
}

/// Overall job fraction for the item-count-weighted ffmpeg modes:
/// `((index + within) / count) * 0.97`, clamped like copy mode.
fn item_fraction(index: usize, within: f64, item_count: usize) -> f64 {
    if item_count == 0 {
        return 0.0;
    }
    ((index as f64 + within.clamp(0.0, 1.0)) / item_count as f64 * 0.97).clamp(0.0, 0.99)
}

/// The ffmpeg-mode body of `project_start` (transcode / proxy / trim).
/// Trim's no-ranges `Err` fires before `Media/` is created. Per file:
/// cancel check, missing-skip (same as copy), ffmpeg to `<dest>.part` +
/// rename (or a noted copy fallback), then the shared textual rewrite.
fn run_project_ffmpeg(
    app: &tauri::AppHandle,
    cancelled: &AtomicBool,
    job_id: &str,
    project_path: &str,
    target_dir: &str,
    mode: ProjectMode,
) -> Result<ProjectStartResult, String> {
    let (text, value) = load_project(project_path)?;
    let entries = collect_structured_sources(&value);
    let item_count = entries.len();

    let trim_ranges = if mode == ProjectMode::Trim {
        collect_trim_ranges(&value, &entries)
    } else {
        HashMap::new()
    };
    if mode == ProjectMode::Trim && trim_ranges.is_empty() {
        return Err(format!(
            "trim mode requires per-clip trim ranges in the project JSON (clips with mediaId and inPoint/outPoint, e.g. timeline.tracks[].clips[]); \
             none were found for the {item_count} collected media file(s) — nothing was written"
        ));
    }

    let ffmpeg = resolve_ffmpeg(app);
    let target = PathBuf::from(target_dir);
    let media_dir = target.join("Media");
    std::fs::create_dir_all(&media_dir)
        .map_err(|err| format!("cannot create {}: {err}", media_dir.display()))?;

    let slot = child_slot(job_id);
    let mut taken: HashSet<String> = HashSet::new();
    let mut replacements: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut files_copied: usize = 0;
    let mut bytes_copied: u64 = 0;

    for (index, entry) in entries.iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(CANCELLED_MESSAGE.to_string());
        }
        let source = entry.path.as_str();
        let (_size, exists) = stat_file(source);
        if !exists {
            missing.push(source.to_string());
            emit_progress(
                app,
                job_id,
                "running",
                item_fraction(index, 0.0, item_count),
                &format!("missing: {source}"),
                index + 1,
                item_count,
                Some(source.to_string()),
                Some(target_dir.to_string()),
                None,
                None,
            );
            continue;
        }

        // Trim span for this file (trim mode only; pre-validated above
        // that at least one file has ranges — files without one encode
        // whole below and are noted).
        let span = if mode == ProjectMode::Trim {
            trim_ranges
                .get(source)
                .and_then(|ranges| trim_span(ranges))
        } else {
            None
        };

        // (encode?, output extension, per-file note, duration hint)
        let (use_ffmpeg, out_ext, note, duration_hint): (
            bool,
            Option<&'static str>,
            Option<String>,
            f64,
        ) = match mode {
            ProjectMode::Transcode => match entry.kind {
                SourceKind::Video => (true, Some("mp4"), None, entry.duration),
                SourceKind::Audio => (true, Some("wav"), None, entry.duration),
                SourceKind::Image => (
                    false,
                    None,
                    Some(format!("{source}: image copied unchanged in transcode mode")),
                    0.0,
                ),
                SourceKind::Unknown => (
                    false,
                    None,
                    Some(format!(
                        "{source}: unknown media type copied unchanged in transcode mode"
                    )),
                    0.0,
                ),
            },
            ProjectMode::Proxy => match entry.kind {
                SourceKind::Video => (true, Some("mp4"), None, entry.duration),
                _ => (
                    false,
                    None,
                    Some(format!(
                        "{source}: non-video media copied unchanged in proxy mode"
                    )),
                    0.0,
                ),
            },
            ProjectMode::Trim => match entry.kind {
                SourceKind::Video | SourceKind::Audio => {
                    let ext = if entry.kind == SourceKind::Video {
                        "mp4"
                    } else {
                        "wav"
                    };
                    match span {
                        Some((range, merged_count)) => {
                            let note = if merged_count > 1 {
                                Some(format!(
                                    "{source}: {} disjoint used ranges joined as one trim span {:.3}..{:.3}s",
                                    merged_count,
                                    range.start,
                                    range.end
                                ))
                            } else {
                                None
                            };
                            (true, Some(ext), note, range.duration())
                        }
                        None => (
                            true,
                            Some(ext),
                            Some(format!(
                                "{source}: no clip range found, transcoded whole in trim mode"
                            )),
                            entry.duration,
                        ),
                    }
                }
                SourceKind::Image => (
                    false,
                    None,
                    Some(format!("{source}: image copied unchanged in trim mode")),
                    0.0,
                ),
                SourceKind::Unknown => (
                    false,
                    None,
                    Some(format!(
                        "{source}: unknown media type copied unchanged in trim mode"
                    )),
                    0.0,
                ),
            },
            ProjectMode::Copy => unreachable!("copy mode uses run_project_copy"),
        };
        if let Some(note) = note {
            notes.push(note);
        }

        let dest = match unique_media_dest_with_ext(&media_dir, source, &mut taken, out_ext) {
            Some(dest) => dest,
            None => {
                missing.push(source.to_string());
                continue;
            }
        };

        emit_progress(
            app,
            job_id,
            "running",
            item_fraction(index, 0.0, item_count),
            source,
            index + 1,
            item_count,
            Some(source.to_string()),
            Some(target_dir.to_string()),
            None,
            None,
        );

        if use_ffmpeg {
            let part = PathBuf::from(format!("{}.part", dest.display()));
            let part_str = part.display().to_string();
            let range = if mode == ProjectMode::Trim {
                span.map(|(range, _)| range)
            } else {
                None
            };
            let args = match mode {
                ProjectMode::Proxy => proxy_video_args(source, &part_str),
                _ if entry.kind == SourceKind::Audio => {
                    transcode_audio_args(source, &part_str, range)
                }
                _ => transcode_video_args(source, &part_str, range),
            };
            let encoded = run_ffmpeg_cancellable(
                &ffmpeg,
                &args,
                cancelled,
                &slot,
                duration_hint,
                |within| {
                    emit_progress(
                        app,
                        job_id,
                        "running",
                        item_fraction(index, within, item_count),
                        source,
                        index + 1,
                        item_count,
                        Some(source.to_string()),
                        Some(target_dir.to_string()),
                        None,
                        None,
                    );
                },
            );
            if let Err(err) = encoded {
                let _ = std::fs::remove_file(&part);
                return Err(err);
            }
            if let Err(err) = std::fs::rename(&part, &dest) {
                let _ = std::fs::remove_file(&part);
                return Err(format!(
                    "cannot move {} into place at {}: {err}",
                    part.display(),
                    dest.display()
                ));
            }
            bytes_copied += std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        } else {
            // Noted copy fallback (proxy non-video, transcode/trim image or
            // unknown kind): the same chunked, cancellable copy as copy mode.
            let copied = copy_file_cancellable(
                app,
                cancelled,
                job_id,
                source,
                &dest,
                target_dir,
                index + 1,
                item_count,
                0,
                0,
            )?;
            bytes_copied += copied;
        }
        files_copied += 1;
        replacements.push((source.to_string(), dest.display().to_string()));
        emit_progress(
            app,
            job_id,
            "running",
            item_fraction(index, 1.0, item_count),
            source,
            index + 1,
            item_count,
            Some(source.to_string()),
            Some(target_dir.to_string()),
            None,
            None,
        );
    }

    write_rewritten_project(
        app,
        cancelled,
        job_id,
        text,
        &value,
        &target,
        target_dir,
        replacements,
        files_copied,
        bytes_copied,
        missing,
        notes,
        item_count,
    )
}

// ---------------------------------------------------------------------------
// ffmpeg resolution (local helper — T4 `media.rs` pattern, spawned per file
// by the transcode/proxy/trim modes above)
// ---------------------------------------------------------------------------

/// Local copy of the T4 `media.rs` (`commands/media.rs`) ffmpeg resolution
/// order, per the task ("resolve_ffmpeg local helper like T4 pattern") so
/// this module does not depend on `media` being declared yet. The integrator
/// should deduplicate these into one shared helper at integration time.
/// Called once per `project_start` ffmpeg-mode job (the resolved path is
/// spawned per file by `run_ffmpeg_cancellable`).
fn resolve_ffmpeg(app: &tauri::AppHandle) -> PathBuf {
    // 1. Dev/test override, returned as-is (like Electron's).
    if let Ok(v) = std::env::var("OPENREEL_FFMPEG_PATH") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    let rel = electron_bin_rel();
    let mut candidates: Vec<PathBuf> = Vec::new();
    // 2. Packaged resources: `<resource_dir>/bin/<os>-<arch>/ffmpeg[.exe]`
    //    and `<resource_dir>/ffmpeg[.exe]` (tauri externalBin sidecar).
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(join_rel(&resource_dir.join("bin"), &rel));
        candidates.push(resource_dir.join(ffmpeg_bin_name()));
    }
    // 3. Sidecar next to the app binary (externalBin output location).
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()));
    if let Some(dir) = &exe_dir {
        candidates.push(dir.join(ffmpeg_bin_name()));
        candidates.push(join_rel(&dir.join("resources").join("bin"), &rel));
    }
    // 4. Dev tree: `<repo>/apps/desktop/resources/bin/<os>-<arch>/ffmpeg[.exe]`
    //    (Electron's unpackaged layout), relative to the manifest dir.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for root in [
        manifest.join("../..").join("desktop"),
        manifest.join("../../..").join("apps").join("desktop"),
    ] {
        candidates.push(join_rel(&root.join("resources").join("bin"), &rel));
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    // 5. Fall back to the sidecar name next to the exe (best broken-bundle
    //    error message), else the bare name for PATH lookup.
    match &exe_dir {
        Some(dir) => dir.join(ffmpeg_bin_name()),
        None => PathBuf::from(ffmpeg_bin_name()),
    }
}

fn ffmpeg_bin_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Electron `ffmpegRelativePath`: `win32-x64/ffmpeg.exe`, `darwin-arm64/ffmpeg`, …
fn electron_bin_rel() -> String {
    let os = match std::env::consts::OS {
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}/{}", ffmpeg_bin_name())
}

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |acc, part| acc.join(part))
}

// ---------------------------------------------------------------------------
// segment_export_start / segment_export_cancel (hidden worker window skeleton)
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentExportReady {
    pub session_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workers: Option<u32>,
}

/// Deterministic window label for a session (`segment-worker-<sessionId>`),
/// sanitised to characters Tauri accepts in labels. `segment_export_cancel`
/// recomputes the same label to find and close the window.
fn segment_window_label(session_id: &str) -> String {
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let safe = safe.trim_matches('-');
    if safe.is_empty() {
        "segment-worker-session".to_string()
    } else {
        format!("segment-worker-{safe}")
    }
}

/// `invoke('segment_export_start', { sessionId, jobId?, workers? })` ->
/// `{ sessionId, label, jobId?, workers? }`, emitting
/// `segment-export://<sessionId>/ready` once the window exists.
///
/// Skeleton only (Electron's `startSegmentExport`): creates ONE hidden
/// worker window. It does NOT spawn the per-worker video windows + audio
/// window, store session/segment state, or validate that segments tile the
/// export — `job_id`/`workers` are echoed (workers clamped to Electron's
/// 1..=8 range) and otherwise unused. It must stay an `async` command:
/// `WebviewWindowBuilder::new` deadlocks in a synchronous command on
/// Windows (per Tauri's own docs for that API).
///
/// Integration FB (see module docs): the URL is the specified skeleton
/// placeholder `index.html#/segment-worker`; the web worker route that
/// actually exists is `#/export-segment-worker/<sessionId>/<video|audio>`.
/// Phase C aligns the two before real segment rendering flows through here.
#[tauri::command]
pub async fn segment_export_start(
    app: tauri::AppHandle,
    session_id: String,
    job_id: Option<String>,
    workers: Option<u32>,
) -> Result<SegmentExportReady, String> {
    if session_id.trim().is_empty() {
        return Err("sessionId must not be empty".to_string());
    }
    let label = segment_window_label(&session_id);
    if app.get_webview_window(&label).is_some() {
        return Err(format!(
            "segment worker window '{label}' already exists for session '{session_id}'"
        ));
    }
    let workers = workers.map(|w| w.clamp(1, 8));
    // Dropping this handle at the end of the command does NOT close the
    // window; `segment_export_cancel` closes it by label.
    let _window = WebviewWindowBuilder::new(
        &app,
        label.clone(),
        WebviewUrl::App("index.html#/segment-worker".into()),
    )
    .visible(false)
    .title("OpenReel export worker (segment)")
    .build()
    .map_err(|err| format!("failed to create segment worker window '{label}': {err}"))?;
    let ready = SegmentExportReady {
        session_id: session_id.clone(),
        label,
        job_id,
        workers,
    };
    // Ready event (skeleton analogue of Electron's segment progress/done
    // events on its export-segments channel). Emit failure is not fatal:
    // the caller also receives the same payload as this command's result.
    let _ = app.emit(
        &format!("segment-export://{session_id}/ready"),
        ready.clone(),
    );
    Ok(ready)
}

/// `invoke('segment_export_cancel', { sessionId })` -> whether a hidden
/// worker window existed and was closed. Electron's cancel also stops the
/// running segment encoders and tears down the session/scratch dir; that
/// teardown is deferred with real segment rendering (see module docs).
#[tauri::command]
pub async fn segment_export_cancel(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<bool, String> {
    if session_id.trim().is_empty() {
        return Err("sessionId must not be empty".to_string());
    }
    let label = segment_window_label(&session_id);
    match app.get_webview_window(&label) {
        Some(window) => {
            window
                .close()
                .map_err(|err| format!("failed to close segment worker window '{label}': {err}"))?;
            Ok(true)
        }
        None => Ok(false),
    }
}

// ---------------------------------------------------------------------------
// Tests (pure helpers + argv shapes; the live-encode test self-skips when
// no ffmpeg is reachable — set OPENREEL_FFMPEG_PATH to force one)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_project() -> Value {
        serde_json::json!({
            "id": "p1",
            "name": "Sample",
            "mediaLibrary": { "items": [
                { "id": "m1", "type": "video", "name": "a",
                  "nativeSource": { "path": "C:\\media\\a.mov" },
                  "sourceFile": { "path": "C:\\media\\a.mov" },
                  "metadata": { "duration": 10.0 } },
                { "id": "m2", "type": "audio", "name": "b",
                  "sourceFile": { "path": "C:\\media\\b.mp3" },
                  "metadata": { "duration": 5.0 } },
                { "id": "s1", "type": "video", "name": "sub",
                  "subclip": { "parentId": "m1", "inPoint": 2.0, "outPoint": 4.0, "restrictTrims": true } }
            ]},
            "timeline": { "tracks": [ { "clips": [
                { "mediaId": "s1", "inPoint": 2.5, "outPoint": 6.0 },
                { "mediaId": "m2", "inPoint": 1.0, "outPoint": 3.0 }
            ]}]},
            "sequences": [ { "id": "seq1", "timeline": { "tracks": [ { "clips": [
                { "mediaId": "m1", "inPoint": 5.0, "outPoint": 8.0 }
            ]}]}} ]
        })
    }

    #[test]
    fn classify_modes() {
        assert_eq!(classify_mode("copy").unwrap(), ProjectMode::Copy);
        assert_eq!(classify_mode(" Collect ").unwrap(), ProjectMode::Copy);
        assert_eq!(classify_mode("transcode").unwrap(), ProjectMode::Transcode);
        assert_eq!(classify_mode("proxy").unwrap(), ProjectMode::Proxy);
        assert_eq!(classify_mode("trim").unwrap(), ProjectMode::Trim);
        assert_eq!(classify_mode("consolidate").unwrap(), ProjectMode::Trim);
        assert_eq!(classify_mode("consolidate-trim").unwrap(), ProjectMode::Trim);
        assert!(classify_mode("bogus").is_err());
    }

    #[test]
    fn structured_sources_prefer_native_and_skip_subclips() {
        let value = sample_project();
        let entries = collect_structured_sources(&value);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "C:\\media\\a.mov");
        assert_eq!(entries[0].kind, SourceKind::Video);
        assert_eq!(entries[0].duration, 10.0);
        assert_eq!(entries[1].kind, SourceKind::Audio);
    }

    #[test]
    fn trim_ranges_resolve_subclips_and_merge() {
        let value = sample_project();
        let entries = collect_structured_sources(&value);
        let ranges = collect_trim_ranges(&value, &entries);
        // s1 clip (2.5..6) resolves to parent m1 and merges with the
        // sequence clip (5..8) and the active-timeline pass of both.
        let m1 = ranges.get("C:\\media\\a.mov").expect("m1 ranges");
        assert_eq!(m1.len(), 1);
        assert_eq!(m1[0].start, 2.5);
        assert_eq!(m1[0].end, 8.0);
        let m2 = ranges.get("C:\\media\\b.mp3").expect("m2 ranges");
        assert_eq!(m2.len(), 1);
        assert_eq!(m2[0].duration(), 2.0);
        let (span, count) = trim_span(m1).unwrap();
        assert_eq!(count, 1);
        assert_eq!(span.duration(), 5.5);
    }

    #[test]
    fn trim_ranges_empty_without_clips() {
        let value = serde_json::json!({
            "mediaLibrary": { "items": [
                { "id": "m1", "type": "video", "sourceFile": { "path": "C:\\media\\a.mov" } }
            ]}
        });
        let entries = collect_structured_sources(&value);
        assert!(collect_trim_ranges(&value, &entries).is_empty());
    }

    #[test]
    fn ffmpeg_argv_shapes() {
        let range = TrimRange {
            start: 2.5,
            end: 8.0,
        };
        let transcode = transcode_video_args("in.mov", "out.mp4.part", Some(range));
        let joined = transcode.join(" ");
        assert!(joined.contains("-ss 2.500000 -t 5.500000 -i in.mov"), "{joined}");
        assert!(joined.contains("-c:v libx264 -preset medium -crf 18"), "{joined}");
        assert!(joined.contains("-f mp4 out.mp4.part"), "{joined}");

        let proxy = proxy_video_args("in.mov", "out.mp4.part");
        let joined = proxy.join(" ");
        assert!(joined.contains("scale=960:-2"), "{joined}");
        assert!(joined.contains("-crf 28"), "{joined}");
        assert!(joined.contains("-an"), "{joined}");
        assert!(!joined.contains("-ss"), "{joined}");

        let audio = transcode_audio_args("in.mp3", "out.wav.part", Some(range));
        let joined = audio.join(" ");
        assert!(joined.contains("-c:a pcm_s16le"), "{joined}");
        assert!(joined.contains("-f wav"), "{joined}");
    }

    #[test]
    fn progress_line_parsing() {
        assert_eq!(
            parse_progress_seconds_from_line("out_time_us=1500000"),
            Some(1.5)
        );
        assert_eq!(parse_progress_seconds_from_line("out_time_ms=250000"), Some(0.25));
        assert_eq!(parse_progress_seconds_from_line("progress=continue"), None);
        assert_eq!(parse_progress_seconds_from_line("out_time_us=-5"), None);
    }

    #[test]
    fn dest_extension_override_and_collision() {
        let dir = Path::new("Media");
        let mut taken = HashSet::new();
        let first = unique_media_dest_with_ext(dir, "C:\\x\\a.mov", &mut taken, Some("mp4"));
        assert_eq!(first.unwrap(), Path::new("Media/a.mp4"));
        let second = unique_media_dest_with_ext(dir, "D:\\y\\a.mov", &mut taken, Some("mp4"));
        assert_eq!(second.unwrap(), Path::new("Media/a_2.mp4"));
        // Copy mode (no override) is unchanged.
        let mut taken2 = HashSet::new();
        let copied = unique_media_dest(dir, "C:\\x\\a.mov", &mut taken2);
        assert_eq!(copied.unwrap(), Path::new("Media/a.mov"));
    }

    #[test]
    fn rewrite_paths_is_exact_token_not_substring() {
        // T471: the old raw substring replace rewrote C:\media\a.mp4 inside
        // every longer value containing it. Only the whole-string token
        // (the `sourceFile.path` value) may change.
        let text = r#"{"sourceFile":{"path":"C:\\media\\a.mp4"},"sibling":"C:\\media\\a.mp4.bak","derived":"C:\\media\\a.mp4.proxy.mp4","mention":"copied C:\\media\\a.mp4 yesterday","quoted":"see \"C:\\media\\a.mp4\" end","bareName":"a.mp4"}"#;
        let replacements =
            vec![(r"C:\media\a.mp4".to_string(), r"D:\out\Media\a.mp4".to_string())];
        let rewritten = rewrite_project_paths(text, &replacements);
        let value: Value = serde_json::from_str(&rewritten).expect("rewritten JSON parses");
        assert_eq!(value["sourceFile"]["path"], r"D:\out\Media\a.mp4");
        // Substring collisions stay byte-identical.
        assert_eq!(value["sibling"], r"C:\media\a.mp4.bak");
        assert_eq!(value["derived"], r"C:\media\a.mp4.proxy.mp4");
        assert_eq!(value["mention"], r"copied C:\media\a.mp4 yesterday");
        assert_eq!(value["quoted"], r#"see "C:\media\a.mp4" end"#);
        assert_eq!(value["bareName"], "a.mp4");
    }

    #[test]
    fn rewrite_paths_sibling_owns_its_dest_and_no_cascade() {
        // A longer sibling that is itself produced maps to its own dest
        // (not a partially rewritten prefix), and a dest introduced by one
        // replacement is not rescanned into another entry's dest.
        let text = r#"{"a":"/media/clip.mp4","b":"/media/clip.mp4.bak","c":"/dest/clip.mp4"}"#;
        let replacements = vec![
            ("/media/clip.mp4".to_string(), "/dest/clip.mp4".to_string()),
            (
                "/media/clip.mp4.bak".to_string(),
                "/dest/clip_2.mp4".to_string(),
            ),
            ("/dest/clip.mp4".to_string(), "/other/clip.mp4".to_string()),
        ];
        let rewritten = rewrite_project_paths(text, &replacements);
        let value: Value = serde_json::from_str(&rewritten).expect("rewritten JSON parses");
        assert_eq!(value["a"], "/dest/clip.mp4");
        assert_eq!(value["b"], "/dest/clip_2.mp4");
        assert_eq!(value["c"], "/other/clip.mp4");
        // No replacements (and an empty old path) are the identity.
        assert_eq!(rewrite_project_paths(text, &[]), text);
        assert_eq!(
            rewrite_project_paths(text, &[(String::new(), "x".to_string())]),
            text
        );
    }

    fn ffmpeg_reachable() -> Option<PathBuf> {
        if let Ok(v) = std::env::var("OPENREEL_FFMPEG_PATH") {
            if !v.trim().is_empty() {
                return Some(PathBuf::from(v));
            }
        }
        let probe = Command::new(if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        })
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
        match probe {
            Ok(status) if status.success() => Some(PathBuf::from(if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            })),
            _ => None,
        }
    }

    #[test]
    fn ffmpeg_run_encodes_and_honours_precancel() {
        let Some(ffmpeg) = ffmpeg_reachable() else {
            eprintln!("skipping live ffmpeg test: no ffmpeg reachable");
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "openreel-project-test-{}-{}",
            std::process::id(),
            "t96"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        let made = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=320x240:rate=10",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&src)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        assert!(matches!(made, Ok(s) if s.success()), "lavfi fixture failed");

        let slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let out = dir.join("out.mp4.part");
        let args = transcode_video_args(
            src.to_str().unwrap(),
            out.to_str().unwrap(),
            Some(TrimRange {
                start: 0.0,
                end: 0.5,
            }),
        );
        let seen: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        run_ffmpeg_cancellable(
            &ffmpeg,
            &args,
            &AtomicBool::new(false),
            &slot,
            1.0,
            move |within| seen2.lock().unwrap().push(within),
        )
        .expect("transcode encode");
        assert!(out.is_file() && std::fs::metadata(&out).unwrap().len() > 0);
        assert!(slot.lock().unwrap().is_none(), "child slot cleared");

        // Pre-cancelled flag: returns cancelled without spawning output.
        let out2 = dir.join("out2.mp4.part");
        let args2 = proxy_video_args(src.to_str().unwrap(), out2.to_str().unwrap());
        let err = run_ffmpeg_cancellable(
            &ffmpeg,
            &args2,
            &AtomicBool::new(true),
            &slot,
            1.0,
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err, CANCELLED_MESSAGE);
        assert!(!out2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
