//! Ingest proxy queue + verified copy-to-project (Rust port of the Electron
//! main-process modules `apps/desktop/src/main/ingest/{ipc,proxy-queue,
//! proxy-runner,proxy-args,copy-ingest,copy-runner,follow-up,folders,
//! relink-scan,probe-media,xxhash64}.ts` and the naming/dimension helpers in
//! `packages/core/src/media/{desktop-ingest,proxy-attach,proxy-workflow}.ts`).
//!
//! ## Commands (shim-exact names)
//!
//! The JS shim (`apps/web/src/desktop/tauri-bridge.ts`, namespace `ingest`)
//! invokes exactly these names; the Electron preload method names are listed
//! for traceability. Arguments are Tauri camelCase for the snake_case Rust
//! parameters, and the opaque preload payloads are passed through verbatim,
//! so the Rust signatures below take the same fields the preload sends.
//!
//! | preload (`window.openreel.ingest.*`) | shim invoke | Rust command | Args -> Return |
//! |---|---|---|---|
//! | `resolveFolders(args)` | `ingest_resolve_folders` | [`ingest_resolve_folders`] | `{projectId, projectPath?, config?}` -> `{projectDir, proxyDir, mediaDir, projectSaved}` |
//! | `enqueueProxies(args)` | `ingest_proxy_enqueue` | [`ingest_proxy_enqueue`] | project + `items[1..500]{mediaId,name,srcPath,profile,previewTwin}, force?` -> `ProxyJob[]` |
//! | `listProxyJobs(projectId)` | `ingest_proxy_list` | [`ingest_proxy_list`] | `{projectId}` -> `ProxyJob[]` |
//! | `cancelProxyJobs(ids)` | `ingest_proxy_cancel` | [`ingest_proxy_cancel`] | `{ids}` -> `void` |
//! | `retryFailedProxyJobs(projectId)` | `ingest_proxy_retry_failed` | [`ingest_proxy_retry_failed`] | `{projectId}` -> `ProxyJob[]` |
//! | `ackProxyJobs(ids)` | `ingest_proxy_ack` | [`ingest_proxy_ack`] | `{ids}` -> `void` |
//! | `setProxyConcurrency(n)` | `ingest_proxy_set_concurrency` | [`ingest_proxy_set_concurrency`] | `{concurrency: 1\|2}` -> `void` |
//! | `copyToProject(args)` | `ingest_copy_to_project` | [`ingest_copy_to_project`] | project + `{requestId, srcPath, algorithm?}` -> `{destPath, sha256, checksum{algorithm,value}, size, alreadyInPlace}` |
//! | `enqueueCopies(args)` | `ingest_copy_enqueue` | [`ingest_copy_enqueue`] | project + `items[1..500]{mediaId,name,srcPath}, algorithm?, thenProxies?` -> `ProxyJob[]` |
//! | `pickFolder(args?)` | `ingest_pick_folder` | [`ingest_pick_folder`] | `{title?, defaultPath?}` -> `string \| null` |
//! | `scanFolder(args)` | `ingest_scan_folder` | [`ingest_scan_folder`] | `{root, names[1..5000], mode:"media"\|"proxy", proxyPattern?}` -> `{candidates:[{path,name,size?,duration?,frameRate?,width?,height?}], visited, truncated}` |
//! | `stat(paths)` | (shim fan-out) | — already in `media.rs` as `ingest_stat` (single path) + `fs_exists`; deliberately NOT duplicated here (duplicate registration would panic) |
//! | `readProxy(path)` | `ingest_read_bytes` (media.rs) | — already in `media.rs`; the shim maps `readProxy` onto it |
//! | `onProxyEvent(cb)` | event subscription | — see Events below |
//! | `onCopyProgress(cb)` | event subscription | — see Events below |
//!
//! There is intentionally **no `ingest_probe` command**: the shim never
//! invokes one. Probing reuses the existing `media::probe_media` contract;
//! internally this module calls the public `crate::commands::media::{
//! resolve_ffmpeg, parse_ffmpeg_probe}` helpers (the shim's
//! `media.probeAudioStreams` already rides on `probe_media`).
//!
//! ## Events (both names are emitted)
//!
//! The shim subscribes to the *Electron channel names*, so those payloads
//! are the compatibility contract and are always emitted:
//!
//! - `openreel:ingest:proxyEvent` — `{type:"update", job}` on enqueue /
//!   running / progress (throttled to 250 ms, like Electron) / done /
//!   failed, and `{type:"removed", id, projectKey}` on cancel. This is the
//!   exact `OpenReelProxyEvent` shape (`apps/web/src/types/global.d.ts`)
//!   the renderer branches on (`job.kind`, `job.status`, `job.result`,
//!   `job.copyResult`, `job.error`).
//! - `openreel:ingest:copyProgress` — `{requestId, progress}` for the
//!   foreground `copyToProject` call only (queued copies report through
//!   `proxyEvent` job progress, exactly like Electron).
//!
//! In addition, per-job `ingest://` events are emitted for consumers that
//! prefer them (no current shim subscription):
//!
//! - `ingest://proxy/<id>/progress` — payload
//!   `{id, projectKey, mediaId, kind, status, progress}` on every emitted
//!   job update slow enough to pass the throttle.
//! - `ingest://proxy/<id>/done` — payload is the full finished `ProxyJob`.
//! - `ingest://proxy/<id>/error` — payload is the full failed `ProxyJob`
//!   (`job.error` set).
//!
//! Copy jobs mirror this under `ingest://copy/<id>/progress|done|error`.
//!
//! ## Proxy ffmpeg arguments (Electron-exact)
//!
//! The simplified sketch `ffmpeg -i src -vf scale=960:-2 -c:v libx264
//! -preset veryfast -crf 28 -an dest.mp4` is **not** what Electron runs, so
//! it is not what this module runs either: [`build_proxy_args`] ports
//! `proxy-args.ts`/`proxy-runner.ts` exactly — profile-sized
//! `scale=W:H:flags=bicubic` (even dimensions via `desktopProxyDimensions`),
//! `-hwaccel auto` with one software retry, `-threads` at roughly a quarter
//! of the cores per job, H.264 = `libx264 -preset veryfast -crf 24 -g 12
//! -bf 0` + AAC 128k (or `-an` when the profile strips audio) +
//! `+faststart`, ProRes/DNxHR intermediates (`.mov`, PCM audio) with the
//! optional H.264 preview twin through one `filter_complex` decode,
//! optional drawtext burn-in (clip name / timecode), and
//! `-progress pipe:1 -nostats` on stdout for progress. Output is written
//! to a per-run `.part` file and renamed into place only on success, after
//! the finished proxy is probed back.
//!
//! Differences vs Electron, deliberate:
//! - ffmpeg priority lowering (`os.setPriority`, nice 10 / BELOW_NORMAL) is
//!   not ported: std has no cross-platform priority API here.
//! - Stale-`.part` sweeping uses the 10-minute mtime rule only; the
//!   "owning pid is gone" fast path needs a pid-liveness probe std lacks.
//!
//! ## Queue / copy semantics
//!
//! The queue is persisted to `<app_data_dir>/proxy-queue.json`
//! (`{version:1, jobs:[...]}`, same shape Electron writes under `userData`)
//! after every state change (progress excluded). On first use — or from the
//! optional [`start_ingest_queue`] setup hook — persisted jobs are restored
//! (`running` re-queued) and pumped: up to `concurrency` (1|2) proxy jobs
//! and 1 copy job at a time, on detached worker threads, so a job finishes
//! even if the window that queued it closes. A finished copy with a
//! follow-up enqueues its proxy built from the verified copy. `cancel`
//! kills the running ffmpeg/copy and removes the job; `ack` drops
//! done/failed jobs silently; `retryFailed` re-queues a project's failed
//! jobs.
//!
//! Copies stream to `<dest>.part` while hashing (SHA-256 / MD5 / xxHash64,
//! hand-rolled std-only implementations below — no hash crates are in
//! `Cargo.toml`), re-read and re-hash the `.part`, and only rename into
//! place on a byte-identical digest. Destination names are de-duplicated
//! with Electron's `uniqueCopyName` (`name (2).ext`, case-insensitive).
//! Queued copies first reuse a byte-identical file already in the folder
//! (`reused`); a source already inside the Media folder copies nothing
//! (`alreadyInPlace`). Foreground `copyToProject` calls run one at a time
//! (Electron's `copyChain`), like the queue's single copy slot.
//!
//! ## lib.rs integration (for the integrator)
//!
//! No `.manage()` state is required (process-global lazy statics, like
//! `media.rs`'s watch store). Register:
//!
//! ```ignore
//! pub mod ingest; // in commands/mod.rs
//! commands::ingest::ingest_resolve_folders,
//! commands::ingest::ingest_proxy_enqueue,
//! commands::ingest::ingest_proxy_list,
//! commands::ingest::ingest_proxy_cancel,
//! commands::ingest::ingest_proxy_retry_failed,
//! commands::ingest::ingest_proxy_ack,
//! commands::ingest::ingest_proxy_set_concurrency,
//! commands::ingest::ingest_copy_to_project,
//! commands::ingest::ingest_copy_enqueue,
//! commands::ingest::ingest_pick_folder,
//! commands::ingest::ingest_scan_folder,
//! ```
//!
//! Optional setup hook (mirrors Electron `startIngestQueue()` at launch so
//! interrupted jobs resume before any project opens; every command also
//! restores lazily, so forgetting it only delays resume to first use):
//! `commands::ingest::start_ingest_queue(app.handle().clone())`.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt as _;

use super::media::{parse_ffmpeg_probe, resolve_ffmpeg, MediaProbe};

// ---------------------------------------------------------------------------
// Constants / event names
// ---------------------------------------------------------------------------

/// Bridge event the shim's `ingest.onProxyEvent` subscribes to (Electron
/// `CHANNELS.ingestProxyEvent`).
pub const PROXY_EVENT_BRIDGE: &str = "openreel:ingest:proxyEvent";
/// Bridge event the shim's `ingest.onCopyProgress` subscribes to (Electron
/// `CHANNELS.ingestCopyProgress`).
pub const COPY_PROGRESS_EVENT_BRIDGE: &str = "openreel:ingest:copyProgress";

/// Internal sentinel for "cancelled by the user" outcomes. Never surfaced
/// as a job error: the finish path treats it as a removal.
const CANCELLED: &str = "__tauri_ingest_cancelled__";

const MAX_ITEMS: usize = 500;
const MAX_IDS: usize = 1000;
const MAX_STAT_NAMES: usize = 5000;
const CODECS: &[&str] = &["prores-proxy", "prores-lt", "prores-422", "h264", "dnxhr-lb", "dnxhr-sq"];
const SIZES: &[&str] = &["full", "half", "quarter", "720p", "1080p", "custom"];
const CHECKSUMS: &[&str] = &["sha256", "md5", "xxh64"];
const SCAN_MAX_DEPTH: usize = 8;
const SCAN_MAX_VISITED: u64 = 200_000;
const STALE_PART_MS: u64 = 10 * 60_000;
const PROGRESS_INTERVAL_MS: u64 = 250;
const COPY_CHUNK: usize = 128 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Public serde shapes (Electron / shim contract; see module docs)
// ---------------------------------------------------------------------------

/// `DesktopProxyProfile` (`packages/core/src/types/project.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyProfile {
    pub codec: String,
    pub size: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_in: Option<BurnIn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<ProxyDestination>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnIn {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_name: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timecode: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyDestination {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// `DesktopIngestConfig` — every field optional, as in the zod schema.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_profile: Option<ProxyProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxies_with_copy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_preset_id: Option<String>,
}

/// `OpenReelIngestFolders` return of `resolveFolders`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestFolders {
    pub project_dir: String,
    pub proxy_dir: String,
    pub media_dir: String,
    pub project_saved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checksum {
    pub algorithm: String,
    pub value: String,
}

/// Foreground `copyToProject` result (Electron `copy-ingest.ts` `CopyResult`;
/// `reused` only exists on queued copy jobs, see [`CopyJobResult`]).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyResult {
    pub dest_path: String,
    pub sha256: String,
    pub checksum: Checksum,
    pub size: u64,
    pub already_in_place: bool,
}

/// What a finished copy job leaves for the renderer (`CopyJobResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyJobResult {
    pub dest_path: String,
    pub size: u64,
    pub checksum: Checksum,
    pub reused: bool,
}

/// After a copy: build proxies from the copy (`CopyFollowUp`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyFollowUp {
    pub profile: ProxyProfile,
    pub preview_twin: bool,
    pub proxy_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopySpec {
    pub algorithm: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<CopyFollowUp>,
}

/// Result of a finished proxy build (`ProxyJobResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyJobResult {
    pub out_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_path: Option<String>,
    pub width: u64,
    pub height: u64,
    pub duration: f64,
    pub frame_rate: f64,
    pub codec: String,
    pub file_size: u64,
}

/// One queued/running/finished ingest job (`ProxyJob`). Serialized both in
/// the persisted queue file and in `openreel:ingest:proxyEvent` payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyJob {
    pub id: String,
    /// `"proxy"` | `"copy"` (Electron defaults absent kind to `"proxy"` on
    /// load; new jobs always carry it).
    #[serde(default = "default_job_kind")]
    pub kind: String,
    pub project_key: String,
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub src_path: String,
    pub out_dir: String,
    pub file_name: String,
    pub profile: ProxyProfile,
    pub preview_twin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopySpec>,
    pub status: String,
    pub progress: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ProxyJobResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_result: Option<CopyJobResult>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enqueued_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// In-memory generation counter distinguishing a force-replaced job
    /// from the winding-down run it replaced (Electron compares object
    /// identity). Never persisted.
    #[serde(skip)]
    generation: u64,
}

fn default_job_kind() -> String {
    "proxy".to_string()
}

/// `openreel:ingest:proxyEvent` payload (`OpenReelProxyEvent`).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
enum ProxyQueueEvent {
    #[serde(rename = "update")]
    Update { job: Box<ProxyJob> },
    #[serde(rename = "removed")]
    Removed {
        id: String,
        #[serde(rename = "projectKey")]
        project_key: String,
    },
}

/// `ingest://proxy/<id>/progress` (and `ingest://copy/<id>/progress`) payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct IngestProgressEvent {
    id: String,
    project_key: String,
    media_id: String,
    kind: String,
    status: String,
    progress: f64,
}

/// `openreel:ingest:copyProgress` payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CopyProgressEvent {
    request_id: String,
    progress: f64,
}

/// One relink candidate found by `scanFolder` (`RelinkCandidate`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanCandidate {
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
}

/// `scanFolder` result (`ScanResult`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub candidates: Vec<ScanCandidate>,
    pub visited: u64,
    pub truncated: bool,
}

// ---------------------------------------------------------------------------
// Validation (mirrors the zod schemas in shared/ipc-contract.ts and
// isDesktopProxyProfile in packages/core desktop-ingest.ts)
// ---------------------------------------------------------------------------

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn validate_profile(profile: &ProxyProfile) -> Result<(), String> {
    if !CODECS.contains(&profile.codec.as_str()) {
        return Err(format!("unknown proxy codec \"{}\"", profile.codec));
    }
    if !SIZES.contains(&profile.size.as_str()) {
        return Err(format!("unknown proxy size \"{}\"", profile.size));
    }
    if profile.size == "custom" {
        match profile.custom_width {
            Some(w) if (16..=16384).contains(&w) => {}
            _ => return Err("a custom-width proxy needs customWidth between 16 and 16384".to_string()),
        }
    } else if profile.custom_width.is_some() {
        return Err("customWidth is only valid with size \"custom\"".to_string());
    }
    if let Some(audio) = &profile.audio {
        if audio != "keep" && audio != "strip" {
            return Err(format!("unknown proxy audio mode \"{audio}\""));
        }
    }
    if let Some(dest) = &profile.destination {
        if dest.mode != "project" && dest.mode != "media" && dest.mode != "custom" {
            return Err(format!("unknown proxy destination mode \"{}\"", dest.mode));
        }
        if dest.mode == "custom" {
            match &dest.folder {
                Some(f) if !f.trim().is_empty() => {}
                _ => return Err("a custom proxy destination needs a folder".to_string()),
            }
        } else if dest.folder.is_some() {
            return Err("a proxy destination folder is only valid with mode \"custom\"".to_string());
        }
    }
    Ok(())
}

fn validate_config(config: &IngestConfig) -> Result<(), String> {
    if let Some(profile) = &config.proxy_profile {
        validate_profile(profile)?;
    }
    for (field, value) in [("proxyFolder", &config.proxy_folder), ("mediaFolder", &config.media_folder)] {
        if let Some(v) = value {
            if v.is_empty() {
                return Err(format!("{field} must not be empty"));
            }
        }
    }
    if let Some(concurrency) = config.concurrency {
        if concurrency != 1 && concurrency != 2 {
            return Err("concurrency must be 1 or 2".to_string());
        }
    }
    if let Some(checksum) = &config.checksum {
        if !CHECKSUMS.contains(&checksum.as_str()) {
            return Err(format!("unknown checksum algorithm \"{checksum}\""));
        }
    }
    if let Some(id) = &config.proxy_preset_id {
        if id.is_empty() || char_len(id) > 80 {
            return Err("proxyPresetId must be 1..80 characters".to_string());
        }
    }
    Ok(())
}

fn validate_project(project_id: &str, config: &Option<IngestConfig>) -> Result<(), String> {
    if project_id.is_empty() || char_len(project_id) > 200 {
        return Err("projectId must be 1..200 characters".to_string());
    }
    if let Some(cfg) = config {
        validate_config(cfg)?;
    }
    Ok(())
}

fn validate_algorithm(algorithm: &str) -> Result<(), String> {
    if CHECKSUMS.contains(&algorithm) {
        Ok(())
    } else {
        Err(format!("unknown checksum algorithm \"{algorithm}\""))
    }
}

fn clamp_concurrency(value: u32) -> u32 {
    if value >= 2 {
        2
    } else {
        1
    }
}

// ---------------------------------------------------------------------------
// Path helpers (Electron path.resolve semantics: lexical absolutise +
// normalise, no filesystem access)
// ---------------------------------------------------------------------------

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                // Pop the last normal component; never pop root/prefix.
                let last_is_normal =
                    matches!(out.components().next_back(), Some(Component::Normal(_)));
                if last_is_normal {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

fn resolve_lexical(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_lexical(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_lexical(&cwd.join(path))
    }
}

fn path_key(path: &Path) -> String {
    // Windows paths compare case-insensitively, separators aside.
    let s = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// True when `file` sits strictly inside `dir` (Electron's relative-path
/// `alreadyInPlace` check in copy-ingest.ts).
fn is_inside_dir(dir: &Path, file: &Path) -> bool {
    let dir_key = path_key(dir).trim_end_matches('/').to_string();
    let file_key = path_key(file);
    file_key.len() > dir_key.len()
        && file_key.starts_with(&dir_key)
        && file_key.as_bytes()[dir_key.len()] == b'/'
}

fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))
}

// ---------------------------------------------------------------------------
// Folders + naming (ports of folders.ts and desktop-ingest.ts)
// ---------------------------------------------------------------------------

fn resolve_configured(base: &Path, configured: Option<&str>, fallback_name: &str) -> PathBuf {
    let value = configured.map(str::trim).filter(|v| !v.is_empty());
    match value {
        None => base.join(fallback_name),
        Some(v) if Path::new(v).is_absolute() => normalize_lexical(Path::new(v)),
        Some(v) => resolve_lexical(&base.join(v)),
    }
}

fn folders_for(
    app: &AppHandle,
    project_id: &str,
    project_path: &Option<String>,
    config: &Option<IngestConfig>,
) -> Result<IngestFolders, String> {
    let safe_id: String = project_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .take(64)
        .collect();
    let safe_id = if safe_id.is_empty() { "project".to_string() } else { safe_id };
    let saved_path = project_path.as_deref().filter(|p| !p.is_empty());
    let project_saved = saved_path.is_some();
    let project_dir = match saved_path {
        Some(p) => resolve_lexical(Path::new(p))
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/")),
        None => app_data_dir(app)?.join("Ingest").join(safe_id),
    };
    let cfg = config.as_ref();
    Ok(IngestFolders {
        proxy_dir: resolve_configured(
            &project_dir,
            cfg.and_then(|c| c.proxy_folder.as_deref()),
            "Proxies",
        )
        .to_string_lossy()
        .into_owned(),
        media_dir: resolve_configured(
            &project_dir,
            cfg.and_then(|c| c.media_folder.as_deref()),
            "Media",
        )
        .to_string_lossy()
        .into_owned(),
        project_dir: project_dir.to_string_lossy().into_owned(),
        project_saved,
    })
}

/// Where one proxy is written (`proxyOutDir`).
fn proxy_out_dir(profile: &ProxyProfile, project_proxy_dir: &str, src_path: &str, project_dir: &str) -> String {
    if let Some(dest) = &profile.destination {
        if dest.mode == "media" {
            let src = resolve_lexical(Path::new(src_path));
            let parent = src.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("/"));
            return parent.join("Proxies").to_string_lossy().into_owned();
        }
        if dest.mode == "custom" {
            if let Some(folder) = dest.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
                let folder_path = Path::new(folder);
                let resolved = if folder_path.is_absolute() {
                    normalize_lexical(folder_path)
                } else {
                    let base_hint = Path::new(project_dir);
                    let base = if base_hint.as_os_str().is_empty() {
                        Path::new(project_proxy_dir)
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| PathBuf::from("."))
                    } else {
                        base_hint.to_path_buf()
                    };
                    resolve_lexical(&base.join(folder_path))
                };
                return resolved.to_string_lossy().into_owned();
            }
        }
    }
    project_proxy_dir.to_string()
}

fn even_dim(value: f64) -> u64 {
    let rounded = (value / 2.0).round() * 2.0;
    if rounded < 2.0 {
        2
    } else {
        rounded as u64
    }
}

/// Output frame size of a proxy (`desktopProxyDimensions`): even
/// dimensions, aspect preserved, a fixed height never upscales.
fn proxy_dimensions(src_width: u64, src_height: u64, profile: &ProxyProfile) -> (u64, u64) {
    if src_width == 0 || src_height == 0 {
        return (0, 0);
    }
    let (sw, sh) = (src_width as f64, src_height as f64);
    match profile.size.as_str() {
        "custom" => {
            let requested = profile.custom_width.map(|w| w as f64).filter(|w| *w > 0.0);
            let width = requested.map(|w| sw.min(w)).unwrap_or(sw);
            (even_dim(width), even_dim(sh * width / sw))
        }
        "full" => (even_dim(sw), even_dim(sh)),
        "half" => (even_dim(sw / 2.0), even_dim(sh / 2.0)),
        "quarter" => (even_dim(sw / 4.0), even_dim(sh / 4.0)),
        "720p" | "1080p" => {
            let target = if profile.size == "720p" { 720.0 } else { 1080.0 };
            if sh <= target {
                (even_dim(sw), even_dim(sh))
            } else {
                (even_dim(sw * target / sh), target as u64)
            }
        }
        _ => (0, 0),
    }
}

fn base_name(name: &str) -> &str {
    match name.rfind(['/', '\\']) {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

fn safe_stem(name: &str) -> String {
    let base = base_name(name);
    let stem = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    };
    let replaced: String = stem
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20 {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim().trim_start_matches('.');
    let sliced: String = trimmed.chars().take(80).collect();
    if sliced.is_empty() {
        "media".to_string()
    } else {
        sliced
    }
}

fn proxy_name_token(profile: &ProxyProfile) -> String {
    let size = if profile.size == "custom" {
        format!("w{}", profile.custom_width.unwrap_or(0))
    } else {
        profile.size.clone()
    };
    let codec_tag = match profile.codec.as_str() {
        "prores-lt" => "lt",
        "prores-422" => "422",
        "dnxhr-sq" => "sq",
        "dnxhr-lb" => "lb",
        _ => "",
    };
    let mut parts = vec![size];
    if !codec_tag.is_empty() {
        parts.push(codec_tag.to_string());
    }
    if profile.burn_in.as_ref().and_then(|b| b.clip_name) == Some(true) {
        parts.push("bn".to_string());
    }
    if profile.burn_in.as_ref().and_then(|b| b.timecode) == Some(true) {
        parts.push("tc".to_string());
    }
    if profile.audio.as_deref() == Some("strip") {
        parts.push("na".to_string());
    }
    parts.join("-")
}

/// `desktopProxyFileName`: `<stem>-<shortId>_<token>_proxy.(mov|mp4)`.
fn proxy_file_name(media_id: &str, name: &str, profile: &ProxyProfile) -> String {
    let short_id: String = media_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let short_id = if short_id.is_empty() { "x".to_string() } else { short_id };
    let ext = if profile.codec == "h264" { "mp4" } else { "mov" };
    format!("{}-{}_{}_proxy.{}", safe_stem(name), short_id, proxy_name_token(profile), ext)
}

/// `desktopPreviewTwinName`.
fn preview_twin_name(proxy_file_name: &str) -> String {
    match proxy_file_name.rfind('.') {
        Some(dot) if dot > 0 => format!("{}.preview.mp4", &proxy_file_name[..dot]),
        _ => format!("{proxy_file_name}.preview.mp4"),
    }
}

/// `uniqueCopyName`: the original name, with ` (2)`, ` (3)`, ... when taken
/// (case-insensitive).
fn unique_copy_name(file_name: &str, taken_lower: &HashSet<String>) -> String {
    if !taken_lower.contains(&file_name.to_lowercase()) {
        return file_name.to_string();
    }
    let (stem, ext) = match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], &file_name[dot..]),
        _ => (file_name, ""),
    };
    for n in 2.. {
        let candidate = format!("{stem} ({n}){ext}");
        if !taken_lower.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

fn folder_entries_lower(dir: &Path) -> HashSet<String> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_lowercase())
            .collect(),
        Err(_) => HashSet::new(),
    }
}

// ---------------------------------------------------------------------------
// Streaming digests (std-only ports: SHA-256, MD5, xxHash64 seed 0)
// ---------------------------------------------------------------------------

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) =
            (state[0], state[1], state[2], state[3], state[4], state[5], state[6], state[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::compress(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0u8]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

struct Md5 {
    state: [u32; 4],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Md5 {
    fn new() -> Self {
        Self {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn shift(i: usize) -> u32 {
        const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
        S[i / 16][i % 4]
    }

    fn process(state: &mut [u32; 4], block: &[u8]) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
        for i in 0..64 {
            // K[i] = floor(abs(sin(i + 1)) * 2^32), the RFC 1321 derivation.
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0) as u32;
            let (f, g) = match i / 16 {
                0 => ((b & c) | ((!b) & d), i),
                1 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(k).wrapping_add(m[g]).rotate_left(Self::shift(i)));
            a = tmp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::process(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::process(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0u8]);
        }
        self.update(&bit_len.to_le_bytes());
        let mut out = String::with_capacity(32);
        for word in self.state {
            for byte in word.to_le_bytes() {
                out.push_str(&format!("{byte:02x}"));
            }
        }
        out
    }
}

/// Streaming xxHash64, seed 0 (port of `xxhash64.ts`).
struct Xxh64 {
    v1: u64,
    v2: u64,
    v3: u64,
    v4: u64,
    total: u64,
    buf: [u8; 32],
    buf_len: usize,
}

const XXH_P1: u64 = 0x9E3779B185EBCA87;
const XXH_P2: u64 = 0xC2B2AE3D27D4EB4F;
const XXH_P3: u64 = 0x165667B19E3779F9;
const XXH_P4: u64 = 0x85EBCA77C2B2AE63;
const XXH_P5: u64 = 0x27D4EB2F165667C5;

fn xxh_round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(XXH_P2)).rotate_left(31).wrapping_mul(XXH_P1)
}

fn xxh_lane(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]])
}

impl Xxh64 {
    fn new() -> Self {
        Self {
            v1: XXH_P1.wrapping_add(XXH_P2),
            v2: XXH_P2,
            v3: 0,
            v4: 0u64.wrapping_sub(XXH_P1),
            total: 0,
            buf: [0u8; 32],
            buf_len: 0,
        }
    }

    fn stripe(&mut self, bytes: &[u8]) {
        self.v1 = xxh_round(self.v1, xxh_lane(&bytes[0..8]));
        self.v2 = xxh_round(self.v2, xxh_lane(&bytes[8..16]));
        self.v3 = xxh_round(self.v3, xxh_lane(&bytes[16..24]));
        self.v4 = xxh_round(self.v4, xxh_lane(&bytes[24..32]));
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len + data.len() < 32 {
            self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
            self.buf_len += data.len();
            return;
        }
        if self.buf_len > 0 {
            let take = 32 - self.buf_len;
            self.buf[self.buf_len..32].copy_from_slice(&data[..take]);
            let buf = self.buf;
            self.stripe(&buf);
            data = &data[take..];
            self.buf_len = 0;
        }
        while data.len() >= 32 {
            self.stripe(&data[..32]);
            data = &data[32..];
        }
        self.buf[..data.len()].copy_from_slice(data);
        self.buf_len = data.len();
    }

    fn finalize(self) -> String {
        let mut h: u64;
        if self.total >= 32 {
            h = self.v1.rotate_left(1)
                .wrapping_add(self.v2.rotate_left(7))
                .wrapping_add(self.v3.rotate_left(12))
                .wrapping_add(self.v4.rotate_left(18));
            for v in [self.v1, self.v2, self.v3, self.v4] {
                h ^= xxh_round(0, v);
                h = h.wrapping_mul(XXH_P1).wrapping_add(XXH_P4);
            }
        } else {
            h = XXH_P5;
        }
        h = h.wrapping_add(self.total);
        let mut idx = 0usize;
        while idx + 8 <= self.buf_len {
            let k = xxh_round(0, xxh_lane(&self.buf[idx..idx + 8]));
            h ^= k;
            h = h.rotate_left(27).wrapping_mul(XXH_P1).wrapping_add(XXH_P4);
            idx += 8;
        }
        if idx + 4 <= self.buf_len {
            let lane = u32::from_le_bytes([
                self.buf[idx],
                self.buf[idx + 1],
                self.buf[idx + 2],
                self.buf[idx + 3],
            ]) as u64;
            h ^= lane.wrapping_mul(XXH_P1);
            h = h.rotate_left(23).wrapping_mul(XXH_P2).wrapping_add(XXH_P3);
            idx += 4;
        }
        while idx < self.buf_len {
            h ^= (self.buf[idx] as u64).wrapping_mul(XXH_P5);
            h = h.rotate_left(11).wrapping_mul(XXH_P1);
            idx += 1;
        }
        h ^= h >> 33;
        h = h.wrapping_mul(XXH_P2);
        h ^= h >> 29;
        h = h.wrapping_mul(XXH_P3);
        h ^= h >> 32;
        format!("{h:016x}")
    }
}

enum Digester {
    Sha256(Sha256),
    Md5(Md5),
    Xxh64(Xxh64),
}

impl Digester {
    fn new(algorithm: &str) -> Self {
        match algorithm {
            "md5" => Digester::Md5(Md5::new()),
            "xxh64" => Digester::Xxh64(Xxh64::new()),
            _ => Digester::Sha256(Sha256::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Digester::Sha256(h) => h.update(data),
            Digester::Md5(h) => h.update(data),
            Digester::Xxh64(h) => h.update(data),
        }
    }

    fn digest(self) -> String {
        match self {
            Digester::Sha256(h) => h.finalize(),
            Digester::Md5(h) => h.finalize(),
            Digester::Xxh64(h) => h.finalize(),
        }
    }
}

fn hash_file(
    path: &Path,
    algorithm: &str,
    control: Option<&JobControl>,
    on_bytes: Option<&dyn Fn(u64)>,
) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = Digester::new(algorithm);
    let mut buf = vec![0u8; COPY_CHUNK];
    loop {
        if control.is_some_and(|c| c.is_cancelled()) {
            return Err(CANCELLED.to_string());
        }
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Some(cb) = on_bytes {
            cb(n as u64);
        }
    }
    Ok(hasher.digest())
}

// ---------------------------------------------------------------------------
// Verified copy into a folder (port of copy-ingest.ts copyIntoFolder)
// ---------------------------------------------------------------------------

struct CopyOutcome {
    dest_path: String,
    sha256: String,
    checksum: Checksum,
    size: u64,
    reused: bool,
    already_in_place: bool,
}

fn copy_into_folder(
    src_path: &str,
    dest_dir: &str,
    algorithm: &str,
    on_progress: &dyn Fn(f64),
    control: Option<&JobControl>,
    reuse_identical: bool,
) -> Result<CopyOutcome, String> {
    let src = resolve_lexical(Path::new(src_path));
    let dir = resolve_lexical(Path::new(dest_dir));
    let stat = std::fs::metadata(&src).map_err(|e| format!("cannot stat {}: {e}", src.display()))?;
    if !stat.is_file() {
        return Err("Only files can be copied into the project.".to_string());
    }

    // Already inside the destination folder: nothing to copy.
    if is_inside_dir(&dir, &src) {
        let value = hash_file(&src, algorithm, control, None)?;
        on_progress(1.0);
        return Ok(CopyOutcome {
            dest_path: src.to_string_lossy().into_owned(),
            sha256: if algorithm == "sha256" { value.clone() } else { String::new() },
            checksum: Checksum {
                algorithm: algorithm.to_string(),
                value,
            },
            size: stat.len(),
            reused: false,
            already_in_place: true,
        });
    }

    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let src_name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if reuse_identical {
        let existing = dir.join(&src_name);
        if let Ok(existing_stat) = std::fs::metadata(&existing) {
            if existing_stat.is_file() && existing_stat.len() == stat.len() {
                let a = hash_file(&src, algorithm, control, None)?;
                let b = hash_file(&existing, algorithm, control, None)?;
                if a == b {
                    on_progress(1.0);
                    return Ok(CopyOutcome {
                        dest_path: existing.to_string_lossy().into_owned(),
                        sha256: if algorithm == "sha256" { a.clone() } else { String::new() },
                        checksum: Checksum {
                            algorithm: algorithm.to_string(),
                            value: a,
                        },
                        size: stat.len(),
                        reused: true,
                        already_in_place: false,
                    });
                }
            }
        }
    }

    let taken = folder_entries_lower(&dir);
    let dest_name = unique_copy_name(&src_name, &taken);
    let dest = dir.join(&dest_name);
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let _ = std::fs::remove_file(&part);

    let total = (stat.len().max(1)).saturating_mul(2) as f64;
    let mut done: u64 = 0;
    fn bump_progress(done: &mut u64, bytes: u64, total: f64, on_progress: &dyn Fn(f64)) {
        *done += bytes;
        on_progress(((*done as f64) / total).min(0.999));
    }

    let result = (|| -> Result<String, String> {
        let mut reader = File::open(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|e| format!("cannot write {}: {e}", part.display()))?;
        let mut hasher = Digester::new(algorithm);
        let mut buf = vec![0u8; COPY_CHUNK];
        loop {
            if control.is_some_and(|c| c.is_cancelled()) {
                return Err(CANCELLED.to_string());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("cannot read {}: {e}", src.display()))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("cannot write {}: {e}", part.display()))?;
            bump_progress(&mut done, n as u64, total, on_progress);
        }
        drop(writer);
        let source_hash = hasher.digest();
        let part_stat = std::fs::metadata(&part)
            .map_err(|e| format!("cannot stat {}: {e}", part.display()))?;
        if part_stat.len() != stat.len() {
            return Err(format!(
                "The copy is {} bytes but the original is {}. Nothing was changed.",
                part_stat.len(),
                stat.len()
            ));
        }
        let done_cell = std::cell::Cell::new(done);
        let bump = |bytes: u64| {
            done_cell.set(done_cell.get() + bytes);
            on_progress(((done_cell.get() as f64) / total).min(0.999));
        };
        let copy_hash_on_disk = hash_file(&part, algorithm, control, Some(&bump))?;
        if copy_hash_on_disk != source_hash {
            return Err(format!(
                "The copy failed {} verification ({source_hash} read, {copy_hash_on_disk} on disk). The original is untouched and no copy was kept.",
                algorithm.to_uppercase()
            ));
        }
        if dest.exists() {
            return Err(format!("{dest_name} already exists in the media folder."));
        }
        std::fs::rename(&part, &dest)
            .map_err(|e| format!("cannot move {} into place: {e}", part.display()))?;
        Ok(source_hash)
    })();

    match result {
        Ok(source_hash) => {
            on_progress(1.0);
            Ok(CopyOutcome {
                dest_path: dest.to_string_lossy().into_owned(),
                sha256: if algorithm == "sha256" { source_hash.clone() } else { String::new() },
                checksum: Checksum {
                    algorithm: algorithm.to_string(),
                    value: source_hash,
                },
                size: stat.len(),
                reused: false,
                already_in_place: false,
            })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// ffmpeg probe helper (Electron probe-media.ts probeMediaFile, using the
// public media.rs parser/resolver)
// ---------------------------------------------------------------------------

fn probe_file(ffmpeg: &Path, path: &str) -> Option<MediaProbe> {
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-i", path])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let cap = output.stderr.len().min(262_144);
    let stderr = String::from_utf8_lossy(&output.stderr[..cap]);
    let probe = parse_ffmpeg_probe(&stderr);
    if probe.has_video || probe.has_audio {
        Some(probe)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Proxy ffmpeg arguments (port of proxy-args.ts buildProxyArgs)
// ---------------------------------------------------------------------------

fn escape_drawtext_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_control = false;
    for c in value.chars() {
        if (c as u32) < 0x20 {
            if !prev_control {
                out.push(' ');
            }
            prev_control = true;
            continue;
        }
        prev_control = false;
        match c {
            '\\' => out.push('/'),
            '\'' => out.push('\u{2019}'),
            ':' => out.push_str("\\:"),
            _ => out.push(c),
        }
    }
    out
}

fn drawtext_rate(fps: Option<f64>) -> String {
    let fps = match fps {
        Some(f) if f > 0.0 && f.is_finite() => f,
        _ => return "25".to_string(),
    };
    for base in [24, 30, 48, 60, 120] {
        if (fps - (base as f64 * 1000.0) / 1001.0).abs() < 0.01 {
            return format!("{}/1001", base * 1000);
        }
    }
    let rounded = (fps * 1000.0).round() / 1000.0;
    let mut s = format!("{rounded:.3}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

fn is_valid_timecode(value: &str) -> bool {
    // ^\d{2}:\d{2}:\d{2}[:;]\d{2,3}$
    let chars: Vec<char> = value.chars().collect();
    if !(11..=12).contains(&chars.len()) {
        return false;
    }
    let digit = |i: usize| chars[i].is_ascii_digit();
    digit(0)
        && digit(1)
        && chars[2] == ':'
        && digit(3)
        && digit(4)
        && chars[5] == ':'
        && digit(6)
        && digit(7)
        && (chars[8] == ':' || chars[8] == ';')
        && chars[9].is_ascii_digit()
        && (chars.len() == 11 || chars[10].is_ascii_digit())
}

fn burn_in_filters(
    profile: &ProxyProfile,
    clip_name: Option<&str>,
    start_timecode: Option<&str>,
    frame_rate: Option<f64>,
    font_file: Option<&str>,
    height: u64,
) -> Result<Vec<String>, String> {
    let burn = match &profile.burn_in {
        Some(b) if b.clip_name == Some(true) || b.timecode == Some(true) => b,
        _ => return Ok(Vec::new()),
    };
    let font_file = font_file.ok_or_else(|| "No font was found for the burn-in text on this computer.".to_string())?;
    let size = ((height as f64 / 28.0).round() as i64).max(10);
    let margin = ((size as f64 / 2.0).round() as i64).max(6);
    let common = format!(
        "fontfile='{}':expansion=none:fontsize={size}:fontcolor=white:box=1:boxcolor=black@0.55:boxborderw={}",
        escape_drawtext_value(&font_file.replace('\\', "/")),
        (size as f64 / 4.0).round() as i64
    );
    let mut out = Vec::new();
    if burn.clip_name == Some(true) {
        out.push(format!(
            "drawtext={common}:text='{}':x={margin}:y={margin}",
            escape_drawtext_value(clip_name.unwrap_or(""))
        ));
    }
    if burn.timecode == Some(true) {
        let rate = drawtext_rate(frame_rate);
        let mut start = match start_timecode {
            Some(tc) if is_valid_timecode(tc) => tc.to_string(),
            _ => "00:00:00:00".to_string(),
        };
        if !matches!(rate.as_str(), "30000/1001" | "60000/1001" | "120000/1001") {
            start = start.replacen(';', ":", 1);
        }
        out.push(format!(
            "drawtext={common}:timecode='{}':rate={rate}:x={margin}:y=h-th-{margin}",
            escape_drawtext_value(&start)
        ));
    }
    Ok(out)
}

fn intermediate_video_args(codec: &str) -> Result<(Vec<String>, &'static str), String> {
    match codec {
        "prores-proxy" => Ok((vec!["-c:v".into(), "prores_ks".into(), "-profile:v".into(), "0".into(), "-vendor".into(), "apl0".into()], "yuv422p10le")),
        "prores-lt" => Ok((vec!["-c:v".into(), "prores_ks".into(), "-profile:v".into(), "1".into(), "-vendor".into(), "apl0".into()], "yuv422p10le")),
        "prores-422" => Ok((vec!["-c:v".into(), "prores_ks".into(), "-profile:v".into(), "2".into(), "-vendor".into(), "apl0".into()], "yuv422p10le")),
        "dnxhr-lb" => Ok((vec!["-c:v".into(), "dnxhd".into(), "-profile:v".into(), "dnxhr_lb".into()], "yuv422p")),
        "dnxhr-sq" => Ok((vec!["-c:v".into(), "dnxhd".into(), "-profile:v".into(), "dnxhr_sq".into()], "yuv422p")),
        _ => Err(format!("unknown intermediate proxy codec \"{codec}\"")),
    }
}

fn build_proxy_args(spec: &ProxyArgsSpec) -> Result<Vec<String>, String> {
    let (width, height) = proxy_dimensions(spec.src_width, spec.src_height, spec.profile);
    if width == 0 || height == 0 {
        return Err("The source frame size is unknown, so a proxy cannot be sized.".to_string());
    }
    let mut chain_parts = vec![format!("scale={width}:{height}:flags=bicubic")];
    chain_parts.extend(burn_in_filters(
        spec.profile,
        spec.clip_name.as_deref(),
        spec.start_timecode.as_deref(),
        spec.frame_rate,
        spec.font_file.as_deref(),
        height,
    )?);
    let chain = chain_parts.join(",");

    let mut args: Vec<String> = ["-y", "-hide_banner", "-nostdin", "-loglevel", "error"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if spec.hwaccel {
        args.push("-hwaccel".to_string());
        args.push("auto".to_string());
    }
    args.push("-i".to_string());
    args.push(spec.src_path.clone());
    args.push("-threads".to_string());
    args.push(spec.threads.max(1).to_string());

    let strip_audio = spec.profile.audio.as_deref() == Some("strip");
    let audio_map: Vec<String> = if strip_audio {
        vec!["-an".to_string()]
    } else {
        vec!["-map".to_string(), "0:a:0?".to_string()]
    };
    let h264_video: Vec<String> = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "24", "-g", "12", "-bf", "0"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let h264_audio: Vec<String> = if strip_audio {
        Vec::new()
    } else {
        vec!["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "128k".to_string()]
    };
    let pcm_audio: Vec<String> = if strip_audio {
        Vec::new()
    } else {
        vec!["-c:a".to_string(), "pcm_s16le".to_string()]
    };

    if spec.profile.codec == "h264" {
        args.push("-vf".to_string());
        args.push(format!("{chain},format=yuv420p"));
        args.push("-map".to_string());
        args.push("0:v:0".to_string());
        args.extend(audio_map.clone());
        args.extend(h264_video);
        args.extend(h264_audio);
        args.extend(["-movflags", "+faststart", "-f", "mp4"].iter().map(|s| s.to_string()));
        args.push(spec.out_path.clone());
    } else {
        let (inter_video, pix_fmt) = intermediate_video_args(&spec.profile.codec)?;
        if let Some(preview_out) = &spec.preview_out_path {
            args.push("-filter_complex".to_string());
            args.push(format!(
                "[0:v:0]{chain},split=2[a][b];[a]format={pix_fmt}[p];[b]format=yuv420p[h]"
            ));
            args.push("-map".to_string());
            args.push("[p]".to_string());
            args.extend(audio_map.clone());
            args.extend(inter_video.clone());
            args.extend(pcm_audio.clone());
            args.extend(["-f", "mov"].iter().map(|s| s.to_string()));
            args.push(spec.out_path.clone());
            args.push("-map".to_string());
            args.push("[h]".to_string());
            args.extend(audio_map);
            args.extend(h264_video);
            args.extend(h264_audio);
            args.extend(["-movflags", "+faststart", "-f", "mp4"].iter().map(|s| s.to_string()));
            args.push(preview_out.clone());
        } else {
            args.push("-vf".to_string());
            args.push(format!("{chain},format={pix_fmt}"));
            args.push("-map".to_string());
            args.push("0:v:0".to_string());
            args.extend(audio_map);
            args.extend(inter_video);
            args.extend(pcm_audio);
            args.extend(["-f", "mov"].iter().map(|s| s.to_string()));
            args.push(spec.out_path.clone());
        }
    }
    // Machine-readable progress on stdout; stderr stays for errors.
    args.push("-progress".to_string());
    args.push("pipe:1".to_string());
    args.push("-nostats".to_string());
    Ok(args)
}

struct ProxyArgsSpec<'a> {
    src_path: String,
    out_path: String,
    preview_out_path: Option<String>,
    profile: &'a ProxyProfile,
    src_width: u64,
    src_height: u64,
    threads: u64,
    hwaccel: bool,
    clip_name: Option<String>,
    start_timecode: Option<String>,
    frame_rate: Option<f64>,
    font_file: Option<String>,
}

/// `out_time_us` / `out_time_ms` of the last progress block, in seconds
/// (`parseProgressSeconds`).
fn parse_progress_seconds(text: &str) -> Option<f64> {
    let mut best: Option<(usize, f64)> = None;
    for needle in ["out_time_us=", "out_time_ms="] {
        for (pos, _) in text.match_indices(needle) {
            let rest = &text[pos + needle.len()..];
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(micros) = digits.parse::<f64>() {
                if micros >= 0.0 && best.as_ref().map(|(p, _)| pos >= *p).unwrap_or(true) {
                    best = Some((pos, micros / 1_000_000.0));
                }
            }
        }
    }
    best.map(|(_, seconds)| seconds)
}

/// First installed font drawtext can use for the burn-in (`pickBurnInFont`).
fn pick_burn_in_font() -> Option<String> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/Menlo.ttc",
            "/System/Library/Fonts/Monaco.ttf",
            "/System/Library/Fonts/Supplemental/Courier New.ttf",
            "/System/Library/Fonts/Helvetica.ttc",
            "/Library/Fonts/Arial.ttf",
        ]
    } else if cfg!(windows) {
        &["C:/Windows/Fonts/consola.ttf", "C:/Windows/Fonts/cour.ttf", "C:/Windows/Fonts/arial.ttf"]
    } else {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
            "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        ]
    };
    candidates.iter().find(|f| Path::new(f).is_file()).map(|f| f.to_string())
}

/// Threads for a proxy encode: about a quarter of the cores per running
/// job, at least one (`proxyThreads`).
fn proxy_threads(concurrency: u32) -> u64 {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as u64;
    let divisor = if concurrency >= 2 { 4 } else { 3 };
    (cores / divisor).max(1)
}

static PART_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Remove leftover `.part` files of earlier runs of the same output that
/// have been untouched for 10 minutes (Electron also sweeps parts whose
/// owning pid is gone; see module docs).
fn sweep_stale_parts(out_dir: &Path, file_names: &[String], keep: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(out_dir) else {
        return;
    };
    let now = now_ms();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".part") || keep.contains(&name) {
            continue;
        }
        if !file_names.iter().any(|f| name.starts_with(&format!("{f}."))) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if now.saturating_sub(mtime) >= STALE_PART_MS {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn rename_overwrite(from: &Path, to: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(to); // Windows rename does not overwrite reliably.
    std::fs::rename(from, to).map_err(|e| format!("cannot move {} into place: {e}", from.display()))
}

// ---------------------------------------------------------------------------
// Job control + queue state
// ---------------------------------------------------------------------------

struct JobControl {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl JobControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            child: Mutex::new(None),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Signal cancellation and kill the running child, if any. Safe to call
    /// before the child registers: the worker polls the flag.
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
    }

    fn set_child(&self, child: Child) {
        if let Ok(mut guard) = self.child.lock() {
            *guard = Some(child);
        }
    }

    fn try_wait(&self) -> Option<Option<i32>> {
        let mut guard = self.child.lock().ok()?;
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => Some(status.code()),
                Ok(None) => None,
                Err(_) => Some(None),
            },
            None => None,
        }
    }

    fn take_child(&self) -> Option<Child> {
        self.child.lock().ok().and_then(|mut g| g.take())
    }
}

struct QueueState {
    jobs: Vec<ProxyJob>,
    controllers: HashMap<String, (Arc<JobControl>, u64)>,
    concurrency: u32,
    restored: bool,
    last_progress_at: HashMap<String, u64>,
    next_generation: u64,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            jobs: Vec::new(),
            controllers: HashMap::new(),
            concurrency: 1,
            restored: false,
            last_progress_at: HashMap::new(),
            next_generation: 1,
        }
    }
}

fn queue_lock() -> MutexGuard<'static, QueueState> {
    static QUEUE: OnceLock<Mutex<QueueState>> = OnceLock::new();
    QUEUE
        .get_or_init(|| Mutex::new(QueueState::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn queue_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("proxy-queue.json"))
}

fn load_queue_file(path: &Path) -> Vec<ProxyJob> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    if value.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Vec::new();
    }
    let Some(jobs) = value.get("jobs").filter(|j| j.is_array()) else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<ProxyJob>>(jobs.clone()).unwrap_or_default()
}

fn save_queue_file(app: &AppHandle, jobs: &[ProxyJob]) -> Result<(), String> {
    let path = queue_file_path(app)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    // Written in place: the file is tiny and only this process writes it
    // (Electron parity; a read-only profile only loses resume-after-restart).
    let payload = serde_json::json!({ "version": 1, "jobs": jobs });
    let text = serde_json::to_string(&payload).map_err(|e| format!("cannot serialise proxy queue: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn persist_locked(state: &QueueState, app: &AppHandle) {
    let _ = save_queue_file(app, &state.jobs);
}

/// Load persisted jobs once (`running` is re-queued), then persist the
/// restored state like Electron's `restore()`.
fn restore_if_needed_locked(state: &mut QueueState, app: &AppHandle) {
    if state.restored {
        return;
    }
    state.restored = true;
    if let Ok(path) = queue_file_path(app) {
        for mut job in load_queue_file(&path) {
            if job.status == "running" {
                job.status = "queued".to_string();
                job.progress = 0.0;
            }
            if job.kind != "copy" && job.kind != "proxy" {
                job.kind = "proxy".to_string();
            }
            let generation = state.next_generation;
            state.next_generation += 1;
            job.generation = generation;
            state.jobs.push(job);
        }
    }
    persist_locked(state, app);
}

fn job_id_for(project_key: &str, media_id: &str, kind: &str) -> String {
    if kind == "copy" {
        format!("{project_key}:copy:{media_id}")
    } else {
        format!("{project_key}:{media_id}")
    }
}

#[derive(Debug, Clone)]
struct ProxyJobInput {
    kind: String,
    project_key: String,
    media_id: String,
    name: Option<String>,
    src_path: String,
    out_dir: String,
    file_name: String,
    profile: ProxyProfile,
    preview_twin: bool,
    copy: Option<CopySpec>,
}

enum PendingEvent {
    Update(Box<ProxyJob>),
    Removed(String, String),
}

type StartJob = (ProxyJob, Arc<JobControl>);

/// Pick queued jobs to start under the slot limits (proxies:
/// `concurrency`, copies: 1), registering their controllers so concurrent
/// pumps cannot double-start them. Caller must drive the returned jobs.
fn pump_locked(state: &mut QueueState) -> Vec<StartJob> {
    let mut running_proxy = 0u32;
    let mut running_copy = 0u32;
    for id in state.controllers.keys() {
        if let Some(job) = state.jobs.iter().find(|j| &j.id == id) {
            if job.kind == "copy" {
                running_copy += 1;
            } else {
                running_proxy += 1;
            }
        }
    }
    let mut starts = Vec::new();
    for job in state.jobs.clone() {
        if job.status != "queued" || state.controllers.contains_key(&job.id) {
            continue;
        }
        if job.kind == "copy" {
            if running_copy >= 1 {
                continue;
            }
            running_copy += 1;
        } else {
            if running_proxy >= state.concurrency {
                continue;
            }
            running_proxy += 1;
        }
        let control = Arc::new(JobControl::new());
        state
            .controllers
            .insert(job.id.clone(), (Arc::clone(&control), job.generation));
        starts.push((job, control));
    }
    starts
}

/// Spawn worker threads for pumped jobs.
fn drive(app: &AppHandle, starts: Vec<StartJob>) {
    for (job, control) in starts {
        let app = app.clone();
        std::thread::spawn(move || run_worker(app, job, control));
    }
}

fn emit_update(app: &AppHandle, job: &ProxyJob) {
    let _ = app.emit(
        PROXY_EVENT_BRIDGE,
        ProxyQueueEvent::Update {
            job: Box::new(job.clone()),
        },
    );
    let _ = app.emit(
        &format!("ingest://{}/{}/progress", job.kind, job.id),
        IngestProgressEvent {
            id: job.id.clone(),
            project_key: job.project_key.clone(),
            media_id: job.media_id.clone(),
            kind: job.kind.clone(),
            status: job.status.clone(),
            progress: job.progress,
        },
    );
}

fn emit_removed(app: &AppHandle, id: &str, project_key: &str) {
    let _ = app.emit(
        PROXY_EVENT_BRIDGE,
        ProxyQueueEvent::Removed {
            id: id.to_string(),
            project_key: project_key.to_string(),
        },
    );
}

fn emit_terminal(app: &AppHandle, job: &ProxyJob) {
    let name = match job.status.as_str() {
        "done" => format!("ingest://{}/{}/done", job.kind, job.id),
        "failed" => format!("ingest://{}/{}/error", job.kind, job.id),
        _ => return,
    };
    let _ = app.emit(&name, job.clone());
}

fn emit_pending(app: &AppHandle, events: &[PendingEvent]) {
    for event in events {
        match event {
            PendingEvent::Update(job) => emit_update(app, job),
            PendingEvent::Removed(id, project_key) => emit_removed(app, id, project_key),
        }
    }
}

/// Queue jobs (Electron `ProxyQueue.enqueue`): a queued/running job is kept
/// unless `force` (which aborts it); a finished/failed job is replaced.
/// Returns the resulting jobs; events are emitted and workers driven here.
fn enqueue_inputs(app: &AppHandle, inputs: &[ProxyJobInput], force: bool) -> Vec<ProxyJob> {
    let mut events: Vec<PendingEvent> = Vec::new();
    let mut out: Vec<ProxyJob> = Vec::new();
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, app);
        for input in inputs {
            let id = job_id_for(&input.project_key, &input.media_id, &input.kind);
            let existing_pos = state.jobs.iter().position(|j| j.id == id);
            let mut replace = true;
            if let Some(pos) = existing_pos {
                let (existing_status, existing_job) = {
                    let existing = &state.jobs[pos];
                    (existing.status.clone(), existing.clone())
                };
                if existing_status == "queued" || existing_status == "running" {
                    if !force {
                        out.push(existing_job);
                        replace = false;
                    } else if let Some((control, _)) = state.controllers.get(&id) {
                        control.cancel();
                    }
                }
            }
            if replace {
                let generation = state.next_generation;
                state.next_generation += 1;
                let job = ProxyJob {
                    id: id.clone(),
                    kind: if input.kind == "copy" { "copy".to_string() } else { "proxy".to_string() },
                    project_key: input.project_key.clone(),
                    media_id: input.media_id.clone(),
                    name: input.name.clone(),
                    src_path: input.src_path.clone(),
                    out_dir: input.out_dir.clone(),
                    file_name: input.file_name.clone(),
                    profile: input.profile.clone(),
                    preview_twin: input.preview_twin,
                    copy: input.copy.clone(),
                    status: "queued".to_string(),
                    progress: 0.0,
                    error: None,
                    result: None,
                    copy_result: None,
                    attempts: 0,
                    enqueued_at: Some(now_ms()),
                    finished_at: None,
                    generation,
                };
                if let Some(pos) = existing_pos {
                    state.jobs[pos] = job.clone();
                } else {
                    state.jobs.push(job.clone());
                }
                events.push(PendingEvent::Update(Box::new(job.clone())));
                out.push(job);
            }
        }
        persist_locked(&state, app);
        pump_locked(&mut state)
    };
    emit_pending(app, &events);
    drive(app, starts);
    out
}

fn report_progress(app: &AppHandle, job_id: &str, generation: u64, fraction: f64) {
    let mut emit_job: Option<ProxyJob> = None;
    {
        let mut state = queue_lock();
        let Some(pos) = state
            .jobs
            .iter()
            .position(|j| j.id == job_id && j.generation == generation)
        else {
            return;
        };
        if state.jobs[pos].status != "running" {
            return;
        }
        let clamped = fraction.clamp(0.0, 1.0);
        if clamped == state.jobs[pos].progress {
            return;
        }
        state.jobs[pos].progress = clamped;
        let at = now_ms();
        let last = state.last_progress_at.get(job_id).copied().unwrap_or(0);
        if at.saturating_sub(last) >= PROGRESS_INTERVAL_MS || clamped >= 1.0 {
            state.last_progress_at.insert(job_id.to_string(), at);
            emit_job = Some(state.jobs[pos].clone());
        }
    }
    if let Some(job) = emit_job {
        emit_update(app, &job);
    }
}

enum Outcome {
    Proxy(Result<ProxyJobResult, String>),
    Copy(Result<CopyJobResult, String>),
}

fn copy_follow_up_input(job: &ProxyJob) -> Option<ProxyJobInput> {
    if job.kind != "copy" || job.status != "done" {
        return None;
    }
    let copy_result = job.copy_result.as_ref()?;
    let follow_up = job.copy.as_ref()?.follow_up.as_ref()?;
    let src = copy_result.dest_path.clone();
    let name = job
        .name
        .clone()
        .unwrap_or_else(|| Path::new(&src).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    Some(ProxyJobInput {
        kind: "proxy".to_string(),
        project_key: job.project_key.clone(),
        media_id: job.media_id.clone(),
        name: Some(name.clone()),
        src_path: src.clone(),
        out_dir: proxy_out_dir(&follow_up.profile, &follow_up.proxy_dir, &src, ""),
        file_name: proxy_file_name(&job.media_id, &name, &follow_up.profile),
        profile: follow_up.profile.clone(),
        preview_twin: follow_up.preview_twin,
        copy: None,
    })
}

fn finish_worker(app: &AppHandle, snapshot: &ProxyJob, outcome: Outcome) {
    let mut emit_job: Option<ProxyJob> = None;
    let mut removed: Option<(String, String)> = None;
    let mut follow_up: Option<ProxyJobInput> = None;
    let starts = {
        let mut state = queue_lock();
        if matches!(state.controllers.get(&snapshot.id), Some((_, g)) if *g == snapshot.generation) {
            state.controllers.remove(&snapshot.id);
        }
        let pos = state
            .jobs
            .iter()
            .position(|j| j.id == snapshot.id && j.generation == snapshot.generation);
        if let Some(pos) = pos {
            let stop = matches!(&outcome, Outcome::Proxy(Err(e)) | Outcome::Copy(Err(e)) if e.as_str() == CANCELLED);
            if stop {
                let job = state.jobs.remove(pos);
                removed = Some((job.id.clone(), job.project_key.clone()));
            } else {
                let job = &mut state.jobs[pos];
                match outcome {
                    Outcome::Proxy(Ok(result)) => {
                        job.status = "done".to_string();
                        job.progress = 1.0;
                        job.result = Some(result);
                        job.copy_result = None;
                        job.error = None;
                        job.finished_at = Some(now_ms());
                    }
                    Outcome::Copy(Ok(result)) => {
                        job.status = "done".to_string();
                        job.progress = 1.0;
                        job.copy_result = Some(result);
                        job.result = None;
                        job.error = None;
                        job.finished_at = Some(now_ms());
                    }
                    Outcome::Proxy(Err(error)) | Outcome::Copy(Err(error)) => {
                        job.status = "failed".to_string();
                        job.error = Some(error);
                        job.finished_at = Some(now_ms());
                    }
                }
                emit_job = Some(job.clone());
                if job.kind == "copy" && job.status == "done" {
                    follow_up = copy_follow_up_input(job);
                }
            }
        }
        persist_locked(&state, app);
        pump_locked(&mut state)
    };
    if let Some(job) = &emit_job {
        emit_update(app, job);
        emit_terminal(app, job);
    }
    if let Some((id, project_key)) = &removed {
        emit_removed(app, id, project_key);
    }
    if let Some(input) = follow_up {
        enqueue_inputs(app, &[input], true);
    }
    drive(app, starts);
}

fn run_worker(app: AppHandle, snapshot: ProxyJob, control: Arc<JobControl>) {
    // Mark running (attempts += 1) unless the job vanished or was replaced.
    let mut started: Option<ProxyJob> = None;
    {
        let mut state = queue_lock();
        if !control.is_cancelled() {
            if let Some(job) = state
                .jobs
                .iter_mut()
                .find(|j| j.id == snapshot.id && j.generation == snapshot.generation)
            {
                job.status = "running".to_string();
                job.progress = 0.0;
                job.attempts += 1;
                job.error = None;
                started = Some(job.clone());
            }
        }
        if started.is_some() {
            persist_locked(&state, &app);
        }
    }
    let Some(running_job) = started else {
        let outcome = if snapshot.kind == "copy" {
            Outcome::Copy(Err(CANCELLED.to_string()))
        } else {
            Outcome::Proxy(Err(CANCELLED.to_string()))
        };
        finish_worker(&app, &snapshot, outcome);
        return;
    };
    emit_update(&app, &running_job);

    let outcome = if snapshot.kind == "copy" {
        let app_progress = app.clone();
        let job_id = snapshot.id.clone();
        let generation = snapshot.generation;
        let on_progress = move |fraction: f64| {
            report_progress(&app_progress, &job_id, generation, fraction);
        };
        match run_copy_job(&snapshot, &on_progress, &control) {
            Ok(result) => Outcome::Copy(Ok(result)),
            Err(error) => Outcome::Copy(Err(error)),
        }
    } else {
        let app_progress = app.clone();
        let job_id = snapshot.id.clone();
        let generation = snapshot.generation;
        let concurrency = {
            let state = queue_lock();
            state.concurrency
        };
        match run_proxy_job(&app, &snapshot, concurrency, &control, &|fraction| {
            report_progress(&app_progress, &job_id, generation, fraction);
        }) {
            Ok(result) => Outcome::Proxy(Ok(result)),
            Err(error) => Outcome::Proxy(Err(error)),
        }
    };
    finish_worker(&app, &snapshot, outcome);
}

fn run_copy_job(
    job: &ProxyJob,
    on_progress: &dyn Fn(f64),
    control: &JobControl,
) -> Result<CopyJobResult, String> {
    let algorithm = job
        .copy
        .as_ref()
        .map(|c| c.algorithm.clone())
        .unwrap_or_else(|| "sha256".to_string());
    let result = copy_into_folder(&job.src_path, &job.out_dir, &algorithm, on_progress, Some(control), true)?;
    Ok(CopyJobResult {
        reused: result.reused || result.already_in_place,
        dest_path: result.dest_path,
        size: result.size,
        checksum: result.checksum,
    })
}

// ---------------------------------------------------------------------------
// Proxy runner (port of proxy-runner.ts runProxyJob / runFfmpeg)
// ---------------------------------------------------------------------------

/// Run one ffmpeg encode, streaming `-progress` seconds to `on_seconds`.
/// Returns `(exit_code, stderr_tail)`; `Err(CANCELLED)` when cancelled,
/// `Err(message)` on spawn failure.
fn run_ffmpeg_encode(
    ffmpeg: &Path,
    args: &[String],
    control: &JobControl,
    on_seconds: &mut dyn FnMut(f64),
) -> Result<(Option<i32>, String), String> {
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "could not run ffmpeg at {}: {e} (set OPENEDITOR_FFMPEG_PATH, bundle the ffmpeg sidecar, or run from the dev tree)",
                ffmpeg.display()
            )
        })?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let (progress_tx, progress_rx) = mpsc::channel::<f64>();
    let stdout_thread = std::thread::spawn(move || {
        let mut tail: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        if let Some(pipe) = stdout_pipe.as_mut() {
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        tail.extend_from_slice(&buf[..n]);
                        if tail.len() > 4096 {
                            let excess = tail.len() - 4096;
                            tail.drain(..excess);
                        }
                        let text = String::from_utf8_lossy(&tail).into_owned();
                        if let Some(seconds) = parse_progress_seconds(&text) {
                            let _ = progress_tx.send(seconds);
                        }
                    }
                }
            }
        }
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut captured: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        if let Some(pipe) = stderr_pipe.as_mut() {
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        captured.extend_from_slice(&buf[..n]);
                        if captured.len() > 8192 {
                            let excess = captured.len() - 8192;
                            captured.drain(..excess);
                        }
                    }
                }
            }
        }
        String::from_utf8_lossy(&captured).into_owned()
    });

    control.set_child(child);

    let exit_code: Option<i32>;
    loop {
        while let Ok(seconds) = progress_rx.try_recv() {
            on_seconds(seconds);
        }
        if control.is_cancelled() {
            if let Ok(mut guard) = control.child.lock() {
                if let Some(child) = guard.as_mut() {
                    let _ = child.kill();
                }
            }
        }
        match control.try_wait() {
            Some(code) => {
                exit_code = code;
                break;
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }
    if let Some(mut child) = control.take_child() {
        let _ = child.wait();
    }
    let _ = stdout_thread.join();
    while let Ok(seconds) = progress_rx.try_recv() {
        on_seconds(seconds);
    }
    let stderr = stderr_thread.join().unwrap_or_default();

    if control.is_cancelled() {
        Err(CANCELLED.to_string())
    } else {
        Ok((exit_code, stderr))
    }
}

fn run_proxy_job(
    app: &AppHandle,
    job: &ProxyJob,
    concurrency: u32,
    control: &JobControl,
    on_progress: &dyn Fn(f64),
) -> Result<ProxyJobResult, String> {
    let src_stat = std::fs::metadata(&job.src_path).ok();
    if !src_stat.as_ref().is_some_and(|m| m.is_file()) {
        return Err("The full-resolution file is missing, so the proxy cannot be built.".to_string());
    }
    let ffmpeg = resolve_ffmpeg(app);
    let probe = probe_file(&ffmpeg, &job.src_path);
    if control.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    let probe = match probe {
        Some(p) if p.has_video && p.width.is_some() && p.height.is_some() => p,
        _ => return Err("ffmpeg could not read a video stream from this file.".to_string()),
    };
    std::fs::create_dir_all(&job.out_dir)
        .map_err(|e| format!("cannot create {}: {e}", job.out_dir))?;
    let out_dir = PathBuf::from(&job.out_dir);
    let out_path = out_dir.join(&job.file_name);
    let intermediate = job.profile.codec != "h264";
    let preview_path = if intermediate && job.preview_twin {
        Some(out_dir.join(preview_twin_name(&job.file_name)))
    } else {
        None
    };
    // Every run writes its own `.part` name: a cancelled run that is still
    // winding down must never delete the file a newer run is writing.
    let token = format!("{}-{}", std::process::id(), PART_COUNTER.fetch_add(1, Ordering::SeqCst));
    let part = PathBuf::from(format!("{}.{token}.part", out_path.to_string_lossy()));
    let preview_part = preview_path
        .as_ref()
        .map(|p| PathBuf::from(format!("{}.{token}.part", p.to_string_lossy())));
    let cleanup = |part: &Path, preview_part: &Option<PathBuf>| {
        let _ = std::fs::remove_file(part);
        if let Some(pp) = preview_part {
            let _ = std::fs::remove_file(pp);
        }
    };

    let mut sweep_names = vec![job.file_name.clone()];
    if let Some(pp) = &preview_path {
        sweep_names.push(pp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    }
    let mut keep: HashSet<String> = HashSet::new();
    keep.insert(part.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    if let Some(pp) = &preview_part {
        keep.insert(pp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    }
    sweep_stale_parts(&out_dir, &sweep_names, &keep);

    let burn_in = matches!(&job.profile.burn_in, Some(b) if b.clip_name == Some(true) || b.timecode == Some(true));
    let font_file = if burn_in { pick_burn_in_font() } else { None };
    if burn_in && font_file.is_none() {
        return Err("No font was found for the burn-in text on this computer. Turn burn-in off for this preset.".to_string());
    }
    let duration = probe.duration.filter(|d| *d > 0.0).unwrap_or(0.0);

    let result = (|| -> Result<(), String> {
        let attempt = |hwaccel: bool, part: &Path, preview_part: &Option<PathBuf>| -> Result<(Option<i32>, String), String> {
            let args = build_proxy_args(&ProxyArgsSpec {
                src_path: job.src_path.clone(),
                out_path: part.to_string_lossy().into_owned(),
                preview_out_path: preview_part.as_ref().map(|p| p.to_string_lossy().into_owned()),
                profile: &job.profile,
                src_width: probe.width.unwrap_or(0),
                src_height: probe.height.unwrap_or(0),
                threads: proxy_threads(concurrency),
                hwaccel,
                clip_name: if burn_in { Some(job.name.clone().unwrap_or_else(|| Path::new(&job.src_path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())) } else { None },
                start_timecode: if burn_in { probe.start_timecode.clone() } else { None },
                frame_rate: if burn_in { probe.frame_rate } else { None },
                font_file: font_file.clone(),
            })?;
            run_ffmpeg_encode(&ffmpeg, &args, control, &mut |seconds| {
                if duration > 0.0 {
                    on_progress((seconds / duration).min(0.99));
                }
            })
        };

        let mut encode = attempt(true, &part, &preview_part)?;
        // Hardware decode can fail on odd streams: retry once in software
        // (never after a cancel).
        if encode.0 != Some(0) && !control.is_cancelled() {
            cleanup(&part, &preview_part);
            encode = attempt(false, &part, &preview_part)?;
        }
        if encode.0 != Some(0) {
            let mut tail: Vec<&str> = encode.1.trim().lines().rev().take(2).collect();
            tail.reverse();
            let tail_text = tail.join(" ");
            return Err(format!(
                "ffmpeg exited with code {}: {tail_text}",
                encode.0.map(|c| c.to_string()).unwrap_or_else(|| "null".to_string())
            ));
        }
        rename_overwrite(&part, &out_path)?;
        if let (Some(pp), Some(preview)) = (&preview_part, &preview_path) {
            rename_overwrite(pp, preview)?;
        }
        Ok(())
    })();

    if let Err(error) = result {
        cleanup(&part, &preview_part);
        return Err(error);
    }

    let out = probe_file(&ffmpeg, &out_path.to_string_lossy());
    let stat = std::fs::metadata(&out_path).map_err(|e| format!("cannot stat {}: {e}", out_path.display()))?;
    let out_probe = match out {
        Some(p) if p.has_video && p.width.is_some() && p.height.is_some() => p,
        _ => return Err("The finished proxy could not be read back.".to_string()),
    };
    on_progress(1.0);
    let codec = out_probe.video_codec.unwrap_or_else(|| {
        if job.profile.codec.starts_with("prores") {
            "prores".to_string()
        } else if job.profile.codec.starts_with("dnxhr") {
            "dnxhd".to_string()
        } else {
            "h264".to_string()
        }
    });
    Ok(ProxyJobResult {
        out_path: out_path.to_string_lossy().into_owned(),
        preview_path: preview_path.map(|p| p.to_string_lossy().into_owned()),
        width: out_probe.width.unwrap_or(0),
        height: out_probe.height.unwrap_or(0),
        duration: out_probe.duration.unwrap_or(duration),
        frame_rate: out_probe.frame_rate.or(probe.frame_rate).unwrap_or(0.0),
        codec,
        file_size: stat.len(),
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `ingest.resolveFolders` — where a project's proxies and copied media live.
#[tauri::command]
pub fn ingest_resolve_folders(
    app: AppHandle,
    project_id: String,
    project_path: Option<String>,
    config: Option<IngestConfig>,
) -> Result<IngestFolders, String> {
    validate_project(&project_id, &config)?;
    folders_for(&app, &project_id, &project_path, &config)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyEnqueueItem {
    pub media_id: String,
    pub name: String,
    pub src_path: String,
    pub profile: ProxyProfile,
    pub preview_twin: bool,
}

/// `ingest.enqueueProxies` — queue proxy builds for the given items.
#[tauri::command]
pub fn ingest_proxy_enqueue(
    app: AppHandle,
    project_id: String,
    project_path: Option<String>,
    config: Option<IngestConfig>,
    items: Vec<ProxyEnqueueItem>,
    force: Option<bool>,
) -> Result<Vec<ProxyJob>, String> {
    validate_project(&project_id, &config)?;
    if items.is_empty() || items.len() > MAX_ITEMS {
        return Err(format!("items must contain 1..{MAX_ITEMS} entries"));
    }
    for item in &items {
        if item.media_id.is_empty() || item.name.is_empty() || item.src_path.is_empty() {
            return Err("each item needs a mediaId, name and srcPath".to_string());
        }
        validate_profile(&item.profile)?;
    }
    let folders = folders_for(&app, &project_id, &project_path, &config)?;
    if let Some(concurrency) = config.as_ref().and_then(|c| c.concurrency) {
        let mut state = queue_lock();
        state.concurrency = clamp_concurrency(concurrency);
    }
    let inputs: Vec<ProxyJobInput> = items
        .iter()
        .map(|item| ProxyJobInput {
            kind: "proxy".to_string(),
            project_key: project_id.clone(),
            media_id: item.media_id.clone(),
            name: Some(item.name.clone()),
            src_path: item.src_path.clone(),
            out_dir: proxy_out_dir(&item.profile, &folders.proxy_dir, &item.src_path, &folders.project_dir),
            file_name: proxy_file_name(&item.media_id, &item.name, &item.profile),
            profile: item.profile.clone(),
            preview_twin: item.preview_twin,
            copy: None,
        })
        .collect();
    Ok(enqueue_inputs(&app, &inputs, force.unwrap_or(false)))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyEnqueueItem {
    pub media_id: String,
    pub name: String,
    pub src_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThenProxies {
    pub profile: ProxyProfile,
    pub preview_twin: bool,
}

/// `ingest.enqueueCopies` — queue verified copies into the project's Media
/// folder as background jobs (optionally followed by proxies).
#[tauri::command]
pub fn ingest_copy_enqueue(
    app: AppHandle,
    project_id: String,
    project_path: Option<String>,
    config: Option<IngestConfig>,
    items: Vec<CopyEnqueueItem>,
    algorithm: Option<String>,
    then_proxies: Option<ThenProxies>,
) -> Result<Vec<ProxyJob>, String> {
    validate_project(&project_id, &config)?;
    if items.is_empty() || items.len() > MAX_ITEMS {
        return Err(format!("items must contain 1..{MAX_ITEMS} entries"));
    }
    for item in &items {
        if item.media_id.is_empty() || item.name.is_empty() || item.src_path.is_empty() {
            return Err("each item needs a mediaId, name and srcPath".to_string());
        }
    }
    if let Some(algo) = &algorithm {
        validate_algorithm(algo)?;
    }
    if let Some(tp) = &then_proxies {
        validate_profile(&tp.profile)?;
    }
    let folders = folders_for(&app, &project_id, &project_path, &config)?;
    if !folders.project_saved {
        return Err("Save the project first so its Media folder has a home.".to_string());
    }
    let algorithm = algorithm.unwrap_or_else(|| "sha256".to_string());
    let job_profile = then_proxies
        .as_ref()
        .map(|tp| tp.profile.clone())
        .or_else(|| config.as_ref().and_then(|c| c.proxy_profile.clone()))
        .unwrap_or(ProxyProfile {
            codec: "h264".to_string(),
            size: "half".to_string(),
            custom_width: None,
            audio: None,
            burn_in: None,
            destination: None,
        });
    let inputs: Vec<ProxyJobInput> = items
        .iter()
        .map(|item| ProxyJobInput {
            kind: "copy".to_string(),
            project_key: project_id.clone(),
            media_id: item.media_id.clone(),
            name: Some(item.name.clone()),
            src_path: item.src_path.clone(),
            out_dir: folders.media_dir.clone(),
            file_name: item.name.clone(),
            profile: then_proxies
                .as_ref()
                .map(|tp| tp.profile.clone())
                .unwrap_or_else(|| job_profile.clone()),
            preview_twin: then_proxies.as_ref().map(|tp| tp.preview_twin).unwrap_or(false),
            copy: Some(CopySpec {
                algorithm: algorithm.clone(),
                follow_up: then_proxies.as_ref().map(|tp| CopyFollowUp {
                    profile: tp.profile.clone(),
                    preview_twin: tp.preview_twin,
                    proxy_dir: folders.proxy_dir.clone(),
                }),
            }),
        })
        .collect();
    Ok(enqueue_inputs(&app, &inputs, false))
}

/// `ingest.listProxyJobs` — jobs belonging to one project.
#[tauri::command]
pub fn ingest_proxy_list(app: AppHandle, project_id: String) -> Result<Vec<ProxyJob>, String> {
    if project_id.is_empty() {
        return Err("projectId must not be empty".to_string());
    }
    let (jobs, starts) = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        let jobs = state
            .jobs
            .iter()
            .filter(|job| job.project_key == project_id)
            .cloned()
            .collect();
        let starts = pump_locked(&mut state);
        (jobs, starts)
    };
    drive(&app, starts);
    Ok(jobs)
}

fn validate_ids(ids: &[String]) -> Result<(), String> {
    if ids.len() > MAX_IDS {
        return Err(format!("ids must contain at most {MAX_IDS} entries"));
    }
    if ids.iter().any(|id| id.is_empty()) {
        return Err("ids must not contain empty entries".to_string());
    }
    Ok(())
}

/// `ingest.cancelProxyJobs` — cancel queued or running jobs; they disappear.
#[tauri::command]
pub fn ingest_proxy_cancel(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    validate_ids(&ids)?;
    let mut events: Vec<PendingEvent> = Vec::new();
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        for id in &ids {
            let Some(pos) = state.jobs.iter().position(|j| &j.id == id) else {
                continue;
            };
            if state.jobs[pos].status == "done" {
                continue;
            }
            if let Some((control, _)) = state.controllers.remove(id) {
                control.cancel();
            }
            let job = state.jobs.remove(pos);
            events.push(PendingEvent::Removed(job.id.clone(), job.project_key.clone()));
        }
        persist_locked(&state, &app);
        pump_locked(&mut state)
    };
    emit_pending(&app, &events);
    drive(&app, starts);
    Ok(())
}

/// `ingest.retryFailedProxyJobs` — put every failed job of a project back
/// in the queue.
#[tauri::command]
pub fn ingest_proxy_retry_failed(app: AppHandle, project_id: String) -> Result<Vec<ProxyJob>, String> {
    if project_id.is_empty() {
        return Err("projectId must not be empty".to_string());
    }
    let mut events: Vec<PendingEvent> = Vec::new();
    let mut retried: Vec<ProxyJob> = Vec::new();
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        for job in state.jobs.iter_mut() {
            if job.project_key != project_id || job.status != "failed" {
                continue;
            }
            job.status = "queued".to_string();
            job.progress = 0.0;
            job.error = None;
            job.finished_at = None;
            retried.push(job.clone());
            events.push(PendingEvent::Update(Box::new(job.clone())));
        }
        persist_locked(&state, &app);
        pump_locked(&mut state)
    };
    emit_pending(&app, &events);
    drive(&app, starts);
    Ok(retried)
}

/// `ingest.ackProxyJobs` — the renderer has linked a finished job; the job
/// can go. (Silent, no `removed` event, like Electron.)
#[tauri::command]
pub fn ingest_proxy_ack(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    validate_ids(&ids)?;
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        state
            .jobs
            .retain(|job| !(ids.contains(&job.id) && (job.status == "done" || job.status == "failed")));
        persist_locked(&state, &app);
        pump_locked(&mut state)
    };
    drive(&app, starts);
    Ok(())
}

/// `ingest.setProxyConcurrency` — 1 or 2 proxies at a time.
#[tauri::command]
pub fn ingest_proxy_set_concurrency(app: AppHandle, concurrency: u32) -> Result<(), String> {
    if concurrency != 1 && concurrency != 2 {
        return Err("concurrency must be 1 or 2".to_string());
    }
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        state.concurrency = clamp_concurrency(concurrency);
        pump_locked(&mut state)
    };
    drive(&app, starts);
    Ok(())
}

static COPY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn copy_lock() -> &'static Mutex<()> {
    COPY_LOCK.get_or_init(|| Mutex::new(()))
}

/// `ingest.copyToProject` — verified copy of one file into the project's
/// Media folder, reporting `{requestId, progress}` on
/// `openreel:ingest:copyProgress`. Copies run one at a time.
#[tauri::command]
pub async fn ingest_copy_to_project(
    app: AppHandle,
    project_id: String,
    project_path: Option<String>,
    config: Option<IngestConfig>,
    request_id: String,
    src_path: String,
    algorithm: Option<String>,
) -> Result<CopyResult, String> {
    validate_project(&project_id, &config)?;
    if request_id.is_empty() || char_len(&request_id) > 100 {
        return Err("requestId must be 1..100 characters".to_string());
    }
    if src_path.is_empty() {
        return Err("srcPath must not be empty".to_string());
    }
    let algorithm = algorithm
        .or_else(|| config.as_ref().and_then(|c| c.checksum.clone()))
        .unwrap_or_else(|| "sha256".to_string());
    validate_algorithm(&algorithm)?;
    let folders = folders_for(&app, &project_id, &project_path, &config)?;
    if !folders.project_saved {
        return Err("Save the project first so its Media folder has a home.".to_string());
    }
    let media_dir = folders.media_dir.clone();
    let progress_app = app.clone();
    let progress_request = request_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = copy_lock().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let outcome = copy_into_folder(
            &src_path,
            &media_dir,
            &algorithm,
            &move |progress: f64| {
                let _ = progress_app.emit(
                    COPY_PROGRESS_EVENT_BRIDGE,
                    CopyProgressEvent {
                        request_id: progress_request.clone(),
                        progress,
                    },
                );
            },
            None,
            false,
        )?;
        Ok::<CopyResult, String>(CopyResult {
            dest_path: outcome.dest_path,
            sha256: outcome.sha256,
            checksum: outcome.checksum,
            size: outcome.size,
            already_in_place: outcome.already_in_place,
        })
    })
    .await
    .map_err(|e| format!("copy task failed: {e}"))?
}

/// `ingest.pickFolder` — native folder picker (dialog plugin, off the main
/// thread like Electron's `withNativeDialog`).
#[tauri::command]
pub async fn ingest_pick_folder(
    app: AppHandle,
    title: Option<String>,
    default_path: Option<String>,
) -> Result<Option<String>, String> {
    if let Some(title) = &title {
        if char_len(title) > 200 {
            return Err("title must be at most 200 characters".to_string());
        }
    }
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<String>, String> {
        let dialog = handle.dialog();
        let mut builder = dialog.file();
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            builder = builder.set_title(title);
        }
        if let Some(dir) = default_path.filter(|d| !d.is_empty()) {
            let dir = PathBuf::from(dir);
            // Electron's `defaultPath` may name a file; a folder dialog
            // then opens in that file's folder.
            let is_file = dir.is_file();
            let start = if is_file {
                dir.parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| dir.clone())
            } else {
                dir
            };
            builder = builder.set_directory(start);
        }
        match builder.blocking_pick_folder() {
            Some(path) => match path.into_path() {
                Ok(p) => Ok(Some(p.to_string_lossy().into_owned())),
                Err(e) => Err(e.to_string()),
            },
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("folder picker failed: {e}"))?
}

// ---------------------------------------------------------------------------
// Folder scan for relinking (port of relink-scan.ts + the name keys in
// desktop-ingest.ts / proxy-workflow.ts / proxy-attach.ts)
// ---------------------------------------------------------------------------

const SCAN_MEDIA_EXTENSIONS: &[&str] = &[
    ".mp4", ".m4v", ".mov", ".mkv", ".webm", ".avi", ".mxf", ".mts", ".m2ts", ".ts", ".mpg", ".mpeg",
    ".3gp", ".wmv", ".flv", ".ogv", ".mp3", ".wav", ".aac", ".m4a", ".flac", ".ogg", ".opus", ".aif",
    ".aiff", ".wma", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif", ".tiff", ".heic", ".avif",
];

/// `stemOf` (proxy-attach.ts): basename without extension, not trimmed.
fn stem_of(file_name: &str) -> String {
    let base = base_name(file_name);
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[..dot].to_string(),
        _ => base.to_string(),
    }
}

/// `clipNameKey`.
fn clip_name_key(name: &str) -> String {
    stem_of(name).to_lowercase()
}

/// `stemKey` in media mode (`relinkNameKey(name, false)`).
fn stem_key(file_name: &str) -> String {
    stem_of(file_name).trim().to_lowercase()
}

/// `proxyMatchKey`: lower-case stem with any `_proxy`-style suffix removed.
fn proxy_match_key(file_name: &str) -> String {
    let stem = stem_of(file_name);
    let lower = stem.to_lowercase();
    for suffix in ["proxy", "prx", "lowres", "low-res", "lr"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            let trimmed = stripped.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-'));
            return trimmed.trim().to_string();
        }
    }
    lower.trim().to_string()
}

fn is_proxy_size_token(segment: &str) -> bool {
    matches!(segment, "half" | "quarter" | "720p" | "1080p" | "full")
        || (segment.len() > 1
            && segment.starts_with('w')
            && segment[1..].chars().all(|c| c.is_ascii_digit()))
}

fn is_proxy_tag(segment: &str) -> bool {
    matches!(segment, "lt" | "422" | "sq" | "lb" | "bn" | "tc" | "na")
}

/// `-[a-z0-9]{1,8}_<TOKEN>$` removal from `relinkNameKey(name, true)`, plus
/// the `.preview.<ext>` normalisation that runs before `proxyMatchKey`.
fn relink_proxy_key(file_name: &str) -> String {
    // `name.replace(/\.preview(\.[a-z0-9]+)$/i, "$1")` — done on the
    // lower-cased string (the key is lower-cased downstream anyway, and
    // this keeps byte indices in one string).
    let lower = file_name.to_lowercase();
    let normalized = match lower.rfind(".preview.") {
        Some(pos) => {
            let ext = &lower[pos + ".preview.".len()..];
            if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                format!("{}{}", &lower[..pos], &lower[pos + ".preview".len()..])
            } else {
                lower.clone()
            }
        }
        None => lower.clone(),
    };
    let key = proxy_match_key(&normalized);
    // Find the last `_<token>` whose token matches the proxy-name grammar
    // and whose preceding `-<id>` is 1..8 alphanumerics.
    if let Some(uscore) = key.rfind('_') {
        let token = &key[uscore + 1..];
        let segments: Vec<&str> = token.split('-').collect();
        let token_ok = !segments.is_empty()
            && is_proxy_size_token(segments[0])
            && segments[1..].iter().all(|s| is_proxy_tag(s));
        if token_ok {
            if let Some(dash) = key[..uscore].rfind('-') {
                let id_part = &key[dash + 1..uscore];
                if !id_part.is_empty()
                    && id_part.chars().count() <= 8
                    && id_part.chars().all(|c| c.is_ascii_alphanumeric())
                {
                    return key[..dash].to_string();
                }
            }
        }
    }
    key
}

/// `compileProxyPattern`: `(prefix, suffix)` lower-cased around the single
/// `{name}` placeholder; errors mirror the Electron messages.
fn compile_proxy_pattern(template: &str) -> Result<(String, String), String> {
    let trimmed = template.trim();
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err("A proxy name pattern is a file name, not a path.".to_string());
    }
    let parts: Vec<&str> = trimmed.split("{name}").collect();
    if parts.len() != 2 {
        return Err("A proxy name pattern needs exactly one {name}, for example {name}_proxy.".to_string());
    }
    Ok((parts[0].to_lowercase(), parts[1].to_lowercase()))
}

fn pattern_key_of(file_name: &str, prefix: &str, suffix: &str) -> Option<String> {
    let mut stem = stem_of(file_name).to_lowercase();
    if let Some(stripped) = stem.strip_suffix(".preview") {
        stem = stripped.to_string();
    }
    if stem.len() <= prefix.len() + suffix.len() {
        return None;
    }
    if !stem.starts_with(prefix) || !stem.ends_with(suffix) {
        return None;
    }
    Some(stem[prefix.len()..stem.len() - suffix.len()].trim().to_string())
}

struct ScanMatcher {
    wanted: HashSet<String>,
    pattern: Option<(String, String)>,
    proxy_mode: bool,
}

impl ScanMatcher {
    fn candidate_key(&self, file_name: &str) -> Option<String> {
        match &self.pattern {
            Some((prefix, suffix)) => pattern_key_of(file_name, prefix, suffix),
            None => Some(if self.proxy_mode {
                relink_proxy_key(file_name)
            } else {
                stem_key(file_name)
            }),
        }
    }
}

fn is_preview_twin_name(file_name: &str) -> bool {
    // /\.preview\.[a-z0-9]+$/i
    let lower = file_name.to_lowercase();
    match lower.rfind(".preview.") {
        Some(pos) => {
            let ext = &lower[pos + ".preview.".len()..];
            !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}

struct ScanState {
    visited: u64,
    truncated: bool,
    found: Vec<(String, String, u64)>,
}

fn scan_walk(dir: &Path, depth: usize, matcher: &ScanMatcher, state: &mut ScanState) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        if file_type.is_dir() {
            // Symlinks are not followed (entry.file_type does not follow).
            if depth >= SCAN_MAX_DEPTH {
                state.truncated = true;
            } else {
                scan_walk(&full, depth + 1, matcher, state);
            }
        } else if file_type.is_file() {
            state.visited += 1;
            if state.visited > SCAN_MAX_VISITED {
                state.truncated = true;
                return;
            }
            let lower_name = name.to_lowercase();
            let has_media_ext = SCAN_MEDIA_EXTENSIONS
                .iter()
                .any(|ext| lower_name.ends_with(ext));
            if !has_media_ext {
                continue;
            }
            if matcher.proxy_mode && is_preview_twin_name(&name) {
                continue;
            }
            let Some(key) = matcher.candidate_key(&name) else {
                continue;
            };
            if !matcher.wanted.contains(&key) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&full) {
                state.found.push((full.to_string_lossy().into_owned(), name, meta.len()));
            }
        }
    }
}

fn scan_folder_inner(
    ffmpeg: &Path,
    root: &str,
    names: &[String],
    mode: &str,
    proxy_pattern: Option<&str>,
) -> Result<ScanResult, String> {
    let proxy_mode = mode == "proxy";
    let pattern = if proxy_mode {
        match proxy_pattern.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(compile_proxy_pattern(p)?),
            None => None,
        }
    } else {
        None
    };
    let wanted: HashSet<String> = names
        .iter()
        .map(|name| match &pattern {
            Some(_) => clip_name_key(name),
            None => {
                if proxy_mode {
                    relink_proxy_key(name)
                } else {
                    stem_key(name)
                }
            }
        })
        .collect();
    let matcher = ScanMatcher {
        wanted,
        pattern,
        proxy_mode,
    };
    let mut state = ScanState {
        visited: 0,
        truncated: false,
        found: Vec::new(),
    };
    scan_walk(&resolve_lexical(Path::new(root)), 0, &matcher, &mut state);

    // Only files whose name matches are probed, so a big drive is walked
    // but not decoded.
    let mut candidates = Vec::new();
    for (path, name, size) in state.found {
        let probe = probe_file(ffmpeg, &path);
        candidates.push(ScanCandidate {
            path,
            name,
            size: Some(size),
            duration: probe.as_ref().and_then(|p| p.duration),
            frame_rate: probe.as_ref().and_then(|p| p.frame_rate),
            width: probe.as_ref().and_then(|p| p.width),
            height: probe.as_ref().and_then(|p| p.height),
        });
    }
    Ok(ScanResult {
        candidates,
        visited: state.visited,
        truncated: state.truncated,
    })
}

/// `ingest.scanFolder` — recursive search for media/proxy files by name.
#[tauri::command]
pub async fn ingest_scan_folder(
    app: AppHandle,
    root: String,
    names: Vec<String>,
    mode: String,
    proxy_pattern: Option<String>,
) -> Result<ScanResult, String> {
    if root.is_empty() {
        return Err("root must not be empty".to_string());
    }
    if names.is_empty() || names.len() > MAX_STAT_NAMES {
        return Err(format!("names must contain 1..{MAX_STAT_NAMES} entries"));
    }
    if names.iter().any(|n| n.is_empty()) {
        return Err("names must not contain empty entries".to_string());
    }
    if mode != "media" && mode != "proxy" {
        return Err(format!("unknown scan mode \"{mode}\""));
    }
    if let Some(pattern) = &proxy_pattern {
        if char_len(pattern) > 200 {
            return Err("proxyPattern must be at most 200 characters".to_string());
        }
    }
    let ffmpeg = resolve_ffmpeg(&app);
    tauri::async_runtime::spawn_blocking(move || {
        scan_folder_inner(&ffmpeg, &root, &names, &mode, proxy_pattern.as_deref())
    })
    .await
    .map_err(|e| format!("scan task failed: {e}"))?
}

/// Start the queue at launch so jobs interrupted by a quit resume without
/// waiting for a project to open (Electron `startIngestQueue`). Idempotent;
/// every command also restores lazily.
pub fn start_ingest_queue(app: AppHandle) {
    let starts = {
        let mut state = queue_lock();
        restore_if_needed_locked(&mut state, &app);
        pump_locked(&mut state)
    };
    drive(&app, starts);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(algorithm: &str, data: &[u8]) -> String {
        let mut hasher = Digester::new(algorithm);
        hasher.update(data);
        hasher.digest()
    }

    fn digest_chunked(algorithm: &str, data: &[u8], step: usize) -> String {
        let mut hasher = Digester::new(algorithm);
        for chunk in data.chunks(step) {
            hasher.update(chunk);
        }
        hasher.digest()
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            digest("sha256", b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest("sha256", b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest("sha256", b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(digest("md5", b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(digest("md5", b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            digest("md5", b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn xxh64_vectors() {
        // Reference values from the xxHash project (seed 0), as in the
        // Electron test suite (apps/desktop/test/xxhash64.test.ts).
        assert_eq!(digest("xxh64", b""), "ef46db3751d8e999");
        assert_eq!(digest("xxh64", b"a"), "d24ec4f1a98c6e5b");
        assert_eq!(digest("xxh64", b"abc"), "44bc2cf5ad770999");
    }

    #[test]
    fn digests_are_chunking_independent() {
        let data: Vec<u8> = (0..1000u32).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
        for algorithm in CHECKSUMS {
            let whole = digest(algorithm, &data);
            for step in [1usize, 7, 31, 32, 33, 63, 64, 65, 100, 999] {
                assert_eq!(digest_chunked(algorithm, &data, step), whole, "{algorithm} step {step}");
            }
        }
    }

    #[test]
    fn dimensions_match_desktop_ingest() {
        let profile = |size: &str, custom: Option<u32>| ProxyProfile {
            codec: "h264".to_string(),
            size: size.to_string(),
            custom_width: custom,
            audio: None,
            burn_in: None,
            destination: None,
        };
        assert_eq!(proxy_dimensions(3840, 2160, &profile("half", None)), (1920, 1080));
        assert_eq!(proxy_dimensions(3840, 2160, &profile("quarter", None)), (960, 540));
        assert_eq!(proxy_dimensions(3840, 2160, &profile("720p", None)), (1280, 720));
        assert_eq!(proxy_dimensions(1280, 720, &profile("1080p", None)), (1280, 720));
        assert_eq!(proxy_dimensions(2048, 858, &profile("720p", None)).1, 720);
        assert_eq!(proxy_dimensions(1921, 1081, &profile("half", None)), (960, 540));
        assert_eq!(proxy_dimensions(0, 0, &profile("half", None)), (0, 0));
        assert_eq!(proxy_dimensions(3840, 2160, &profile("custom", Some(1000))), (1000, 562));
        assert_eq!(proxy_dimensions(1280, 720, &profile("custom", Some(4000))), (1280, 720));
    }

    #[test]
    fn proxy_file_names_match_desktop_ingest() {
        let profile = |codec: &str, size: &str| ProxyProfile {
            codec: codec.to_string(),
            size: size.to_string(),
            custom_width: None,
            audio: None,
            burn_in: None,
            destination: None,
        };
        assert_eq!(
            proxy_file_name("abcdef12-0000", "Interview.mov", &profile("prores-proxy", "half")),
            "Interview-abcdef12_half_proxy.mov"
        );
        assert_eq!(
            proxy_file_name("zzzz", "a:b*c.mp4", &profile("h264", "720p")),
            "a_b_c-zzzz_720p_proxy.mp4"
        );
        assert_eq!(preview_twin_name("x_half_proxy.mov"), "x_half_proxy.preview.mp4");
    }

    #[test]
    fn unique_copy_name_dedupes_case_insensitively() {
        let none: HashSet<String> = HashSet::new();
        assert_eq!(unique_copy_name("a.mp4", &none), "a.mp4");
        let taken: HashSet<String> = ["A.MP4".to_lowercase()].into_iter().collect();
        assert_eq!(unique_copy_name("a.mp4", &taken), "a (2).mp4");
        let taken: HashSet<String> = ["a.mp4".to_string(), "a (2).mp4".to_string()].into_iter().collect();
        assert_eq!(unique_copy_name("a.mp4", &taken), "a (3).mp4");
        let taken: HashSet<String> = ["noext".to_string()].into_iter().collect();
        assert_eq!(unique_copy_name("noext", &taken), "noext (2)");
    }

    #[test]
    fn progress_seconds_parse_last_block() {
        assert_eq!(parse_progress_seconds("out_time_us=1500000\n"), Some(1.5));
        assert_eq!(
            parse_progress_seconds("out_time_us=1000000\nout_time_ms=2500000\n"),
            Some(2.5)
        );
        assert_eq!(parse_progress_seconds("out_time_us=-1\n"), None);
        assert_eq!(parse_progress_seconds("nothing here"), None);
    }

    #[test]
    fn h264_proxy_args_match_electron() {
        let profile = ProxyProfile {
            codec: "h264".to_string(),
            size: "half".to_string(),
            custom_width: None,
            audio: None,
            burn_in: None,
            destination: None,
        };
        let args = build_proxy_args(&ProxyArgsSpec {
            src_path: "/src/a.mov".to_string(),
            out_path: "/out/a.mp4.part".to_string(),
            preview_out_path: None,
            profile: &profile,
            src_width: 3840,
            src_height: 2160,
            threads: 4,
            hwaccel: true,
            clip_name: None,
            start_timecode: None,
            frame_rate: None,
            font_file: None,
        })
        .unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("-vf scale=1920:1080:flags=bicubic,format=yuv420p"), "{joined}");
        assert!(joined.contains("-c:v libx264 -preset veryfast -crf 24 -g 12 -bf 0"), "{joined}");
        assert!(joined.contains("-c:a aac -b:a 128k"), "{joined}");
        assert!(joined.contains("-hwaccel auto"), "{joined}");
        assert!(joined.contains("-progress pipe:1 -nostats"), "{joined}");
        assert!(args.iter().any(|a| a.ends_with(".part")), "{joined}");
    }

    #[test]
    fn h264_strip_audio_uses_an() {
        let profile = ProxyProfile {
            codec: "h264".to_string(),
            size: "half".to_string(),
            custom_width: None,
            audio: Some("strip".to_string()),
            burn_in: None,
            destination: None,
        };
        let args = build_proxy_args(&ProxyArgsSpec {
            src_path: "a.mov".to_string(),
            out_path: "a.mp4".to_string(),
            preview_out_path: None,
            profile: &profile,
            src_width: 640,
            src_height: 360,
            threads: 2,
            hwaccel: false,
            clip_name: None,
            start_timecode: None,
            frame_rate: None,
            font_file: None,
        })
        .unwrap();
        assert!(args.iter().any(|a| a == "-an"), "{args:?}");
        assert!(!args.iter().any(|a| a == "aac"), "{args:?}");
        assert!(!args.iter().any(|a| a == "-hwaccel"), "{args:?}");
    }

    #[test]
    fn intermediate_twin_args_use_filter_complex() {
        let profile = ProxyProfile {
            codec: "prores-proxy".to_string(),
            size: "half".to_string(),
            custom_width: None,
            audio: None,
            burn_in: None,
            destination: None,
        };
        let args = build_proxy_args(&ProxyArgsSpec {
            src_path: "a.mov".to_string(),
            out_path: "a.mov.part".to_string(),
            preview_out_path: Some("a.preview.mp4.part".to_string()),
            profile: &profile,
            src_width: 1920,
            src_height: 1080,
            threads: 2,
            hwaccel: false,
            clip_name: None,
            start_timecode: None,
            frame_rate: None,
            font_file: None,
        })
        .unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("split=2[a][b]"), "{joined}");
        assert!(joined.contains("[a]format=yuv422p10le[p]"), "{joined}");
        assert!(joined.contains("-c:v prores_ks -profile:v 0 -vendor apl0"), "{joined}");
        assert!(joined.contains("-c:a pcm_s16le"), "{joined}");
        assert!(joined.contains("-c:v libx264"), "{joined}");
    }

    #[test]
    fn relink_keys_match_desktop_ingest() {
        assert_eq!(relink_proxy_key("Interview A-abcdef12_half_proxy.mp4"), "interview a");
        assert_eq!(relink_proxy_key("clip_proxy.mov"), "clip");
        assert_eq!(stem_key("A001_C002.MOV"), "a001_c002");
        assert_eq!(clip_name_key("/cards/A001.MOV"), "a001");
    }

    #[test]
    fn proxy_pattern_compilation() {
        let (prefix, suffix) = compile_proxy_pattern("{name}_proxy").unwrap();
        assert_eq!(pattern_key_of("clip_proxy.mov", &prefix, &suffix).as_deref(), Some("clip"));
        assert_eq!(pattern_key_of("_proxy.mov", &prefix, &suffix), None);
        assert_eq!(pattern_key_of("a_proxy.preview.mp4", &prefix, &suffix).as_deref(), Some("a"));
        let (prefix, suffix) = compile_proxy_pattern("prx_{name}-lr").unwrap();
        assert_eq!(pattern_key_of("PRX_clip 1-LR.mp4", &prefix, &suffix).as_deref(), Some("clip 1"));
        assert!(compile_proxy_pattern("_proxy").is_err());
        assert!(compile_proxy_pattern("{name}{name}").is_err());
        assert!(compile_proxy_pattern("a/{name}").is_err());
    }

    #[test]
    fn drawtext_escaping_and_rates() {
        assert_eq!(escape_drawtext_value("a:b\\c'd\t\te"), "a\\:b/c\u{2019}d e");
        assert_eq!(drawtext_rate(None), "25");
        assert_eq!(drawtext_rate(Some(29.97002997)), "30000/1001");
        assert_eq!(drawtext_rate(Some(25.0)), "25");
        assert_eq!(drawtext_rate(Some(23.976)), "24000/1001");
    }

    #[test]
    fn resolve_configured_folders_match_electron() {
        // Absolute base so project-relative overrides resolve against it
        // (resolve_lexical absolutises against the cwd otherwise).
        let base = std::env::current_dir().unwrap().join("proj");
        // Defaults sit beside the project folder.
        assert_eq!(resolve_configured(&base, None, "Proxies"), base.join("Proxies"));
        assert_eq!(resolve_configured(&base, Some("Media"), "Media"), base.join("Media"));
        // A project-relative override resolves against the project folder,
        // and a blank override falls back to the default name.
        assert_eq!(
            resolve_configured(&base, Some("Footage/Copies"), "Media"),
            base.join("Footage").join("Copies")
        );
        assert_eq!(resolve_configured(&base, Some("   "), "Proxies"), base.join("Proxies"));
    }

    #[test]
    fn scan_walk_matches_relink_scan() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "openreel-ingest-scan-test-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let make = |rel: &str| {
            let full = root.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&full, b"x").unwrap();
        };
        make("a/Clip1.MOV");
        make("a/b/clip2.mp4");
        make("a/other.mov");
        make("a/notes.txt");
        make(".hidden/clip1.mov");
        make("c/Clip1_proxy.mp4");
        make("c/Clip1_half_proxy.preview.mp4");

        fn names_of(state: &ScanState) -> Vec<&str> {
            let mut names: Vec<&str> = state.found.iter().map(|(_, name, _)| name.as_str()).collect();
            names.sort_unstable();
            names
        }

        // Media mode: stem match only; hidden folders skipped; the visited
        // count covers every regular file outside hidden folders.
        let matcher = ScanMatcher {
            wanted: ["clip1".to_string(), "clip2".to_string()].into_iter().collect(),
            pattern: None,
            proxy_mode: false,
        };
        let mut state = ScanState {
            visited: 0,
            truncated: false,
            found: Vec::new(),
        };
        scan_walk(&root, 0, &matcher, &mut state);
        assert_eq!(names_of(&state), vec!["Clip1.MOV", "clip2.mp4"]);
        assert_eq!(state.visited, 6);
        assert!(!state.truncated);

        // Proxy mode: `_proxy` suffixes match too; the `.preview` twin is skipped.
        let matcher = ScanMatcher {
            wanted: [relink_proxy_key("Clip1.mov")].into_iter().collect(),
            pattern: None,
            proxy_mode: true,
        };
        let mut state = ScanState {
            visited: 0,
            truncated: false,
            found: Vec::new(),
        };
        scan_walk(&root, 0, &matcher, &mut state);
        assert_eq!(names_of(&state), vec!["Clip1.MOV", "Clip1_proxy.mp4"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn proxy_queue_event_update_box_serialises_like_plain_job() {
        let job = ProxyJob {
            id: "job-1".to_string(),
            kind: "proxy".to_string(),
            project_key: "proj-1".to_string(),
            media_id: "media-1".to_string(),
            name: None,
            src_path: "/src/a.mov".to_string(),
            out_dir: "/out".to_string(),
            file_name: "a.mov".to_string(),
            profile: ProxyProfile {
                codec: "h264".to_string(),
                size: "half".to_string(),
                custom_width: None,
                audio: None,
                burn_in: None,
                destination: None,
            },
            preview_twin: false,
            copy: None,
            status: "queued".to_string(),
            progress: 0.0,
            error: None,
            result: None,
            copy_result: None,
            attempts: 0,
            enqueued_at: None,
            finished_at: None,
            generation: 0,
        };
        let boxed = ProxyQueueEvent::Update {
            job: Box::new(job.clone()),
        };
        let value = serde_json::to_value(&boxed).unwrap();
        let expected = serde_json::json!({
            "type": "update",
            "job": serde_json::to_value(&job).unwrap(),
        });
        assert_eq!(value, expected);
    }
}
