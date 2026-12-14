//! Media Browser + ingest file access + watch folders (Rust port of the Electron main-process
//! modules `media-browser/{ipc,browse,tools}.ts`, `ingest/{ipc,probe-media}.ts`,
//! `ipc/fs.ts` (`readFileBytes`/`ingestStat` shapes) and `watch/{ipc,manager,ledger,
//! folder-scanner}.ts`). Spawned ffmpeg processes are plain `std::process::Command` here;
//! everything else is std + serde/serde_json only (no regex, no walkdir, no uuid crates).
//!
//! ## lib.rs integration (for the integrator)
//!
//! Declare the module (`pub mod media;` in `commands/mod.rs`, or `mod media;` in `lib.rs`)
//! and register exactly these commands in `tauri::generate_handler![...]`:
//!
//! ```ignore
//! commands::media::media_places,
//! commands::media::media_list,
//! commands::media::probe_media,
//! commands::media::media_thumbnail,
//! commands::media::ingest_stat,
//! commands::media::ingest_read_bytes,
//! commands::media::watch_list,
//! commands::media::watch_add,
//! commands::media::watch_remove,
//! commands::media::watch_set_enabled,
//! commands::media::watch_update,
//! commands::media::media_browser_filmstrip,
//! commands::media::media_browser_preview,
//! commands::media::media_browser_prepare_import,
//! commands::media::media_browser_probe_clip,
//! commands::media::media_browser_read_xmp,
//! commands::media::media_browser_write_sidecar,
//! ```
//!
//! Optional setup hook: call `commands::media::start_watch_poller(app.handle().clone())`
//! from the app `setup` closure. It is idempotent, and every `watch_*` command also starts
//! the poller lazily, so forgetting the hook only delays watching until the first call.
//! `tauri::Manager` (for `app.path().app_data_dir()`) is imported in this module already.
//!
//! ## JS-side signatures (Tauri converts snake_case params to camelCase)
//!
//! ```ts
//! invoke<MediaPlace[]>("media_places")
//!   // MediaPlace { name, path, kind: "place" | "volume" }
//! invoke<MediaListing>("media_list", { path })
//!   // MediaListing { path, parent: string|null, error?: string,
//!   //   entries: { name, path, kind: "dir"|"file", isDir, size, modifiedMs,
//!   //              extension: string|null, mediaType: "video"|"audio"|"image"|null }[] }
//! invoke<MediaProbe>("probe_media", { path })
//!   // MediaProbe { duration?, width?, height?, frameRate?, videoCodec?, rotation?,
//!   //   interlaced?, fieldOrder?, pixelAspectRatio?, startTimecode?, container?,
//!   //   hasVideo, hasAudio, audioStreams: { index, codec, channels, sampleRate, language? }[] }
//! invoke<string>("media_thumbnail", { path, atSecs?, width? })
//!   // -> absolute PNG path under <app_data>/cache/thumbs/<fnv>.png (file is cached on disk)
//! invoke<{ size, mtimeMs, isFile }>("ingest_stat", { path })
//! invoke<ArrayBuffer>("ingest_read_bytes", { path, maxBytes? })
//!   // Raw bytes via tauri::ipc::Response (NOT a Vec<u8> JSON number array).
//! invoke<WatchConfig>("watch_list")
//!   // WatchConfig { enabled, folders: WatchFolder[] }
//!   // WatchFolder { id, path, kind, enabled, paused: !enabled (derived alias),
//!   //   bin: string|null, presetId: string|null, outputDir: string|null,
//!   //   createProxies, includeProjects, processExisting, preset?, output? }
//! invoke<WatchFolder>("watch_add", { folder, kind, preset?, output?, outputDir?, presetId? })
//!   // kind: "ingest" | "export" | "render"; preset: { width?, height?, crf? } (export only);
//!   // output/outputDir: rendered-files directory (default <folder>/output)
//! invoke<void>("watch_remove", { id })
//! invoke<WatchConfig>("watch_set_enabled", { enabled })
//! invoke<WatchFolder>("watch_update", { id, patch })
//!   // patch: { paused?, enabled?, bin?, createProxies?, presetId?,
//!   //   includeProjects?, processExisting?, outputDir? } (alias: watch_folders_update)
//! invoke<FilmstripResult>("media_browser_filmstrip", { clip, count?, width? })
//!   // { duration, frames: (dataUrl|null)[], path? } -- frames mirror Electron's
//!   // per-position JPEG data URLs; `path` is a composed tile sheet PNG in cache.
//! invoke<PreviewResult>("media_browser_preview", { clip })
//!   // { path, duration, truncated } -- 360p H.264 mp4 in cache (see T57 notes:
//!   // the shim must materialise bytes from `path`; Electron returned raw bytes).
//! invoke<PrepareImportResult>("media_browser_prepare_import", { clip })
//!   // { path, name, duration, joined } -- single segment: original untouched;
//!   // spanned/audio clips: lossless concat join in cache (deduped by clip key).
//! invoke<ClipProbeResult>("media_browser_probe_clip", { clip })
//!   // { duration, segmentDurations, width?, height?, frameRate?, videoCodec? }
//! invoke<XmpReadResult|null>("media_browser_read_xmp", { path })
//! invoke<{ path: string }>("media_browser_write_sidecar", { path, fields })
//! listen("watch://changed", (e) => { /* WatchChangedEvent, see below */ })
//!   // { folderId, kind, state: "waiting" (ingest) | "done"|"failed" (export, rendered
//!   //   by the poller), outcome?, files: { path, name, size, modifiedMs, extension,
//!   //   change: "new"|"changed", outcome?, outputPath?, error? }[] }
//! ```
//!
//! ## ffmpeg resolution (`resolve_ffmpeg` / `resolve_ffmpeg_path`)
//!
//! Local, self-contained copy of the Electron `resolveFfmpegPath` fallback logic so this
//! module does not depend on T4's resolver module. Order:
//! 1. `OPENEDITOR_FFMPEG_PATH` / legacy `OPENREEL_FFMPEG_PATH` env override (returned
//!    as-is, like Electron's dev override; same names T4's `ffmpeg.rs` checks).
//! 2. Packaged: `<resource_dir>/bin/<electron-os>-<arch>/ffmpeg[.exe]` and
//!    `<resource_dir>/ffmpeg[.exe]` (the Tauri externalBin/sidecar file placed next to the
//!    resources). Note the shell-plugin sidecar (`shell().sidecar("ffmpeg")`) is the other
//!    sanctioned prod path; it is deliberately NOT used here because it would add a plugin
//!    dependency to this module — a `std::process::Command` on the resolved sidecar file
//!    works unchanged for the bundled binary.
//! 3. `<exe_dir>/ffmpeg[.exe]` and the triple-suffixed externalBin name
//!    `<exe_dir>/ffmpeg-<target-triple>[.exe]` (e.g. `ffmpeg-x86_64-pc-windows-msvc.exe`,
//!    matching `bundle.externalBin: ["binaries/ffmpeg"]` in tauri.conf.json), plus the
//!    same names under this crate's `binaries/` folder for dev builds.
//! 4. Dev tree (first existing): this crate's `../../apps/desktop/resources/bin/win32-x64/
//!    ffmpeg.exe` relative to both the manifest dir and the cwd (`../../apps/desktop/...`
//!    from `apps/desktop-tauri/`, `apps/desktop/...` from the repo root).
//! 5. Bare `ffmpeg` (PATH lookup by the OS loader).
//! T4's `commands/ffmpeg.rs` resolver is shell-plugin-sidecar-first and private to that
//! module; per instructions this module stays independent (std Command on the resolved
//! file, which is the same externalBin binary). Swap `resolve_ffmpeg_inner` if unifying.
//!
//! ## Watch-folder semantics implemented here (and what is parked)
//!
//! Persisted (atomic tmp+rename) at `<app_data>/watch-folders.json`:
//! `{ version: 1, enabled: bool, folders: [{ id, path, kind, enabled, paused,
//!    bin, presetId, outputDir, createProxies, includeProjects,
//!    processExisting, preset?, output? }],
//!    ledger: { <folderId>: { <path>: { name, size, mtimeMs, at, outcome, fingerprint? } } } }`
//! (`paused` in the file is the derived serialised alias `!enabled`; `enabled`
//! is canonical on load. Pre-T166 files without the new keys load via serde
//! defaults, and the legacy T86 `watch-folders-ext.json` sidecar is merged on
//! load for keys missing from the main file — see `load_watch_store`.)
//! (Electron used two files, `watch-folders.json` + `watch-folders-ledger.json`; the Rust
//! store merges them into one, per the task spec.)
//!
//! - `watch_add` baselines the folder: files already present are written to the ledger with
//!   `outcome: "baseline"` and are NOT emitted, mirroring `manager.ts` `processExisting=false`.
//! - A single background thread polls every 2 s, scanning each enabled folder recursively
//!   (manual recursion, depth cap 4 below the root, hidden/partial/`done|failed|output` dirs
//!   skipped). A file is only emitted after its size+mtime are unchanged across two polls
//!   (a ~2 s settle, cf. Electron's 2.5 s `settleMs`), then `watch://changed` fires.
//! - `ingest` batches carry `state: "waiting"` (Electron `WatchItemState.waiting` /
//!   `IngestOutcome.waiting`): Rust has no open-project context, so ingest files are
//!   PARKED — emitted for the renderer/editor to import, never imported here.
//! - `export`/`render` files are rendered by the poller itself (Electron
//!   `watch/render.ts` `renderMediaFile` lane, simplified): once settled and not already
//!   terminal in the ledger, ffmpeg (libx264, folder `preset` crf/scale or defaults)
//!   renders `<output|folder/output>/<stem>.mp4`; the source moves to `<folder>/done/`
//!   (ledger outcome `"done"`) or `<folder>/failed/` (+ `<name>.error.txt`, outcome
//!   `"failed"`), and `watch://changed` fires with that outcome. Project files,
//!   progress reporting and the `wav` audio preset remain unported (Electron
//!   `editor-handlers.ts`); ingest stays parked as above.
//! - The ledger is keyed by path. The handled-version check is a fast
//!   (size, mtimeMs) match plus, once a file settles, a content fingerprint
//!   (size + FNV-1a of the first/last 256 KiB — Electron's sample shape with a
//!   std-only hash instead of SHA-1; T436). An mtime-only touch (same size and
//!   content, new mtime) is absorbed silently: the ledger mtime is refreshed
//!   without re-emitting/re-rendering, while a same-size content edit still
//!   re-emits as `"changed"`. Legacy entries without a fingerprint fall back
//!   to path+size. Duplicate content under a NEW name still re-emits here
//!   (Electron fingerprints across names). Deleted files are pruned.
//! - Paths only come from the caller validated as an existing absolute non-root directory
//!   (Electron only ever took the path from a native dialog — the Tauri frontend should
//!   preserve that by feeding `watch_add` exclusively from its folder picker).

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

// ---------------------------------------------------------------------------
// Constants (media extension sets copied from Electron `media-browser/browse.ts`)
// ---------------------------------------------------------------------------

const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "ts", "mpg", "mpeg", "3gp",
    "wmv", "flv", "ogv",
];
const AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "aac", "m4a", "flac", "ogg", "opus", "aif", "aiff", "wma",
];
const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif"];

/// Hard cap for `ingest_read_bytes` (1.5 GiB). Electron's `readFileBytes` had no cap; the
/// Tauri port adds one because the whole file is buffered in memory twice over IPC.
const MAX_READ_BYTES_HARD_CAP: u64 = 1_610_612_736;

/// Manual recursion depth cap for watch-folder scans (levels below the watched root).
const MAX_SCAN_DEPTH: usize = 4;
/// Background poll interval in seconds (Electron scanner: 250 ms debounce + 5 s rescan;
/// the Rust port deliberately trades latency for a single simple thread).
const WATCH_POLL_SECS: u64 = 2;

// ---------------------------------------------------------------------------
// Public serde shapes (field names are the JS contract; see module docs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct MediaPlace {
    pub name: String,
    pub path: String,
    /// `"volume"` (drive / mount) or `"place"` (home shortcut), as in `BrowserPlace`.
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaEntry {
    pub name: String,
    pub path: String,
    /// `"dir"` | `"file"` (Electron `BrowserEntry.kind`; clips are not grouped in Rust).
    pub kind: String,
    #[serde(rename = "isDir")]
    pub is_dir: bool,
    pub size: u64,
    #[serde(rename = "modifiedMs")]
    pub modified_ms: u64,
    /// Lowercase extension without the dot; `null` for directories / extensionless names.
    pub extension: Option<String>,
    /// `"video"` | `"audio"` | `"image"` for files, `null` for directories.
    #[serde(rename = "mediaType")]
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaListing {
    pub path: String,
    /// `null` at a filesystem root (Electron `BrowserListing.parent`).
    pub parent: Option<String>,
    pub entries: Vec<MediaEntry>,
    /// Set (with empty entries) when the folder cannot be read, mirroring Electron's
    /// non-throwing `{ error: "This folder cannot be read." }` listing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamProbe {
    pub index: u64,
    pub codec: String,
    pub channels: u64,
    pub sample_rate: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Simplified port of Electron `MediaProbe` (`ingest/probe-media.ts` `parseFfmpegProbe`,
/// merged with `sidecar/probe-streams.ts` audio-stream indexes/languages).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    /// Seconds; absent (`undefined` in JS) for stills / unreadable durations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    /// Clockwise quarter-turns (0/90/180/270) to display upright; omitted when 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interlaced: Option<bool>,
    /// `"upper"` (top field first) or `"lower"` (bottom field first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    /// Sample aspect ratio (e.g. `1.333`) only when not square.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_aspect_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<String>,
    /// Demuxer ffmpeg picked (`mov,mp4,m4a,3gp,3g2,mj2`, `mxf`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_streams: Vec<AudioStreamProbe>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestStat {
    pub size: u64,
    #[serde(rename = "mtimeMs")]
    pub mtime_ms: u64,
    #[serde(rename = "isFile")]
    pub is_file: bool,
}

/// Optional export/render preset stored on a watch folder (`preset` field,
/// passthrough in `watch_add` / `watch_update`): scale to `width` (and
/// optionally `height`) when set, encode H.264 at `crf` (default 23).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchRenderPreset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crf: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchFolder {
    pub id: String,
    pub path: String,
    /// `"ingest"` | `"export"` (`"render"` is accepted on input and stored as `"export"`).
    pub kind: String,
    /// Canonical per-folder switch. Electron's `paused` is NOT stored: it is
    /// serialised as the derived alias `paused = !enabled` (see the manual
    /// `Serialize` impl below), and a `paused` key found on load is ignored.
    pub enabled: bool,
    /// Export/render only: render preset (`{ width?, height?, crf? }`).
    /// Absent = defaults (libx264, crf 23, source size). Electron's
    /// `presetId` (below) is used as a fallback by the poller when no
    /// `preset` is set here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<WatchRenderPreset>,
    /// Export/render only: output directory for rendered files. Absent =
    /// `<path>/output`. Electron's `outputDir` (below) is used as a
    /// fallback by the poller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Electron `WatchFolderConfig` fields (T166), persisted in the main
    /// store. `#[serde(default)]` so pre-T166 store files (which lack these
    /// keys) load as `None`/`false`; the legacy T86 ext sidecar is merged
    /// on top for keys missing from the main file (see `load_watch_store`).
    /// Ingest: bin (by name) imported media goes into. `None` = project root.
    #[serde(default)]
    pub bin: Option<String>,
    /// Export: preset id (`WATCH_PRESET_IDS`). `None` = <Electron default>.
    #[serde(default)]
    pub preset_id: Option<String>,
    /// Export: where rendered files go (absolute). `None`/empty = unset.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Ingest: also build preview proxies for imported media.
    #[serde(default)]
    pub create_proxies: bool,
    /// Export: also render `.oreel`/`.openreel` project files.
    #[serde(default)]
    pub include_projects: bool,
    /// Also process files already present when the folder was added.
    #[serde(default)]
    pub process_existing: bool,
}

/// Manual `Serialize` so the Electron-shaped derived alias `paused`
/// (`!enabled`) is emitted alongside the canonical `enabled` without being
/// stored as independent state. Key order matches the struct layout;
/// T95's `preset`/`output` keep their `skip_serializing_if = "Option::is_none"`
/// behaviour. Deserialisation stays derived: unknown `paused` keys in a
/// store file are ignored and `enabled` wins.
impl Serialize for WatchFolder {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap as _;
        let len = 11 + usize::from(self.preset.is_some()) + usize::from(self.output.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("enabled", &self.enabled)?;
        map.serialize_entry("paused", &(!self.enabled))?;
        map.serialize_entry("bin", &self.bin)?;
        map.serialize_entry("presetId", &self.preset_id)?;
        map.serialize_entry("outputDir", &self.output_dir)?;
        map.serialize_entry("createProxies", &self.create_proxies)?;
        map.serialize_entry("includeProjects", &self.include_projects)?;
        map.serialize_entry("processExisting", &self.process_existing)?;
        if let Some(preset) = &self.preset {
            map.serialize_entry("preset", preset)?;
        }
        if let Some(output) = &self.output {
            map.serialize_entry("output", output)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchConfig {
    /// Global master switch (`watch_set_enabled`); per-folder `enabled` still applies.
    pub enabled: bool,
    pub folders: Vec<WatchFolder>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchChangedFile {
    pub path: String,
    pub name: String,
    pub size: u64,
    #[serde(rename = "modifiedMs")]
    pub modified_ms: u64,
    pub extension: Option<String>,
    /// `"new"` (not in ledger) or `"changed"` (size/content differ from the ledger entry).
    pub change: String,
    /// Export/render outcome after the poller rendered the file:
    /// `"done"` | `"failed"`. Absent for ingest (parked) batches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Rendered output path (export/render `"done"` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    /// Render failure message (export/render `"failed"` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchChangedEvent {
    #[serde(rename = "folderId")]
    pub folder_id: String,
    pub kind: String,
    /// `"waiting"` for ingest (parked: no project context in Rust, renderer must import);
    /// for export/render the poller renders synchronously, so `state` is the
    /// outcome (`"done"` | `"failed"`, also in `outcome` below). Batches built
    /// by `watch_folders_retry` keep the legacy `"ready"` for export.
    pub state: String,
    /// Export/render outcome (`"done"` | `"failed"`); absent for ingest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub files: Vec<WatchChangedFile>,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// FNV-1a 64-bit — the thumbnail cache key hash (path + seek + width + stat), per spec.
fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// UUID-shaped id without a uuid crate: FNV over (path, pid, time, counter).
fn new_folder_id(path: &str) -> String {
    let n = ID_COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
    let seed = format!("{path}:{}:{}:{n}", std::process::id(), now_ms());
    let a = fnv1a64(seed.as_bytes());
    let b = fnv1a64(format!("{seed}:{a:x}").as_bytes());
    let hex = format!("{a:016x}{b:016x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

fn extension_of_path(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn media_type_of_ext(ext: &str) -> Option<&'static str> {
    if VIDEO_EXTS.contains(&ext) {
        Some("video")
    } else if AUDIO_EXTS.contains(&ext) {
        Some("audio")
    } else if IMAGE_EXTS.contains(&ext) {
        Some("image")
    } else {
        None
    }
}

/// Electron `browse.ts` `HIDDEN`: dotfiles, `$…` (NTFS metadata) and the SVI folder.
fn is_hidden_listing_name(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('$') || name == "System Volume Information"
}

/// Electron `folder-scanner.ts` `isIgnoredName` (hidden, junk, unfinished-download names).
fn is_ignored_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.starts_with("~$") {
        return true;
    }
    let lower = name.to_lowercase();
    const JUNK: &[&str] = &["thumbs.db", "desktop.ini", "ehthumbs.db"];
    if JUNK.contains(&lower.as_str()) {
        return true;
    }
    const PARTIAL_SUFFIXES: &[&str] = &[
        ".part", ".partial", ".crdownload", ".download", ".tmp", ".temp", ".filepart", ".aria2",
        ".swp", ".lock", ".opdownload", ".!qb", "~",
    ];
    PARTIAL_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// `localeCompare(..., { numeric: true })` approximation: case-insensitive, digit runs
/// compared by numeric value (so `clip2` < `clip10`).
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let run = |chars: &[char], start: usize| -> (String, usize) {
                let mut end = start;
                while end < chars.len() && chars[end].is_ascii_digit() {
                    end += 1;
                }
                (chars[start..end].iter().collect(), end)
            };
            let (araw, ai) = run(&ac, i);
            let (braw, bj) = run(&bc, j);
            let atrim = araw.trim_start_matches('0');
            let btrim = braw.trim_start_matches('0');
            let ord = atrim
                .len()
                .cmp(&btrim.len())
                .then_with(|| atrim.cmp(btrim));
            if ord != Ordering::Equal {
                return ord;
            }
            i = ai;
            j = bj;
            continue;
        }
        let ord = ac[i]
            .to_lowercase()
            .next()
            .unwrap_or(ac[i])
            .cmp(&bc[j].to_lowercase().next().unwrap_or(bc[j]));
        if ord != Ordering::Equal {
            return ord;
        }
        i += 1;
        j += 1;
    }
    (ac.len() - i).cmp(&(bc.len() - j))
}

fn home_dir() -> Option<PathBuf> {
    for var in ["USERPROFILE", "HOME"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return Some(PathBuf::from(v));
            }
        }
    }
    None
}

fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))
}

// ---------------------------------------------------------------------------
// ffmpeg resolution + spawning (local copy; see module docs for the order)
// ---------------------------------------------------------------------------

fn ffmpeg_bin_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Electron `ffmpegRelativePath`: `win32-x64/ffmpeg.exe`, `darwin-arm64/ffmpeg`, ...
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

/// Tauri externalBin file name: `ffmpeg-x86_64-pc-windows-msvc.exe` on Windows x64,
/// `ffmpeg-aarch64-apple-darwin` on macOS ARM, etc.
fn ffmpeg_sidecar_file_name() -> String {
    let arch = std::env::consts::ARCH;
    let os_part = match std::env::consts::OS {
        "windows" => "pc-windows-msvc",
        "macos" => "apple-darwin",
        "linux" => "unknown-linux-gnu",
        other => other,
    };
    format!("ffmpeg-{arch}-{os_part}{}", if cfg!(windows) { ".exe" } else { "" })
}

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |acc, part| acc.join(part))
}

/// App-less resolver (env override, exe dir, dev tree, PATH). Prefer
/// [`resolve_ffmpeg`] from commands so the packaged resource dir is also probed.
#[allow(dead_code)]
pub fn resolve_ffmpeg_path() -> PathBuf {
    resolve_ffmpeg_inner(None)
}

/// Full resolver for use inside commands (adds the resource-dir candidates).
pub fn resolve_ffmpeg(app: &AppHandle) -> PathBuf {
    resolve_ffmpeg_inner(Some(app))
}

fn resolve_ffmpeg_inner(app: Option<&AppHandle>) -> PathBuf {
    // 1. Dev/test override (Electron honours it only unpackaged; kept unconditional here).
    for key in ["OPENEDITOR_FFMPEG_PATH", "OPENREEL_FFMPEG_PATH"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return PathBuf::from(v.trim());
            }
        }
    }
    let rel = electron_bin_rel();
    let mut candidates: Vec<PathBuf> = Vec::new();
    // 2. Packaged resources (Electron layout mirrored under the Tauri resource dir).
    if let Some(app) = app {
        if let Ok(res) = app.path().resource_dir() {
            candidates.push(join_rel(&res.join("bin"), &rel));
            candidates.push(res.join(ffmpeg_bin_name()));
            candidates.push(res.join(ffmpeg_sidecar_file_name()));
        }
    }
    // 3. Sidecar file next to the app binary (Tauri externalBin output location).
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()));
    if let Some(dir) = &exe_dir {
        candidates.push(dir.join(ffmpeg_bin_name()));
        candidates.push(dir.join(ffmpeg_sidecar_file_name()));
        candidates.push(join_rel(&dir.join("resources").join("bin"), &rel));
    }
    // 4. Dev tree: <repo>/apps/desktop/resources/bin/<rel>. Manifest dir is
    //    apps/desktop-tauri/src-tauri, so ../../desktop/... and ../../../apps/desktop/...
    //    both land on it; the cwd forms cover `tauri dev` launched from apps/desktop-tauri
    //    (../../apps/desktop/...) or the repo root (apps/desktop/...).
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Dev builds may have the externalBin source staged in the crate's binaries/ dir.
    candidates.push(manifest.join("binaries").join(ffmpeg_sidecar_file_name()));
    candidates.push(manifest.join("binaries").join(ffmpeg_bin_name()));
    let dev_roots = [
        manifest.join("../..").join("desktop"),
        manifest.join("../../..").join("apps").join("desktop"),
    ];
    for root in dev_roots {
        candidates.push(join_rel(&root.join("resources").join("bin"), &rel));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(join_rel(
            &cwd.join("../../apps/desktop/resources/bin"),
            &rel,
        ));
        candidates.push(join_rel(&cwd.join("apps/desktop/resources/bin"), &rel));
        candidates.push(join_rel(
            &cwd.join("../../desktop/resources/bin"),
            &rel,
        ));
    }
    for cand in &candidates {
        if cand.is_file() {
            return cand.clone();
        }
    }
    // 5. Fall back to the sidecar name next to the exe (best error message when the
    //    bundle is broken), else the bare name for PATH lookup.
    match &exe_dir {
        Some(dir) => dir.join(ffmpeg_bin_name()),
        None => PathBuf::from(ffmpeg_bin_name()),
    }
}

fn run_ffmpeg(ffmpeg: &Path, args: &[String]) -> Result<std::process::Output, String> {
    Command::new(ffmpeg)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "could not run ffmpeg at {}: {e} (set OPENEDITOR_FFMPEG_PATH, bundle the ffmpeg sidecar, or run from the dev tree)",
                ffmpeg.display()
            )
        })
}

// ---------------------------------------------------------------------------
// media_places / media_list  (Electron: media-browser/browse.ts)
// ---------------------------------------------------------------------------

fn dirs_in(base: &Path) -> Vec<PathBuf> {
    match fs::read_dir(base) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
                !matches!(name, Some(n) if n.starts_with('.'))
                    && fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Mounted volumes and the usual places. Windows: every existing `A:`–`Z:` drive
/// (via `std::fs::metadata` on the root) plus Home/Desktop/Videos/Pictures/Music/
/// Documents/Downloads/Movies shortcuts under `%USERPROFILE%` that exist as directories.
#[tauri::command]
pub fn media_places() -> Result<Vec<MediaPlace>, String> {
    let mut places: Vec<MediaPlace> = Vec::new();
    if let Some(home) = home_dir() {
        for (name, rel) in [
            ("Home", ""),
            ("Desktop", "Desktop"),
            ("Videos", "Videos"),
            ("Pictures", "Pictures"),
            ("Music", "Music"),
            ("Documents", "Documents"),
            ("Downloads", "Downloads"),
            ("Movies", "Movies"),
        ] {
            let full = if rel.is_empty() {
                home.clone()
            } else {
                home.join(rel)
            };
            if fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false) {
                places.push(MediaPlace {
                    name: name.to_string(),
                    path: full.to_string_lossy().into_owned(),
                    kind: "place".to_string(),
                });
            }
        }
    }

    let mut volumes: Vec<MediaPlace> = Vec::new();
    if cfg!(windows) {
        for code in b'A'..=b'Z' {
            let root = format!("{}:\\", code as char);
            if fs::metadata(&root).is_ok() {
                volumes.push(MediaPlace {
                    name: root.clone(),
                    path: root,
                    kind: "volume".to_string(),
                });
            }
        }
    } else {
        // macOS /Volumes mounts (Electron parity); elsewhere just the root volume.
        let mounts = dirs_in(Path::new("/Volumes"));
        if mounts.is_empty() {
            if Path::new("/").exists() {
                volumes.push(MediaPlace {
                    name: "/".to_string(),
                    path: "/".to_string(),
                    kind: "volume".to_string(),
                });
            }
        } else {
            for dir in mounts {
                let name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| dir.to_string_lossy().into_owned());
                volumes.push(MediaPlace {
                    name,
                    path: dir.to_string_lossy().into_owned(),
                    kind: "volume".to_string(),
                });
            }
        }
    }
    places.extend(volumes);
    Ok(places)
}

/// Folder listing for the Media Browser: subdirectories and recognised media files
/// (Electron hides dot/`$` entries and non-media files), sorted dirs-first then by
/// natural name order. Unreadable folders return an empty listing with `error` set
/// (Electron parity) instead of an Err.
#[tauri::command]
pub fn media_list(path: String) -> Result<MediaListing, String> {
    let dir = PathBuf::from(&path);
    let display = if dir.is_absolute() {
        dir.clone()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(&dir)
    };
    let parent = display
        .parent()
        .filter(|p| *p != display.as_path())
        .map(|p| p.to_string_lossy().into_owned());
    let display_str = display.to_string_lossy().into_owned();

    let read = match fs::read_dir(&display) {
        Ok(r) => r,
        Err(_) => {
            return Ok(MediaListing {
                path: display_str,
                parent,
                entries: Vec::new(),
                error: Some("This folder cannot be read.".to_string()),
            })
        }
    };

    let mut entries: Vec<MediaEntry> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_hidden_listing_name(&name) {
            continue;
        }
        let full = display.join(&name);
        // Follow symlinks like Electron's stat-on-symlink path; fall back to lstat.
        let meta = fs::metadata(&full).or_else(|_| entry.metadata());
        let meta = match meta {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        let ext = extension_of_path(&full);
        let media_type = if is_dir {
            None
        } else {
            match media_type_of_ext(&ext) {
                Some(t) => Some(t.to_string()),
                // Electron only surfaces media files in the browser listing.
                None => continue,
            }
        };
        entries.push(MediaEntry {
            name,
            path: full.to_string_lossy().into_owned(),
            kind: if is_dir { "dir" } else { "file" }.to_string(),
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified_ms: modified_ms(&meta),
            extension: if is_dir || ext.is_empty() {
                None
            } else {
                Some(ext)
            },
            media_type,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    Ok(MediaListing {
        path: display_str,
        parent,
        entries,
        error: None,
    })
}

// ---------------------------------------------------------------------------
// probe_media  (Electron: ingest/probe-media.ts parseFfmpegProbe + sidecar/probe-streams.ts)
// ---------------------------------------------------------------------------

fn parse_leading_u64(s: &str) -> Option<u64> {
    let digits: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn parse_leading_f64(s: &str) -> Option<f64> {
    let tok: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if tok.is_empty() || tok == "." {
        None
    } else {
        tok.parse().ok()
    }
}

/// First `[A-Za-z0-9_]+` token after `needle` (e.g. the codec after `Video:`).
fn token_after(line: &str, needle: &str) -> Option<String> {
    let pos = line.find(needle)?;
    let rest = line[pos + needle.len()..]
        .trim_start()
        .trim_start_matches(':')
        .trim_start();
    let tok: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if tok.is_empty() {
        None
    } else {
        Some(tok)
    }
}

/// Number token immediately before `needle` (e.g. `25 fps`, `48000 Hz`, `2 channels`).
fn number_before(line: &str, needle: &str) -> Option<f64> {
    let pos = line.find(needle)?;
    let tok = line[..pos].split_whitespace().last()?;
    tok.trim_end_matches(',').parse().ok()
}

/// `, 1920x1080` — comma, then 2–5 digits, `x`, 2–5 digits (Electron's size regex).
fn parse_dims(line: &str) -> Option<(u64, u64)> {
    // `match_indices` yields (byte index, matched slice); the matched slice is
    // just "," itself, so the remainder must be taken from `line` at the index.
    for (idx, _) in line.match_indices(',') {
        let rest = line[idx + 1..].trim_start();
        let w: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !(2..=5).contains(&w.len()) {
            continue;
        }
        let Some(after) = rest[w.len()..].strip_prefix('x') else {
            continue;
        };
        let h: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !(2..=5).contains(&h.len()) {
            continue;
        }
        if let (Ok(w), Ok(h)) = (w.parse::<u64>(), h.parse::<u64>()) {
            return Some((w, h));
        }
    }
    None
}

fn parse_duration_secs(stderr: &str) -> Option<f64> {
    let pos = stderr.find("Duration:")?;
    let rest = &stderr[pos + "Duration:".len()..];
    let mut parts = rest.trim_start().split(':');
    let h = parse_leading_u64(parts.next()?)?;
    let m = parse_leading_u64(parts.next()?)?;
    let s = parse_leading_f64(parts.next()?)?;
    Some(h as f64 * 3600.0 + m as f64 * 60.0 + s)
}

fn parse_timecode_line(line: &str) -> Option<String> {
    let t = line.trim();
    // get(..8) (not [..8]) so a multibyte char near the slice point cannot panic.
    if !matches!(t.get(..8), Some(p) if p.eq_ignore_ascii_case("timecode")) {
        return None;
    }
    let v = t[8..].trim().trim_start_matches(':').trim();
    let tok = v.split_whitespace().next()?;
    if tok.matches(':').count() >= 2
        && tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
    {
        Some(tok.to_string())
    } else {
        None
    }
}

/// `Stream #0:1(eng): Audio: ...` -> (index 1, language Some("eng")).
fn parse_stream_index_and_language(line: &str) -> (u64, Option<String>) {
    let Some(pos) = line.find("Stream #") else {
        return (0, None);
    };
    let header = &line[pos + "Stream #".len()..];
    // Header runs to the stream-type colon: `#0:1(eng): Audio:`.
    let header = header.split("Audio:").next().unwrap_or(header);
    let header = header.split("Video:").next().unwrap_or(header);
    let mut it = header.split(':');
    let index = it.next().and_then(|_| it.next()).and_then(parse_leading_u64).unwrap_or(0);
    let mut language = None;
    if let Some(open) = header.find('(') {
        if let Some(close) = header[open..].find(')') {
            let tag = &header[open + 1..open + close];
            if tag.len() >= 2 && tag.chars().all(|c| c.is_ascii_alphabetic()) {
                let lower = tag.to_lowercase();
                if lower != "und" {
                    language = Some(tag.to_string());
                }
            }
        }
    }
    (index, language)
}

fn channels_for_layout(layout: &str) -> u64 {
    // `5.1(side)` -> base `5.1` -> 5+1; `mono`/`stereo`/`quad` named; plain digits as-is.
    let base = layout.split('(').next().unwrap_or(layout).trim();
    match base {
        "mono" => 1,
        "stereo" => 2,
        "quad" => 4,
        _ => {
            if let Some((a, b)) = base.split_once('.') {
                if let (Ok(a), Ok(b)) = (a.parse::<u64>(), b.parse::<u64>()) {
                    return a + b;
                }
            }
            base.parse::<u64>().unwrap_or(1)
        }
    }
}

fn parse_audio_stream(line: &str) -> AudioStreamProbe {
    let (index, language) = parse_stream_index_and_language(line);
    let codec = token_after(line, "Audio:").unwrap_or_else(|| "unknown".to_string());
    let sample_rate = number_before(line, "Hz").map(|n| n as u64).unwrap_or(0);
    let channels = match number_before(line, "channel") {
        Some(n) if n > 0.0 => n as u64,
        _ => {
            // Layout after `<rate> Hz, <layout>, ...` (probe-media.ts CHANNELS_BY_LAYOUT
            // plus the probe-streams.ts dotted fallback inside channels_for_layout).
            match line.find("Hz,") {
                Some(pos) => {
                    let layout = line[pos + 3..].split(',').next().unwrap_or("").trim();
                    channels_for_layout(layout)
                }
                None => 1,
            }
        }
    };
    AudioStreamProbe {
        index,
        codec,
        channels,
        sample_rate,
        language,
    }
}

fn normalize_clockwise(degrees: f64) -> i64 {
    if !degrees.is_finite() {
        return 0;
    }
    let q = (degrees / 90.0).round() as i64;
    ((q % 4) + 4) % 4 * 90
}

fn contains_field_word(lower_line: &str, word: &str) -> bool {
    lower_line
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

/// Parse the stream summary `ffmpeg -hide_banner -i <file>` prints to stderr.
/// Pure function (no process), ported from `parseFfmpegProbe` + `parseAudioStreams`.
pub fn parse_ffmpeg_probe(stderr: &str) -> MediaProbe {
    let mut probe = MediaProbe::default();
    if let Some(pos) = stderr.find("Input #0,") {
        let rest = &stderr[pos + "Input #0,".len()..];
        if let Some(end) = rest.find(", from") {
            probe.container = Some(rest[..end].trim().to_string());
        }
    }
    probe.duration = parse_duration_secs(stderr);

    let mut in_video_stream = false;
    for line in stderr.lines() {
        if probe.start_timecode.is_none() {
            if let Some(tc) = parse_timecode_line(line) {
                probe.start_timecode = Some(tc);
            }
        }
        let is_stream = line.contains("Stream #");
        if is_stream {
            in_video_stream = false;
            if line.contains("Audio:") {
                probe.has_audio = true;
                probe.audio_streams.push(parse_audio_stream(line));
            }
        }
        if in_video_stream {
            // Metadata lines belonging to the video stream (rotation) — Electron port.
            let lower = line.to_ascii_lowercase();
            if lower.contains("displaymatrix") || lower.contains("display matrix") {
                if let Some(pos) = lower.find("rotation of") {
                    if let Some(v) = parse_leading_f64(&line[pos + "rotation of".len()..]) {
                        probe.rotation = Some(normalize_clockwise(-v));
                    }
                }
            } else if probe.rotation.is_none() {
                let t = line.trim();
                if matches!(t.get(..6), Some(p) if p.eq_ignore_ascii_case("rotate")) {
                    if let Some((_, value)) = t.split_once(':') {
                        if let Some(v) = parse_leading_f64(value) {
                            probe.rotation = Some(normalize_clockwise(v));
                        }
                    }
                }
            }
            continue;
        }
        if probe.has_video || !is_stream || !line.contains("Video:") {
            continue;
        }
        // Attached pictures (cover art) are not video.
        if line.to_ascii_lowercase().contains("attached pic") {
            continue;
        }
        probe.has_video = true;
        in_video_stream = true;
        probe.video_codec = token_after(line, "Video:");
        let lower = line.to_ascii_lowercase();
        let top_first = lower.contains("top first")
            || lower.contains("top coded first")
            || contains_field_word(&lower, "tff");
        let bottom_first = lower.contains("bottom first")
            || lower.contains("bottom coded first")
            || contains_field_word(&lower, "bff");
        if top_first || bottom_first {
            probe.interlaced = Some(true);
            probe.field_order = Some(if top_first { "upper" } else { "lower" }.to_string());
        }
        if let Some(pos) = line.find("SAR ") {
            let rest = &line[pos + 4..];
            if let Some((num, den)) = rest.split_once(':') {
                if let (Some(n), Some(d)) = (parse_leading_u64(num), parse_leading_u64(den)) {
                    if n > 0 && d > 0 && n != d {
                        probe.pixel_aspect_ratio = Some(n as f64 / d as f64);
                    }
                }
            }
        }
        if let Some((w, h)) = parse_dims(line) {
            probe.width = Some(w);
            probe.height = Some(h);
        }
        let fps = number_before(line, "fps")
            .filter(|v| *v > 0.0)
            .or_else(|| number_before(line, "tbr").filter(|v| *v > 0.0));
        if let Some(fps) = fps {
            probe.frame_rate = Some(fps);
        }
    }
    if probe.rotation == Some(0) {
        probe.rotation = None;
    }
    probe
}

/// Spawn `ffmpeg -hide_banner -nostdin -i <path>` and parse its stderr. ffmpeg exits
/// non-zero with no output file after printing the stream info; that is expected and
/// ignored — only a spawn failure or a file with no audio/video streams is an Err.
#[tauri::command]
pub async fn probe_media(app: AppHandle, path: String) -> Result<MediaProbe, String> {
    // `Command::output` blocks until ffmpeg exits; run it on the blocking pool
    // instead of an async runtime worker. Clone the path in so the original
    // stays available for the task-failure message below.
    let path_for_blocking = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<MediaProbe, String> {
        let ffmpeg = resolve_ffmpeg(&app);
        let args = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            path_for_blocking.clone(),
        ];
        let output = run_ffmpeg(&ffmpeg, &args)?;
        let stderr =
            String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(262_144)]);
        let probe = parse_ffmpeg_probe(&stderr);
        if !probe.has_video && !probe.has_audio {
            return Err(format!("ffmpeg could not read this file: {path_for_blocking}"));
        }
        Ok(probe)
    })
    .await
    .map_err(|e| format!("probe_media task failed for {path}: {e}"))?
}

// ---------------------------------------------------------------------------
// media_thumbnail  (Electron: media-browser/tools.ts thumbnailOf, but PNG-to-disk)
// ---------------------------------------------------------------------------

/// One PNG frame at `at_secs` (default 1, like the Electron IPC default) scaled to
/// `width` px (default 320, clamped 32..=1280 like the zod schema), written to
/// `<app_data_dir>/cache/thumbs/<fnv>.png` and returned as a path string. The FNV-1a
/// key covers path + seek + width (+ size/mtime when statable, so replacing a file
/// cannot resurrect a stale thumbnail — a superset of the path+secs key in the spec).
/// Existing cache files are reused; on seek failure the frame at 0 s is tried, mirroring
/// Electron's `attempt(time) ?? attempt(0)`.
#[tauri::command]
pub async fn media_thumbnail(
    app: AppHandle,
    path: String,
    at_secs: Option<f64>,
    width: Option<u32>,
) -> Result<String, String> {
    let at_secs = at_secs.unwrap_or(1.0);
    let at_secs = if at_secs.is_finite() && at_secs > 0.0 {
        at_secs
    } else {
        0.0
    };
    let width = width.unwrap_or(320).clamp(32, 1280);

    // Metadata, cache-dir creation and the ffmpeg spawns below all block;
    // run them on the blocking pool instead of an async runtime worker.
    // Clone the path in so the original stays available for the
    // task-failure message below.
    let path_for_blocking = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let path = path_for_blocking;
        let (size, mtime) = fs::metadata(&path)
            .map(|m| (m.len(), modified_ms(&m)))
            .unwrap_or((0, 0));
        let key_src = format!("{path}|{at_secs:.3}|{width}|{size}|{mtime}");
        let hash = format!("{:016x}", fnv1a64(key_src.as_bytes()));

        let cache_dir = app_data_dir(&app)?.join("cache").join("thumbs");
        fs::create_dir_all(&cache_dir).map_err(|e| {
            format!("cannot create thumbnail cache {}: {e}", cache_dir.display())
        })?;
        let out_path = cache_dir.join(format!("{hash}.png"));
        if fs::metadata(&out_path).map(|m| m.len() > 0).unwrap_or(false) {
            return Ok(out_path.to_string_lossy().into_owned());
        }

        let ffmpeg = resolve_ffmpeg(&app);
        // Write to a per-process temp name, then rename, so concurrent identical requests
        // never expose a half-written PNG (Electron used `.part` files the same way).
        let tmp_path = cache_dir.join(format!("{hash}.{}.tmp.png", std::process::id()));
        let attempt = |seek: f64| -> bool {
            let mut args: Vec<String> = vec![
                "-hide_banner".to_string(),
                "-nostdin".to_string(),
                "-loglevel".to_string(),
                "error".to_string(),
            ];
            if seek > 0.0 {
                args.push("-ss".to_string());
                args.push(format!("{seek:.3}"));
            }
            args.extend([
                "-i".to_string(),
                path.clone(),
                "-frames:v".to_string(),
                "1".to_string(),
                "-vf".to_string(),
                format!("scale={width}:-2"),
                "-y".to_string(),
                tmp_path.to_string_lossy().into_owned(),
            ]);
            match run_ffmpeg(&ffmpeg, &args) {
                Ok(output) => {
                    output.status.success()
                        && fs::metadata(&tmp_path).map(|m| m.len() > 0).unwrap_or(false)
                }
                Err(_) => false,
            }
        };
        let ok = attempt(at_secs) || (at_secs > 0.0 && attempt(0.0));
        if !ok {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("could not extract a thumbnail from: {path}"));
        }
        let _ = fs::remove_file(&out_path); // Windows rename does not overwrite reliably.
        fs::rename(&tmp_path, &out_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("cannot store thumbnail {}: {e}", out_path.display())
        })?;
        Ok(out_path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("media_thumbnail task failed for {path}: {e}"))?
}

// ---------------------------------------------------------------------------
// ingest_stat / ingest_read_bytes  (Electron: ingest/ipc.ts stat + ipc/fs.ts readFileBytes)
// ---------------------------------------------------------------------------

/// Single-path stat: Electron's `ingestStat` returned `{exists, size}` per path; the Rust
/// port returns `{size, mtimeMs, isFile}` for one path. A missing path is Ok with zeroes
/// and `isFile: false` (tolerant, like the Electron map) rather than an Err.
#[tauri::command]
pub fn ingest_stat(path: String) -> Result<IngestStat, String> {
    match fs::metadata(&path) {
        Ok(meta) => Ok(IngestStat {
            size: meta.len(),
            mtime_ms: modified_ms(&meta),
            is_file: meta.is_file(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(IngestStat {
            size: 0,
            mtime_ms: 0,
            is_file: false,
        }),
        Err(e) => Err(format!("cannot stat {path}: {e}")),
    }
}

/// Read a whole file as raw bytes. Returned as `tauri::ipc::Response` (the JS side gets
/// an `ArrayBuffer`, no JSON number-array blow-up — returning `Vec<u8>` here would
/// serialise as a JSON array and is exactly what `Response` exists to avoid).
/// `max_bytes` defaults to, and is clamped by, the 1.5 GiB hard cap; larger files are
/// refused by metadata size before any read happens.
#[tauri::command]
pub async fn ingest_read_bytes(
    path: String,
    max_bytes: Option<u64>,
) -> Result<tauri::ipc::Response, String> {
    // `fs::read` can buffer up to the 1.5 GiB cap; do it on the blocking
    // pool instead of the main thread (this used to be a sync command).
    // Clone the path in so the original stays available for the
    // task-failure message below.
    let path_for_blocking = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let path = path_for_blocking;
        let cap = max_bytes
            .unwrap_or(MAX_READ_BYTES_HARD_CAP)
            .min(MAX_READ_BYTES_HARD_CAP);
        let meta = fs::metadata(&path).map_err(|e| format!("cannot stat {path}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("not a file: {path}"));
        }
        if meta.len() > cap {
            return Err(format!(
                "file is {} bytes, over the {}-byte limit for ingest_read_bytes: {path}",
                meta.len(),
                cap
            ));
        }
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        if bytes.len() as u64 > cap {
            return Err(format!("file grew past the {cap}-byte limit while reading: {path}"));
        }
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| format!("ingest_read_bytes task failed for {path}: {e}"))?
}

// ---------------------------------------------------------------------------
// Watch folders: persisted store, commands, background poller
// (Electron: watch/{ipc,manager,ledger,folder-scanner}.ts — simplified, see module docs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LedgerEntry {
    name: String,
    size: u64,
    #[serde(rename = "mtimeMs")]
    mtime_ms: u64,
    at: u64,
    /// `"baseline"` | `"seen"` (ingest parked / retry reset) | terminal
    /// `"done"` | `"failed"` (export/render lane; see `watch_outcome_is_terminal`).
    outcome: String,
    /// T436 stable content identity (see `watch_file_fingerprint`): survives
    /// an mtime-only touch, unlike `mtime_ms`. Empty on legacy entries
    /// written before this field (load via serde default) and when the file
    /// could not be read at settle time; such entries dedupe on path+size.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    fingerprint: String,
}

/// Sample size for the head/tail content fingerprint (Electron `ledger.ts`).
const WATCH_FINGERPRINT_SAMPLE_BYTES: u64 = 256 * 1024;

/// Electron `ledger.ts` `fingerprintFile` shape (size + hash of the first and
/// last 256 KiB) with this module's std-only FNV-1a instead of SHA-1: a touch
/// (mtime-only change) keeps the same fingerprint, a content edit does not.
/// Returns `""` on any I/O error so callers fall back to the pre-T436
/// size/mtime handling instead of failing the poll.
fn watch_file_fingerprint(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let size = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return String::new(),
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |hash: &mut u64, bytes: &[u8]| {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&mut hash, size.to_string().as_bytes());
    let head_len = WATCH_FINGERPRINT_SAMPLE_BYTES.min(size) as usize;
    if head_len > 0 {
        let mut head = vec![0u8; head_len];
        if file.read_exact(&mut head).is_err() {
            return String::new();
        }
        mix(&mut hash, &head);
    }
    if size > WATCH_FINGERPRINT_SAMPLE_BYTES {
        let tail_len =
            WATCH_FINGERPRINT_SAMPLE_BYTES.min(size - WATCH_FINGERPRINT_SAMPLE_BYTES) as usize;
        if tail_len > 0 {
            if file.seek(SeekFrom::Start(size - tail_len as u64)).is_err() {
                return String::new();
            }
            let mut tail = vec![0u8; tail_len];
            if file.read_exact(&mut tail).is_err() {
                return String::new();
            }
            mix(&mut hash, &tail);
        }
    }
    format!("{size}-{hash:016x}")
}

/// T436 handled-version check at settle time, deliberately mtime-free: the
/// same path+size whose content fingerprint is unchanged is the same file
/// version even when its mtime moved (touch), so it must not re-emit or
/// re-render. Legacy entries (`fingerprint` empty, written before T436) have
/// no stored content hash to compare, so same path+size is the best stable
/// identity available for them; entries with a fingerprint require an exact
/// match (an unreadable file, fingerprint `""`, falls through to emit as
/// before T436).
fn ledger_content_matches(entry: &LedgerEntry, size: u64, fingerprint: &str) -> bool {
    if entry.size != size {
        return false;
    }
    if entry.fingerprint.is_empty() {
        return true;
    }
    !fingerprint.is_empty() && entry.fingerprint == fingerprint
}

fn default_true() -> bool {
    true
}
fn default_store_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WatchStoreFile {
    #[serde(default = "default_store_version")]
    version: u32,
    /// Global master switch, toggled by `watch_set_enabled`.
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    folders: Vec<WatchFolder>,
    /// `<folderId>` -> `<path>` -> entry.
    #[serde(default)]
    ledger: HashMap<String, HashMap<String, LedgerEntry>>,
}

impl Default for WatchStoreFile {
    fn default() -> Self {
        WatchStoreFile {
            version: 1,
            enabled: true,
            folders: Vec::new(),
            ledger: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct ScanFile {
    path: String,
    name: String,
    size: u64,
    modified_ms: u64,
    extension: String,
}

static WATCH_STORE_LOCK: Mutex<()> = Mutex::new(());
static WATCH_POLLER_STARTED: AtomicBool = AtomicBool::new(false);

fn lock_watch_store() -> MutexGuard<'static, ()> {
    WATCH_STORE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn watch_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("watch-folders.json"))
}

fn normalize_watch_kind(kind: &str) -> Option<String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "ingest" => Some("ingest".to_string()),
        // Electron calls this kind "export"; the task text also says "render".
        "export" | "render" => Some("export".to_string()),
        _ => None,
    }
}

// --- export/render lane (Electron `watch/render.ts`, simplified) ------------
//
// Resolution order for a folder's render settings (new fields win, the
// Electron struct fields / legacy ext sidecar are fallbacks; `load_watch_store`
// already merges the ext sidecar into the struct fields, so the poller passes
// no ext entry):
//   preset:  folder.preset -> folder.presetId -> ext "preset"/"presetId" -> defaults
//   output:  folder.output -> folder.outputDir -> ext "output"/"outputDir" -> <path>/output

/// Ledger outcomes that must never be processed again for the same file
/// version (`done`/`failed` written by this lane; `is_finished_outcome` is
/// defined with the T86 watch commands below and also covers the legacy
/// `rendered`/`imported`/`error` spellings).
fn watch_outcome_is_terminal(outcome: &str) -> bool {
    is_finished_outcome(outcome)
}

/// Width for an Electron export preset id (`WATCH_EXPORT_PRESET_IDS`):
/// the 1080p presets scale to 1920 wide, `4k` to 3840; `mp4`/`wav` keep the
/// source size. (Output is always MP4 in this lane, so `wav` degrades to
/// the defaults and audio-only sources fail into `failed/`.)
fn watch_preset_for_preset_id(preset_id: &str) -> WatchRenderPreset {
    let width = match preset_id {
        "1080p-high" | "1080p-60" => Some(1920),
        "4k" => Some(3840),
        _ => None,
    };
    WatchRenderPreset {
        width,
        height: None,
        crf: None,
    }
}

/// Strict `{ width?, height?, crf? }` object (the `preset` patch/add field):
/// numbers only, unknown keys rejected.
fn parse_watch_preset_value(value: &serde_json::Value) -> Result<WatchRenderPreset, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "\"preset\" must be an object.".to_string())?;
    let num = |key: &str, v: &serde_json::Value| -> Result<u64, String> {
        v.as_u64()
            .ok_or_else(|| format!("\"preset.{key}\" must be a non-negative integer."))
    };
    let mut preset = WatchRenderPreset::default();
    for (key, v) in obj {
        match key.as_str() {
            "width" => preset.width = Some(num(key, v)?),
            "height" => preset.height = Some(num(key, v)?),
            "crf" => {
                let crf = num(key, v)?;
                preset.crf = Some(
                    u32::try_from(crf)
                        .map_err(|_| "\"preset.crf\" is out of range.".to_string())?,
                );
            }
            other => {
                return Err(format!(
                    "Unknown watch folder preset field \"{other}\"."
                ))
            }
        }
    }
    Ok(preset)
}

fn watch_ext_string(ext: Option<&serde_json::Map<String, serde_json::Value>>, key: &str) -> Option<String> {
    ext.and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
}

fn watch_effective_preset(
    folder: &WatchFolder,
    ext: Option<&serde_json::Map<String, serde_json::Value>>,
) -> WatchRenderPreset {
    if let Some(preset) = &folder.preset {
        return preset.clone();
    }
    if let Some(preset_id) = folder.preset_id.as_deref().filter(|s| !s.trim().is_empty()) {
        return watch_preset_for_preset_id(preset_id);
    }
    // Legacy ext sidecar values not merged by `load_watch_store` (the poller
    // passes `None`: load already folds the ext store into the struct fields).
    if let Some(value) = ext.and_then(|m| m.get("preset")) {
        if let Ok(preset) = parse_watch_preset_value(value) {
            return preset;
        }
    }
    if let Some(preset_id) = watch_ext_string(ext, "presetId") {
        return watch_preset_for_preset_id(&preset_id);
    }
    WatchRenderPreset::default()
}

fn watch_export_output_dir(
    folder: &WatchFolder,
    ext: Option<&serde_json::Map<String, serde_json::Value>>,
) -> PathBuf {
    let configured = folder
        .output
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| folder.output_dir.clone().filter(|s| !s.trim().is_empty()))
        .or_else(|| watch_ext_string(ext, "output"))
        .or_else(|| watch_ext_string(ext, "outputDir"));
    match configured {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                Path::new(&folder.path).join(path)
            }
        }
        None => Path::new(&folder.path).join("output"),
    }
}

fn watch_file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "render".to_string())
}

/// Electron `uniquePath`: `base.ext`, then `base-1.ext`, `base-2.ext`, ...
/// (never overwrites an existing file).
fn watch_unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let dot_ext = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let mut candidate = dir.join(format!("{stem}{dot_ext}"));
    let mut n = 1u32;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}-{n}{dot_ext}"));
        n += 1;
    }
    candidate
}

/// Move a processed export source into `<folder>/<sub>` (`done`/`failed`),
/// creating the directory and never overwriting (Electron `moveAside`).
/// On failure the caller still records the ledger outcome, which keeps the
/// file from being processed again.
fn watch_move_aside(
    folder_path: &Path,
    src: &Path,
    sub: &str,
    error_text: Option<&str>,
) -> Result<PathBuf, String> {
    let dir = folder_path.join(sub);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let stem = watch_file_stem(src);
    let ext = extension_of_path(src);
    let target = watch_unique_path(&dir, &stem, &ext);
    fs::rename(src, &target)
        .map_err(|e| format!("cannot move {} to {}: {e}", src.display(), target.display()))?;
    if let Some(text) = error_text {
        let _ = fs::write(format!("{}.error.txt", target.to_string_lossy()), format!("{text}\n"));
    }
    Ok(target)
}

/// ffmpeg args for one export render: libx264 at the preset crf (default 23),
/// scaled when the preset carries a width (and/or height); even `-2`
/// dimensions keep the aspect ratio and satisfy H.264 4:2:0.
fn build_watch_render_args(src: &Path, out: &Path, preset: &WatchRenderPreset) -> Vec<String> {
    let crf = preset.crf.unwrap_or(23).min(51);
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        src.to_string_lossy().into_owned(),
    ];
    let width = preset.width.filter(|w| *w > 0);
    let height = preset.height.filter(|h| *h > 0);
    let scale = match (width, height) {
        (Some(w), Some(h)) => Some(format!("scale={w}:{h}")),
        (Some(w), None) => Some(format!("scale={w}:-2")),
        (None, Some(h)) => Some(format!("scale=-2:{h}")),
        (None, None) => None,
    };
    if let Some(scale) = scale {
        args.push("-vf".to_string());
        args.push(scale);
    }
    for arg in ["-c:v", "libx264", "-crf"] {
        args.push(arg.to_string());
    }
    args.push(crf.to_string());
    for arg in ["-pix_fmt", "yuv420p", "-movflags", "+faststart"] {
        args.push(arg.to_string());
    }
    args.push(out.to_string_lossy().into_owned());
    args
}

/// Render one file to `<output_dir>/<stem>.mp4` (Electron `renderMediaFile`
/// shape: hidden partial file renamed into place only on success, empty
/// output is a failure). Returns the final output path.
fn render_watch_export(
    ffmpeg: &Path,
    src: &Path,
    output_dir: &Path,
    preset: &WatchRenderPreset,
) -> Result<PathBuf, String> {
    fs::create_dir_all(output_dir)
        .map_err(|e| format!("cannot create {}: {e}", output_dir.display()))?;
    let stem = watch_file_stem(src);
    let partial = output_dir.join(format!(".{stem}.mp4.{}.partial.mp4", std::process::id()));
    let args = build_watch_render_args(src, &partial, preset);
    let output = run_ffmpeg(ffmpeg, &args)?;
    let finish = |partial: &Path| -> Result<PathBuf, String> {
        let final_path = watch_unique_path(output_dir, &stem, "mp4");
        fs::rename(partial, final_path.clone()).map_err(|e| {
            let _ = fs::remove_file(partial);
            format!("cannot store {}: {e}", final_path.display())
        })?;
        Ok(final_path)
    };
    if !output.status.success() {
        let _ = fs::remove_file(&partial);
        let tail = last_error_lines(&output.stderr);
        let code = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        return Err(format!(
            "ffmpeg exited with code {code}{}",
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        ));
    }
    match fs::metadata(&partial) {
        Ok(meta) if meta.len() > 0 => finish(&partial),
        _ => {
            let _ = fs::remove_file(&partial);
            Err("ffmpeg produced an empty file.".to_string())
        }
    }
}

/// One export/render job: render, then move the source aside. Returns
/// `(outcome, output_path, error)` with outcome `"done"` | `"failed"`; the
/// moves are best-effort (the terminal ledger outcome is authoritative).
fn process_watch_export_file(
    ffmpeg: &Path,
    folder: &WatchFolder,
    ext: Option<&serde_json::Map<String, serde_json::Value>>,
    file: &ScanFile,
) -> (String, Option<PathBuf>, Option<String>) {
    let src = Path::new(&file.path);
    let root = Path::new(&folder.path);
    let preset = watch_effective_preset(folder, ext);
    let output_dir = watch_export_output_dir(folder, ext);
    match render_watch_export(ffmpeg, src, &output_dir, &preset) {
        Ok(output_path) => {
            let _ = watch_move_aside(root, src, "done", None);
            ("done".to_string(), Some(output_path), None)
        }
        Err(error) => {
            let _ = watch_move_aside(root, src, "failed", Some(&error));
            ("failed".to_string(), None, Some(error))
        }
    }
}

fn load_watch_store(path: &Path) -> WatchStoreFile {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return WatchStoreFile::default(),
    };
    let mut store: WatchStoreFile = serde_json::from_str(&text).unwrap_or_default();
    store.version = 1;
    // Drop unusable entries on load (Electron schema-validates the same way): non-empty id,
    // absolute path, recognised kind; normalise "render" -> "export"; dedup by id and path.
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    store.folders.retain(|f| {
        if normalize_watch_kind(&f.kind).is_none() {
            return false;
        }
        if f.id.is_empty() || !Path::new(&f.path).is_absolute() {
            return false;
        }
        let path_key = same_path_key(&f.path);
        if seen_ids.contains(&f.id) || seen_paths.contains(&path_key) {
            return false;
        }
        seen_ids.insert(f.id.clone());
        seen_paths.insert(path_key);
        true
    });
    // T166 migration: fold any legacy T86 ext-sidecar values into the
    // folders for keys the main file does not carry yet (pre-T166 main
    // files lack the new keys entirely, so the ext wins there; once the
    // main store is saved by the new code every key is present and the
    // ext is ignored).
    merge_legacy_watch_ext(&mut store, &text, path);
    for f in &mut store.folders {
        if let Some(kind) = normalize_watch_kind(&f.kind) {
            f.kind = kind;
        }
        // Sanitise the Electron config fields the same way
        // `parse_watch_patch` validates them on write (hand-edited store
        // files and legacy-ext values included).
        let bad_preset = f
            .preset_id
            .as_deref()
            .map(|p| !WATCH_PRESET_IDS.contains(&p))
            .unwrap_or(false);
        if bad_preset {
            f.preset_id = None;
        }
        let bad_output = f
            .output_dir
            .as_deref()
            .map(|o| !o.is_empty() && !Path::new(o).is_absolute())
            .unwrap_or(false);
        if bad_output {
            f.output_dir = None;
        }
        let long_bin = f
            .bin
            .as_deref()
            .map(|b| b.chars().count() > 200)
            .unwrap_or(false);
        if long_bin {
            f.bin = None;
        }
    }
    store
}

/// Merge the legacy T86 sidecar (`watch-folders-ext.json`, folderId -> patch
/// object) into `store` for fields whose key is absent from the folder's
/// entry in the main store file (`main_text`). Read-only: the ext file is
/// never written any more and becomes inert once the main store has been
/// saved with the new keys present. Best-effort: any parse problem leaves
/// the serde-default fields (`None`/`false`) untouched.
fn merge_legacy_watch_ext(store: &mut WatchStoreFile, main_text: &str, store_path: &Path) {
    let Ok(main_value) = serde_json::from_str::<serde_json::Value>(main_text) else {
        return;
    };
    let Some(main_folders) = main_value.get("folders").and_then(|v| v.as_array()) else {
        return;
    };
    let mut present: HashMap<String, HashSet<String>> = HashMap::new();
    for entry in main_folders {
        if let (Some(id), Some(obj)) = (
            entry.get("id").and_then(|v| v.as_str()),
            entry.as_object(),
        ) {
            present.insert(id.to_string(), obj.keys().cloned().collect());
        }
    }
    let ext_path = store_path.with_file_name("watch-folders-ext.json");
    let Ok(ext_text) = fs::read_to_string(&ext_path) else {
        return;
    };
    let ext_map: HashMap<String, serde_json::Map<String, serde_json::Value>> =
        match serde_json::from_str(&ext_text) {
            Ok(m) => m,
            Err(_) => return,
        };
    for folder in &mut store.folders {
        let Some(keys) = present.get(&folder.id) else {
            continue;
        };
        let Some(ext) = ext_map.get(&folder.id) else {
            continue;
        };
        if !keys.contains("bin") {
            if let Some(s) = ext.get("bin").and_then(|v| v.as_str()) {
                folder.bin = Some(s.to_string());
            }
        }
        if !keys.contains("presetId") {
            if let Some(s) = ext.get("presetId").and_then(|v| v.as_str()) {
                folder.preset_id = Some(s.to_string());
            }
        }
        if !keys.contains("outputDir") {
            if let Some(s) = ext.get("outputDir").and_then(|v| v.as_str()) {
                folder.output_dir = Some(s.to_string());
            }
        }
        if !keys.contains("createProxies") {
            if let Some(b) = ext.get("createProxies").and_then(|v| v.as_bool()) {
                folder.create_proxies = b;
            }
        }
        if !keys.contains("includeProjects") {
            if let Some(b) = ext.get("includeProjects").and_then(|v| v.as_bool()) {
                folder.include_projects = b;
            }
        }
        if !keys.contains("processExisting") {
            if let Some(b) = ext.get("processExisting").and_then(|v| v.as_bool()) {
                folder.process_existing = b;
            }
        }
    }
}

fn save_watch_store(path: &Path, store: &WatchStoreFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(store)
        .map_err(|e| format!("cannot serialise watch store: {e}"))?;
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot replace {}: {e}", path.display()));
    }
    Ok(())
}

fn strip_verbatim_prefix(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        p.to_string()
    }
}

/// Path comparison key: Windows paths are case-insensitive and separator-agnostic.
fn same_path_key(p: &str) -> String {
    p.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn config_from_store(store: &WatchStoreFile) -> WatchConfig {
    WatchConfig {
        enabled: store.enabled,
        folders: store.folders.clone(),
    }
}

/// Manual recursive scan (no walkdir crate): depth-capped, ignored names and
/// `done|failed|output` subfolders skipped, only kind-relevant media files returned,
/// sorted by path for deterministic batches.
fn scan_folder(root: &Path, kind: &str) -> Vec<ScanFile> {
    fn is_relevant(kind: &str, ext: &str) -> bool {
        match media_type_of_ext(ext) {
            None => false,
            Some(_) if kind == "ingest" => true,
            Some("video") | Some("audio") => true, // export/render kinds
            _ => false,                             // images are ingest-only
        }
    }
    fn scan_into(dir: &Path, kind: &str, depth: usize, out: &mut Vec<ScanFile>) {
        if depth > MAX_SCAN_DEPTH {
            return;
        }
        let read = match fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => return,
        };
        let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if is_ignored_name(&name) {
                continue;
            }
            let Ok(meta) = fs::metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                // Electron watches only the top level, so its done/failed/output
                // bookkeeping folders are never rescanned; mirror that recursively.
                if matches!(name.as_str(), "done" | "failed" | "output") {
                    continue;
                }
                scan_into(&p, kind, depth + 1, out);
            } else if meta.is_file() {
                let ext = extension_of_path(&p);
                if !is_relevant(kind, &ext) {
                    continue;
                }
                out.push(ScanFile {
                    path: p.to_string_lossy().into_owned(),
                    name,
                    size: meta.len(),
                    modified_ms: modified_ms(&meta),
                    extension: ext,
                });
            }
        }
    }
    let mut out = Vec::new();
    scan_into(root, kind, 0, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// Current watch configuration (global `enabled` + folders). Also lazily starts the
/// background poller, so a frontend that only ever calls `watch_list` still gets events.
#[tauri::command]
pub fn watch_list(app: AppHandle) -> Result<WatchConfig, String> {
    start_watch_poller(app.clone());
    let path = watch_file_path(&app)?;
    let _guard = lock_watch_store();
    Ok(config_from_store(&load_watch_store(&path)))
}

/// Add a folder to watch. `folder` must be an absolute path to an existing directory
/// that is not a drive root (Electron `manager.add` validation, minus canonical-path
/// symlink resolution failures being errors). Existing files are baselined into the
/// ledger (not emitted). `kind`: `"ingest"`, `"export"` or `"render"` (= export).
/// Optional export settings pass through onto the folder JSON: `preset`
/// (`{ width?, height?, crf? }`), `output`, and the Electron spellings
/// `outputDir` / `presetId` are all stored on the folder (empty = unset);
/// the poller prefers `preset`/`output` and falls back to `presetId`/`outputDir`.
#[tauri::command]
pub fn watch_add(
    app: AppHandle,
    folder: String,
    kind: String,
    preset: Option<WatchRenderPreset>,
    output: Option<String>,
    output_dir: Option<String>,
    preset_id: Option<String>,
) -> Result<WatchFolder, String> {
    let kind_norm = normalize_watch_kind(&kind).ok_or_else(|| {
        format!("unknown watch folder kind \"{kind}\" (expected \"ingest\" or \"export\")")
    })?;
    let folder_path = PathBuf::from(&folder);
    if !folder_path.is_absolute() {
        return Err("Choose a folder.".to_string());
    }
    let real = fs::canonicalize(&folder_path)
        .map_err(|_| "That folder does not exist.".to_string())?;
    if !real.is_dir() {
        return Err("That folder does not exist.".to_string());
    }
    // Windows canonicalize yields a verbatim path (`\\?\C:\...`); strip the prefix so the
    // stored path, ledger keys and emitted paths match what the user picked.
    let real_str = strip_verbatim_prefix(&real.to_string_lossy());
    if Path::new(&real_str).parent().is_none() {
        return Err("Choose a folder, not the whole drive.".to_string());
    }
    let path = watch_file_path(&app)?;
    {
        let _guard = lock_watch_store();
        let store = load_watch_store(&path);
        if store
            .folders
            .iter()
            .any(|f| same_path_key(&f.path) == same_path_key(&real_str))
        {
            return Err("That folder is already being watched.".to_string());
        }
    }
    // Baseline scan outside the lock; rechecked under the lock before inserting.
    let baseline_files = scan_folder(Path::new(&real_str), &kind_norm);
    let non_empty = |value: Option<String>| value.filter(|s| !s.trim().is_empty());
    let created = WatchFolder {
        id: new_folder_id(&real_str),
        path: real_str,
        kind: kind_norm,
        enabled: true,
        preset,
        output: non_empty(output),
        bin: None,
        preset_id: non_empty(preset_id),
        output_dir: non_empty(output_dir),
        create_proxies: false,
        include_projects: false,
        process_existing: false,
    };
    {
        let _guard = lock_watch_store();
        let mut store = load_watch_store(&path);
        if store
            .folders
            .iter()
            .any(|f| same_path_key(&f.path) == same_path_key(&created.path))
        {
            return Err("That folder is already being watched.".to_string());
        }
        store.folders.push(created.clone());
        let at = now_ms();
        let ledger = store.ledger.entry(created.id.clone()).or_default();
        for f in &baseline_files {
            ledger.insert(
                f.path.clone(),
                LedgerEntry {
                    name: f.name.clone(),
                    size: f.size,
                    mtime_ms: f.modified_ms,
                    at,
                    outcome: "baseline".to_string(),
                    fingerprint: watch_file_fingerprint(Path::new(&f.path)),
                },
            );
        }
        save_watch_store(&path, &store)?;
    }
    start_watch_poller(app.clone());
    Ok(created)
}

/// Remove a watch folder and drop its ledger (Electron `manager.remove` + `ledger.dropFolder`).
/// Unknown ids are a silent no-op, as in Electron.
#[tauri::command]
pub fn watch_remove(app: AppHandle, id: String) -> Result<(), String> {
    let path = watch_file_path(&app)?;
    let _guard = lock_watch_store();
    let mut store = load_watch_store(&path);
    store.folders.retain(|f| f.id != id);
    store.ledger.remove(&id);
    save_watch_store(&path, &store)
}

/// Global watch master switch (persisted as the store's top-level `enabled`).
/// Per-folder `enabled` flags are set at creation and preserved; the poller skips the
/// whole run while the global switch is off.
#[tauri::command]
pub fn watch_set_enabled(app: AppHandle, enabled: bool) -> Result<WatchConfig, String> {
    start_watch_poller(app.clone());
    let path = watch_file_path(&app)?;
    let _guard = lock_watch_store();
    let mut store = load_watch_store(&path);
    store.enabled = enabled;
    save_watch_store(&path, &store)?;
    Ok(config_from_store(&store))
}

/// Start the single background poll thread (idempotent). Safe to call from lib.rs
/// `setup` or lazily from any `watch_*` command. The thread sleeps 2 s between polls
/// and lives for the process lifetime. A panic inside one poll is caught in the loop
/// below so the thread survives it; `Builder::spawn` (not the panicking
/// `thread::spawn`, which panics on OS thread-creation failure) lets a spawn
/// failure be logged and retried on the next lazy start instead.
pub fn start_watch_poller(app: AppHandle) {
    if WATCH_POLLER_STARTED.swap(true, AtomicOrdering::SeqCst) {
        return;
    }
    // `thread::spawn` panics if the OS refuses the new thread; `Builder::spawn`
    // returns that as `Err(..)` instead, so it can be logged here. The returned
    // handle is dropped (thread detached), same as before.
    let spawn_result = std::thread::Builder::new()
        .name("watch-poller".to_string())
        .spawn(move || {
            // (folderId, path) -> (size, mtimeMs, poll index first seen at that version)
            let mut pending: HashMap<(String, String), (u64, u64, u64)> = HashMap::new();
            let mut poll_index: u64 = 0;
            loop {
                std::thread::sleep(Duration::from_secs(WATCH_POLL_SECS));
                poll_index += 1;
                // Catch a panic from one poll so it cannot kill the poller thread:
                // log and continue with the next poll. `AssertUnwindSafe` is required
                // because the closure borrows `pending`/`app` mutably; that is sound
                // here because a panicking poll may leave `pending` partially updated
                // (the next poll re-detects unsettled files) and the watch-store lock
                // is poison-tolerant (`lock_watch_store` recovers via `into_inner`)
                // over a ledger that is reloaded from disk every poll.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    poll_watch_once(&app, &mut pending, poll_index);
                }));
                if let Err(payload) = result {
                    let message = if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else if let Some(s) = payload.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else {
                        "unknown panic payload".to_string()
                    };
                    eprintln!(
                        "[watch-poller] poll_watch_once panicked (poll {poll_index}): {message}; continuing"
                    );
                    continue;
                }
            }
        });
    if let Err(e) = spawn_result {
        // Allow a later `watch_*` call to retry the lazy start.
        WATCH_POLLER_STARTED.store(false, AtomicOrdering::SeqCst);
        eprintln!("[watch-poller] failed to start poll thread: {e}");
    }
}

fn poll_watch_once(
    app: &AppHandle,
    pending: &mut HashMap<(String, String), (u64, u64, u64)>,
    poll_index: u64,
) {
    let Ok(path) = watch_file_path(app) else {
        return;
    };
    let snapshot = {
        let _guard = lock_watch_store();
        load_watch_store(&path)
    };
    if !snapshot.enabled {
        pending.clear();
        return;
    }
    let active_folders: Vec<WatchFolder> = snapshot
        .folders
        .iter()
        .filter(|f| f.enabled)
        .cloned()
        .collect();
    if active_folders.is_empty() {
        pending.clear();
        return;
    }

    let mut present: HashSet<(String, String)> = HashSet::new();
    let mut batches: Vec<WatchChangedEvent> = Vec::new();
    let mut ready_updates: Vec<(String, ScanFile, String)> = Vec::new();
    // T436: settled files whose content is unchanged since the ledger entry
    // (mtime-only touch) — ledger mtime refresh only, no emit/render.
    let mut touch_refreshes: Vec<(String, ScanFile, String)> = Vec::new();
    // Settled export/render files awaiting their (synchronous) render below.
    let mut export_ready: Vec<(WatchFolder, ScanFile, String)> = Vec::new();

    for folder in &active_folders {
        let files = scan_folder(Path::new(&folder.path), &folder.kind);
        let mut changed_files: Vec<WatchChangedFile> = Vec::new();
        for f in files {
            let key = (folder.id.clone(), f.path.clone());
            present.insert(key.clone());
            let ledger_entry = snapshot
                .ledger
                .get(&folder.id)
                .and_then(|m| m.get(&f.path));
            if let Some(e) = ledger_entry {
                if e.size == f.size && e.mtime_ms == f.modified_ms {
                    pending.remove(&key);
                    // Same file version already handled: baseline files stay
                    // skipped and terminal outcomes (`done`/`failed`/...) are
                    // never re-rendered. The one exception is an export file
                    // reset to `seen` by `watch_folders_retry`: re-render it.
                    if folder.kind != "ingest" && e.outcome == "seen" {
                        let fingerprint = watch_file_fingerprint(Path::new(&f.path));
                        export_ready.push((folder.clone(), f, fingerprint));
                    }
                    continue;
                }
            }
            // Copied out first: the match arms below mutate `pending`.
            match pending.get(&key).copied() {
                Some((size, mtime, first_poll))
                    if size == f.size && mtime == f.modified_ms =>
                {
                    // Unchanged since an earlier poll: the copy has settled. Emit once
                    // and record in the ledger so later polls stay silent.
                    if poll_index > first_poll {
                        // T436: fingerprint the settled file before deciding.
                        // Same size+content as the ledger entry but a new mtime
                        // is a touch of an already-handled file, not a change:
                        // refresh the ledger mtime silently instead of emitting
                        // a duplicate import/render. Export `seen` (a retry
                        // reset awaiting its render) is exempt so a touch
                        // cannot cancel an explicit retry.
                        let fingerprint = watch_file_fingerprint(Path::new(&f.path));
                        let already_handled = ledger_entry.map_or(false, |e| {
                            !(folder.kind != "ingest" && e.outcome == "seen")
                                && ledger_content_matches(e, f.size, &fingerprint)
                        });
                        if already_handled {
                            touch_refreshes.push((folder.id.clone(), f, fingerprint));
                        } else if folder.kind == "ingest" {
                            // Parked: emit "waiting" for the renderer to import.
                            changed_files.push(WatchChangedFile {
                                path: f.path.clone(),
                                name: f.name.clone(),
                                size: f.size,
                                modified_ms: f.modified_ms,
                                extension: if f.extension.is_empty() {
                                    None
                                } else {
                                    Some(f.extension.clone())
                                },
                                change: if ledger_entry.is_some() {
                                    "changed".to_string()
                                } else {
                                    "new".to_string()
                                },
                                outcome: None,
                                output_path: None,
                                error: None,
                            });
                            ready_updates.push((folder.id.clone(), f, fingerprint));
                        } else {
                            // Export/render: rendered synchronously below; the
                            // emitted batch carries the done/failed outcome.
                            export_ready.push((folder.clone(), f, fingerprint));
                        }
                        pending.remove(&key);
                    }
                }
                _ => {
                    pending.insert(key, (f.size, f.modified_ms, poll_index));
                }
            }
        }
        if !changed_files.is_empty() {
            batches.push(WatchChangedEvent {
                folder_id: folder.id.clone(),
                kind: folder.kind.clone(),
                // Only ingest reaches this batch: parked as "waiting" (no
                // project context in Rust — the renderer imports it). Export
                // batches are built after rendering, below.
                state: "waiting".to_string(),
                outcome: None,
                files: changed_files,
            });
        }
    }
    pending.retain(|key, _| present.contains(key));

    // Export/render lane: render settled files one at a time (Electron's
    // single render lane), move sources to done/failed/, and queue the
    // terminal ledger outcomes. Runs outside the store lock; ffmpeg is the
    // module resolver (`resolve_ffmpeg`). `load_watch_store` has already
    // merged any legacy ext-sidecar preset/output into the folder fields.
    let mut export_updates: Vec<(String, ScanFile, String, String)> = Vec::new();
    if !export_ready.is_empty() {
        let ffmpeg = resolve_ffmpeg(app);
        for (folder, f, fingerprint) in &export_ready {
            if let Some(e) = snapshot
                .ledger
                .get(&folder.id)
                .and_then(|m| m.get(&f.path))
            {
                if e.size == f.size
                    && e.mtime_ms == f.modified_ms
                    && watch_outcome_is_terminal(&e.outcome)
                {
                    continue;
                }
            }
            let change = if snapshot
                .ledger
                .get(&folder.id)
                .map(|m| m.contains_key(&f.path))
                .unwrap_or(false)
            {
                "changed"
            } else {
                "new"
            };
            let (outcome, output_path, error) =
                process_watch_export_file(&ffmpeg, folder, None, f);
            batches.push(WatchChangedEvent {
                folder_id: folder.id.clone(),
                kind: folder.kind.clone(),
                state: outcome.clone(),
                outcome: Some(outcome.clone()),
                files: vec![WatchChangedFile {
                    path: f.path.clone(),
                    name: f.name.clone(),
                    size: f.size,
                    modified_ms: f.modified_ms,
                    extension: if f.extension.is_empty() {
                        None
                    } else {
                        Some(f.extension.clone())
                    },
                    change: change.to_string(),
                    outcome: Some(outcome.clone()),
                    output_path: output_path.map(|p| p.to_string_lossy().into_owned()),
                    error,
                }],
            });
            export_updates.push((folder.id.clone(), f.clone(), outcome, fingerprint.clone()));
        }
    }

    // Terminal entries survive pruning: their sources were moved to
    // done/failed/, so they are absent from `present` by design (a re-dropped
    // identical file is then recognised as already handled). Non-terminal
    // entries for vanished files are pruned as before.
    let prune_needed = snapshot.ledger.iter().any(|(folder_id, entries)| {
        active_folders.iter().any(|f| &f.id == folder_id)
            && entries.iter().any(|(p, e)| {
                !present.contains(&(folder_id.clone(), p.clone()))
                    && !watch_outcome_is_terminal(&e.outcome)
            })
    });
    if !ready_updates.is_empty()
        || !export_updates.is_empty()
        || !touch_refreshes.is_empty()
        || prune_needed
    {
        let _guard = lock_watch_store();
        let mut store = load_watch_store(&path);
        let at = now_ms();
        // T436 touch refresh: absorb the new mtime into the existing entry
        // (outcome preserved) so later polls take the exact-match fast path.
        // Only updates an entry that still exists in the reloaded store.
        for (folder_id, f, fingerprint) in &touch_refreshes {
            if let Some(entry) = store
                .ledger
                .get_mut(folder_id)
                .and_then(|m| m.get_mut(&f.path))
            {
                entry.size = f.size;
                entry.mtime_ms = f.modified_ms;
                entry.at = at;
                if !fingerprint.is_empty() {
                    entry.fingerprint = fingerprint.clone();
                }
            }
        }
        for (folder_id, f, fingerprint) in &ready_updates {
            store
                .ledger
                .entry(folder_id.clone())
                .or_default()
                .insert(
                    f.path.clone(),
                    LedgerEntry {
                        name: f.name.clone(),
                        size: f.size,
                        mtime_ms: f.modified_ms,
                        at,
                        outcome: "seen".to_string(),
                        fingerprint: fingerprint.clone(),
                    },
                );
        }
        for (folder_id, f, outcome, fingerprint) in &export_updates {
            store
                .ledger
                .entry(folder_id.clone())
                .or_default()
                .insert(
                    f.path.clone(),
                    LedgerEntry {
                        name: f.name.clone(),
                        size: f.size,
                        mtime_ms: f.modified_ms,
                        at,
                        outcome: outcome.clone(),
                        fingerprint: fingerprint.clone(),
                    },
                );
        }
        for folder in &active_folders {
            if let Some(entries) = store.ledger.get_mut(&folder.id) {
                let folder_id = folder.id.clone();
                entries.retain(|p, e| {
                    present.contains(&(folder_id.clone(), p.clone()))
                        || watch_outcome_is_terminal(&e.outcome)
                });
            }
        }
        let _ = save_watch_store(&path, &store);
    }

    for batch in &batches {
        let _ = app.emit("watch://changed", batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Realistic `ffmpeg -hide_banner -i` stderr: progressive H.264 video
    // (square pixels, `rotate` + `timecode` metadata) and one stereo AAC stream.
    const SAMPLE: &str = r#"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Metadata:
    major_brand     : isom
  Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s
  Stream #0:0(und): Video: h264 (High), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 25 fps, 25 tbr, 90k tbn, 50 tbc (default)
    Metadata:
      rotate          : 90
      timecode        : 01:02:03:04
  Stream #0:1(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)
    Metadata:
      language        : eng
"#;

    #[test]
    fn parse_ffmpeg_probe_reads_container_duration_video_and_audio() {
        let probe = parse_ffmpeg_probe(SAMPLE);
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        let duration = probe.duration.expect("duration");
        assert!((duration - 83.45).abs() < 1e-9, "duration was {duration}");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.rotation, Some(90));
        assert_eq!(probe.start_timecode.as_deref(), Some("01:02:03:04"));
        // SAR 1:1 is square, so no pixel aspect ratio is reported, and the
        // progressive stream is not flagged interlaced.
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 2);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
    }

    #[test]
    fn parse_ffmpeg_probe_reads_multiple_audio_streams_and_layout_channels() {
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:00:10.00, start: 0.000000, bitrate: 192 kb/s\n\
              Stream #0:0(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s\n\
              Stream #0:1(und): Audio: ac3, 48000 Hz, 5.1(side), 384 kb/s\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 2);
        assert_eq!(probe.audio_streams[0].codec, "aac");
        assert_eq!(probe.audio_streams[0].channels, 2);
        assert_eq!(probe.audio_streams[0].language.as_deref(), Some("eng"));
        // `und` is normalised away, and `5.1(side)` counts 5 + 1 channels.
        assert_eq!(probe.audio_streams[1].index, 1);
        assert_eq!(probe.audio_streams[1].codec, "ac3");
        assert_eq!(probe.audio_streams[1].channels, 6);
        assert_eq!(probe.audio_streams[1].sample_rate, 48000);
        assert_eq!(probe.audio_streams[1].language, None);
    }

    #[test]
    fn parse_ffmpeg_probe_reads_interlaced_stream_with_non_square_sar() {
        let stderr = "Input #0, mpegts, from 'clip.ts':\n\
              Duration: 00:00:05.50, start: 1.400000, bitrate: 4000 kb/s\n\
              Stream #0:0: Video: mpeg2video (Main), yuv420p(tv, top coded first(progressive)), 720x480 [SAR 8:9 DAR 4:3], 29.97 fps, 29.97 tbr, 90000 tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.duration, Some(5.5));
        assert_eq!(probe.video_codec.as_deref(), Some("mpeg2video"));
        assert_eq!(probe.width, Some(720));
        assert_eq!(probe.height, Some(480));
        let fps = probe.frame_rate.expect("frame rate");
        assert!((fps - 29.97).abs() < 1e-9, "frame rate was {fps}");
        assert_eq!(probe.interlaced, Some(true));
        assert_eq!(probe.field_order.as_deref(), Some("upper"));
        assert_eq!(probe.pixel_aspect_ratio, Some(8.0 / 9.0));
        assert!(probe.has_video);
        assert!(!probe.has_audio);
    }

    #[test]
    fn parse_ffmpeg_probe_does_not_count_attached_picture_as_video() {
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:03:00.00, start: 0.025056, bitrate: 128 kb/s\n\
              Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s\n\
              Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc, bt470bg/unknown/unknown), 500x500 [SAR 1:1 DAR 1:1], 90k tbn (attached pic)\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.duration, Some(180.0));
        assert!(probe.has_audio);
        assert!(!probe.has_video);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].codec, "mp3");
        assert_eq!(probe.audio_streams[0].sample_rate, 44100);
        assert_eq!(probe.audio_streams[0].channels, 2);
    }

    #[test]
    fn parse_ffmpeg_probe_empty_or_garbage_stderr_yields_defaults() {
        for stderr in ["", "ffmpeg version 6.1\nno streams here"] {
            let probe = parse_ffmpeg_probe(stderr);
            assert_eq!(probe.duration, None);
            assert_eq!(probe.width, None);
            assert_eq!(probe.height, None);
            assert_eq!(probe.frame_rate, None);
            assert_eq!(probe.video_codec, None);
            assert_eq!(probe.rotation, None);
            assert_eq!(probe.container, None);
            assert!(!probe.has_video);
            assert!(!probe.has_audio);
            assert!(probe.audio_streams.is_empty());
        }
    }

    #[test]
    fn natural_cmp_orders_digit_runs_numerically_and_ignores_case() {
        assert_eq!(natural_cmp("clip2", "clip10"), Ordering::Less);
        assert_eq!(natural_cmp("clip10", "clip2"), Ordering::Greater);
        assert_eq!(natural_cmp("clip2", "clip2"), Ordering::Equal);
        assert_eq!(natural_cmp("Clip2", "clip2"), Ordering::Equal);
        assert_eq!(natural_cmp("a2b3", "a2b10"), Ordering::Less);
        assert_eq!(natural_cmp("file", "file1"), Ordering::Less);
        assert_eq!(natural_cmp("", ""), Ordering::Equal);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
    }

    #[test]
    fn natural_cmp_sorts_numbered_names_in_natural_order() {
        let mut names = vec!["clip10", "clip2", "clip1"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["clip1", "clip2", "clip10"]);
    }

    #[test]
    fn small_pure_helpers_for_extensions_visibility_and_hashing() {
        assert_eq!(extension_of_path(Path::new("CLIP.MP4")), "mp4");
        assert_eq!(extension_of_path(Path::new("noext")), "");
        assert_eq!(media_type_of_ext("mp4"), Some("video"));
        assert_eq!(media_type_of_ext("mp3"), Some("audio"));
        assert_eq!(media_type_of_ext("png"), Some("image"));
        assert_eq!(media_type_of_ext("txt"), None);

        assert!(is_hidden_listing_name(".hidden"));
        assert!(is_hidden_listing_name("$RECYCLE.BIN"));
        assert!(is_hidden_listing_name("System Volume Information"));
        assert!(!is_hidden_listing_name("clip.mp4"));

        assert!(is_ignored_name("clip.mp4.part"));
        assert!(is_ignored_name("Thumbs.db"));
        assert!(!is_ignored_name("clip.mp4"));

        // FNV-1a offset basis for empty input; deterministic, input-sensitive.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"clip.mp4"), fnv1a64(b"clip.mp4"));
        assert_ne!(fnv1a64(b"a"), fnv1a64(b"b"));
    }
}

// ---------------------------------------------------------------------------
// Media Browser remaining commands (T57): filmstrip, preview, prepareImport,
// probeClip, readXmp, writeSidecar.
//
// Electron surface (preload `mediaBrowser`, 9 methods; `places`/`list`/
// `thumbnail` already implemented above). The Tauri shim
// (`apps/web/src/desktop/tauri-bridge.ts`) invokes these names verbatim,
// passing the Electron argument objects through unchanged:
//
// | preload method | Electron ipc.ts handler            | Tauri command (this section)      |
// |----------------|------------------------------------|-----------------------------------|
// | filmstrip      | filmstripOf(clip,count??10,width?? | media_browser_filmstrip           |
// |                |   240) -> {duration,frames[]dataU} |                                   |
// | preview        | buildPreview + bytes in memory     | media_browser_preview             |
// |                |   -> {data,duration,truncated}     |                                   |
// | prepareImport  | prepareClipFile(clip)              | media_browser_prepare_import      |
// |                |   -> {path,name,duration,joined}   |                                   |
// | probeClip      | probeClip(clip)                    | media_browser_probe_clip          |
// | probeClip      |   -> {duration,segmentDurations,   |                                   |
// |                |        width?,height?,frameRate?,  |                                   |
// |                |        videoCodec?}                |                                   |
// | readXmp        | readXmpOfFile(path)              | media_browser_read_xmp            |
// | writeSidecar   | writeSidecarFor(path,fields)     | media_browser_write_sidecar       |
// |                |   -> {path}                      |                                   |
//
// Deliberate deviations / honest gaps vs Electron (see also the preview
// return-shape note in the module docs):
// - `preview` returns the transcoded file's cache `path` instead of the mp4
//   bytes (`{data, duration, truncated}` in Electron). Tauri cannot put raw
//   bytes inside a JSON struct without a number-array blow-up, and a bare
//   `tauri::ipc::Response` would lose `duration`/`truncated`. The existing
//   shim passes the result through verbatim, so until the shim materialises
//   bytes from `path` (e.g. via `ingest_read_bytes`, as `media-browser.ts`
//   already does for prepared imports) the renderer's `preview.data` will be
//   undefined. Fix belongs in tauri-bridge.ts, not in this file.
// - `filmstrip` frames are JPEG data URLs exactly like Electron (works in the
//   webview's `<img src>` today); the extra `path` field holds a composed
//   tile-sheet PNG built from the extracted frames when composition succeeds.
// - Frame extraction is sequential (Electron runs 3 at a time); spanned clips
//   map each position onto its segment exactly like Electron `filmstripOf`.
// - Cache layout mirrors Electron `userData/media-browser`: `joined/`,
//   `previews/`, `lists/`, plus `filmstrip/<key>/` here. Cache keys are
//   FNV-1a over segment paths + size/mtime (Electron used SHA-256 over the
//   same inputs; keys are internal-only, so the hash choice is invisible).
// - Each clip command also accepts a flattened `{ path }` (or, for
//   prepareImport, `{ src, destDir }` copy-with-dedupe) fallback, so a plain
//   path-based caller works without a shim change. The `{ clip }` shape the
//   shim actually sends always wins when present.
// - XMP parsing is a minimal hand-written tag scanner (no XML crate):
//   element and Description-attribute forms of the dc/xmpDM fields the
//   Metadata panel edits, namespace-prefix resolution via `xmlns:`
//   declarations (with canonical dc/xmpDM/rdf fallbacks). Embedded packets
//   are found by scanning the head/tail of the file for `<?xpacket` /
//   `<x:xmpmeta` markers (Electron walks MP4 boxes / JPEG APP1 properly;
//   packets in the middle of a >8 MiB file, or split across the head/tail
//   seam, are missed). Unknown sidecar properties are preserved verbatim on
//   write; unknown *attributes* on the existing Description are dropped.
// ---------------------------------------------------------------------------

const PREVIEW_MAX_SECONDS: f64 = 300.0;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipSegmentRef {
    pub path: String,
    pub audio_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipRef {
    pub name: String,
    pub kind: String,
    pub segments: Vec<ClipSegmentRef>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmstripResult {
    pub duration: f64,
    /// Per-position JPEG data URLs (`null` where no frame could be read),
    /// mirroring Electron `filmstripOf`.
    pub frames: Vec<Option<String>>,
    /// Composed tile-sheet PNG in the cache, when composition succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipProbeResult {
    pub duration: f64,
    pub segment_durations: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrepareImportResult {
    pub path: String,
    pub name: String,
    pub duration: f64,
    pub joined: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewResult {
    pub path: String,
    pub duration: f64,
    pub truncated: bool,
}

/// Standard-alphabet base64 (no crate; same hand-rolled approach as
/// `plughost_live.rs`). Used for filmstrip JPEG data URLs.
fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0b0000_0011) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 0b0000_1111) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 0b0011_1111) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn media_browser_cache_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("media-browser"))
}

fn stat_size_mtime_ms(path: &str) -> (u64, u64) {
    fs::metadata(path)
        .map(|m| (m.len(), modified_ms(&m)))
        .unwrap_or((0, 0))
}

/// Cache key over the clip's files (paths + size/mtime, audio files included),
/// mirroring Electron `clipKey`'s inputs. `extra` separates joins/previews/
/// filmstrips built from the same clip.
fn clip_cache_key(clip: &ClipRef, extra: &str) -> String {
    let mut src = format!("{extra}\n");
    for seg in &clip.segments {
        let mut files: Vec<&String> = vec![&seg.path];
        if let Some(audio) = &seg.audio_paths {
            files.extend(audio.iter());
        }
        for f in files {
            let (size, mtime) = stat_size_mtime_ms(f);
            src.push_str(&format!("{f}|{size}|{mtime}\n"));
        }
    }
    format!("{:016x}", fnv1a64(src.as_bytes()))
}

fn resolve_clip_arg(clip: Option<ClipRef>, path: Option<String>) -> Result<ClipRef, String> {
    if let Some(mut c) = clip {
        if c.segments.is_empty() {
            return Err("clip has no segments".to_string());
        }
        if c.name.trim().is_empty() {
            c.name = Path::new(&c.segments[0].path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        return Ok(c);
    }
    let path = path.ok_or_else(|| "a clip (or a path) is required".to_string())?;
    let name = Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(ClipRef {
        name,
        kind: "file".to_string(),
        segments: vec![ClipSegmentRef {
            path,
            audio_paths: None,
        }],
    })
}

fn probe_one_file(ffmpeg: &Path, file: &str) -> Result<MediaProbe, String> {
    let args = vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        file.to_string(),
    ];
    let output = run_ffmpeg(ffmpeg, &args)?;
    let stderr = String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(262_144)]);
    Ok(parse_ffmpeg_probe(&stderr))
}

fn probe_duration_of(ffmpeg: &Path, file: &str) -> Result<f64, String> {
    fs::metadata(file).map_err(|e| format!("cannot stat {file}: {e}"))?;
    Ok(probe_one_file(ffmpeg, file)?.duration.unwrap_or(0.0))
}

/// Electron `probeClip`: total duration is the sum over segments; the picture
/// format is the first segment's.
fn probe_clip_inner(ffmpeg: &Path, clip: &ClipRef) -> Result<ClipProbeResult, String> {
    if clip.segments.is_empty() {
        return Err("clip has no segments".to_string());
    }
    let mut durations: Vec<f64> = Vec::with_capacity(clip.segments.len());
    let mut first: Option<MediaProbe> = None;
    for seg in &clip.segments {
        fs::metadata(&seg.path).map_err(|e| format!("cannot stat {}: {e}", seg.path))?;
        let probe = probe_one_file(ffmpeg, &seg.path)?;
        durations.push(probe.duration.unwrap_or(0.0));
        if first.is_none() {
            first = Some(probe);
        }
    }
    let first = first.unwrap_or_default();
    Ok(ClipProbeResult {
        duration: durations.iter().sum(),
        segment_durations: durations,
        width: first.width,
        height: first.height,
        frame_rate: first.frame_rate,
        video_codec: first.video_codec,
    })
}

/// `'`-quote a path for an ffmpeg concat list (Electron `sh`).
fn sh_quote(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

fn write_concat_list(dir: &Path, files: &[String], tag: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let list = dir.join(format!("{tag}.txt"));
    let mut text = String::new();
    for f in files {
        text.push_str(&format!("file {}\n", sh_quote(f)));
    }
    fs::write(&list, text).map_err(|e| format!("cannot write {}: {e}", list.display()))?;
    Ok(list)
}

fn ext_of_file(file: &str) -> String {
    let ext = extension_of_path(Path::new(file));
    if ext.is_empty() {
        ".mp4".to_string()
    } else {
        format!(".{ext}")
    }
}

fn last_error_lines(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(2);
    lines[start..].join(" ")
}

fn rename_replace(tmp: &Path, dest: &Path) -> Result<(), String> {
    match fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(dest);
            fs::rename(tmp, dest)
                .map_err(|e| format!("cannot store {}: {e}", dest.display()))
        }
    }
}

// ---------------------------------------------------------------------------
// media_browser_probe_clip
// ---------------------------------------------------------------------------

/// Segment-summed probe (Electron `probeClip`), not an alias of `probe_media`:
/// `probe_media` describes one file, this joins the segment durations of a
/// spanned clip and reports the first segment's format.
#[tauri::command]
pub async fn media_browser_probe_clip(
    app: AppHandle,
    clip: Option<ClipRef>,
    path: Option<String>,
) -> Result<ClipProbeResult, String> {
    let clip = resolve_clip_arg(clip, path)?;
    let ffmpeg = resolve_ffmpeg(&app);
    probe_clip_inner(&ffmpeg, &clip)
}

// ---------------------------------------------------------------------------
// media_browser_filmstrip
// ---------------------------------------------------------------------------

/// Evenly spaced target positions across the whole (possibly spanned) clip:
/// `(segment index, seconds into that segment)` per frame, mirroring
/// Electron `filmstripOf`'s walk.
fn filmstrip_targets(total: f64, segment_durations: &[f64], count: usize) -> Vec<(usize, f64)> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut t = if total > 0.0 {
            ((i as f64 + 0.5) / count as f64) * total
        } else {
            0.0
        };
        let mut index = 0usize;
        while index + 1 < segment_durations.len() && t >= segment_durations[index] {
            t -= segment_durations[index];
            index += 1;
        }
        out.push((index, t.max(0.0)));
    }
    out
}

fn tile_grid(count: usize) -> (usize, usize) {
    let cols = ((count as f64).sqrt().ceil() as usize).max(1);
    let rows = count.div_ceil(cols).max(1);
    (cols, rows)
}

/// filter_complex graph composing `count` frames (inputs 0..count) plus
/// black pad cells (inputs count..count+pads) into one sheet labelled
/// `[out]`. Returns (graph, pad inputs needed).
fn build_tile_filter(count: usize, cols: usize, rows: usize, width: u32, height: u32) -> (String, usize) {
    let pads = cols * rows - count;
    let mut parts: Vec<String> = Vec::new();
    for i in 0..count {
        parts.push(format!(
            "[{i}:v]scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:black,format=yuv420p[v{i}];"
        ));
    }
    for p in 0..pads {
        let idx = count + p;
        parts.push(format!("[{idx}:v]format=yuv420p[v{idx}];"));
    }
    for r in 0..rows {
        if cols == 1 {
            parts.push(format!("[v{}]null[row{r}];", r * cols));
        } else {
            let labels: String = (0..cols).map(|c| format!("[v{}]", r * cols + c)).collect();
            parts.push(format!("{labels}hstack=inputs={cols}[row{r}];"));
        }
    }
    if rows == 1 {
        parts.push("[row0]null[out];".to_string());
    } else {
        let labels: String = (0..rows).map(|r| format!("[row{r}]")).collect();
        parts.push(format!("{labels}vstack=inputs={rows}[out];"));
    }
    (parts.concat(), pads)
}

/// One JPEG frame at `seek` (falling back to 0, like Electron `thumbnailOf`),
/// captured from ffmpeg stdout; frames of <=100 bytes count as failures.
fn extract_frame_jpeg(ffmpeg: &Path, file: &str, seek: f64, width: u32) -> Option<Vec<u8>> {
    let mut seeks = vec![seek];
    if seek > 0.0 {
        seeks.push(0.0);
    }
    for s in seeks {
        let mut args: Vec<String> = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
        ];
        if s > 0.0 {
            args.push("-ss".to_string());
            args.push(format!("{s:.3}"));
        }
        args.extend([
            "-i".to_string(),
            file.to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
            "-vf".to_string(),
            format!("scale={width}:-2"),
            "-q:v".to_string(),
            "5".to_string(),
            "-f".to_string(),
            "image2pipe".to_string(),
            "-vcodec".to_string(),
            "mjpeg".to_string(),
            "-".to_string(),
        ]);
        if let Ok(output) = run_ffmpeg(ffmpeg, &args) {
            if output.stdout.len() > 100 {
                return Some(output.stdout);
            }
        }
    }
    None
}

/// Compose the extracted frames into one tile-sheet PNG in `dir`. Best effort:
/// returns None (frames are still valid) unless every frame is present and the
/// first segment's dimensions are known.
fn try_build_tile_sheet(
    ffmpeg: &Path,
    dir: &Path,
    frame_files: &[Option<PathBuf>],
    first_width: Option<u64>,
    first_height: Option<u64>,
    width: u32,
) -> Option<PathBuf> {
    if frame_files.iter().any(|f| f.is_none()) || frame_files.is_empty() {
        return None;
    }
    let (src_w, src_h) = (first_width?, first_height?);
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let sheet = dir.join("sheet.png");
    if fs::metadata(&sheet).map(|m| m.len() > 0).unwrap_or(false) {
        return Some(sheet);
    }
    let count = frame_files.len();
    let (cols, rows) = tile_grid(count);
    let mut cell_h = ((width as f64 * src_h as f64 / src_w as f64).round() as i64 / 2 * 2).max(2) as u32;
    if cell_h == 0 {
        cell_h = 2;
    }
    let (filter, pads) = build_tile_filter(count, cols, rows, width, cell_h);
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
    ];
    for f in frame_files.iter().flatten() {
        args.push("-i".to_string());
        args.push(f.to_string_lossy().into_owned());
    }
    for _ in 0..pads {
        args.push("-f".to_string());
        args.push("lavfi".to_string());
        args.push("-i".to_string());
        args.push(format!("color=black:s={width}x{cell_h}"));
    }
    let tmp = dir.join(format!(
        "sheet.part-{}-{}.png",
        std::process::id(),
        ID_COUNTER.fetch_add(1, AtomicOrdering::SeqCst)
    ));
    args.extend([
        "-filter_complex".to_string(),
        filter,
        "-map".to_string(),
        "[out]".to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        tmp.to_string_lossy().into_owned(),
    ]);
    let output = run_ffmpeg(ffmpeg, &args).ok()?;
    if !output.status.success()
        || !fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false)
    {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    rename_replace(&tmp, &sheet).ok()?;
    Some(sheet)
}

/// Electron `filmstripOf`: `count` (default 10, clamped 2..=24) evenly spaced
/// frames across the whole clip at `width` px (default 240, clamped
/// 32..=640), returned as JPEG data URLs. Frames are cached on disk under
/// `media-browser/filmstrip/<key>/` and composed into a tile sheet there.
#[tauri::command]
pub async fn media_browser_filmstrip(
    app: AppHandle,
    clip: Option<ClipRef>,
    path: Option<String>,
    count: Option<u32>,
    width: Option<u32>,
) -> Result<FilmstripResult, String> {
    let clip = resolve_clip_arg(clip, path)?;
    let count = count.unwrap_or(10).clamp(2, 24) as usize;
    let width = width.unwrap_or(240).clamp(32, 640);
    let ffmpeg = resolve_ffmpeg(&app);
    let probe = probe_clip_inner(&ffmpeg, &clip)?;
    let targets = filmstrip_targets(probe.duration, &probe.segment_durations, count);

    let cache = media_browser_cache_dir(&app)?;
    let key = clip_cache_key(&clip, &format!("filmstrip1|{count}|{width}"));
    let dir = cache.join("filmstrip").join(&key);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;

    let mut frames: Vec<Option<String>> = Vec::with_capacity(count);
    let mut frame_files: Vec<Option<PathBuf>> = Vec::with_capacity(count);
    for (i, (seg_idx, t)) in targets.iter().enumerate() {
        let seg_idx = (*seg_idx).min(clip.segments.len() - 1);
        let file = &clip.segments[seg_idx].path;
        let frame_path = dir.join(format!("frame{i:03}.jpg"));
        let cached = if fs::metadata(&frame_path).map(|m| m.len() > 100).unwrap_or(false) {
            fs::read(&frame_path).ok()
        } else {
            None
        };
        let bytes = match cached {
            Some(b) => Some(b),
            None => {
                let extracted = extract_frame_jpeg(&ffmpeg, file, *t, width);
                if let Some(b) = &extracted {
                    // Via a temp name so concurrent identical requests never
                    // expose a half-written frame file.
                    let tmp = dir.join(format!(
                        "frame{i:03}.{}.tmp.jpg",
                        ID_COUNTER.fetch_add(1, AtomicOrdering::SeqCst)
                    ));
                    if fs::write(&tmp, b).is_ok() {
                        let _ = rename_replace(&tmp, &frame_path);
                    }
                }
                extracted
            }
        };
        frame_files.push(if bytes.is_some() {
            Some(frame_path)
        } else {
            None
        });
        frames.push(bytes.map(|b| format!("data:image/jpeg;base64,{}", base64_encode(&b))));
    }
    let sheet = try_build_tile_sheet(&ffmpeg, &dir, &frame_files, probe.width, probe.height, width);
    Ok(FilmstripResult {
        duration: probe.duration,
        frames,
        path: sheet.map(|p| p.to_string_lossy().into_owned()),
    })
}

// ---------------------------------------------------------------------------
// media_browser_preview (Electron `buildPreview`: 360p, <=300 s, H.264 mp4)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn media_browser_preview(
    app: AppHandle,
    clip: Option<ClipRef>,
    path: Option<String>,
) -> Result<PreviewResult, String> {
    let clip = resolve_clip_arg(clip, path)?;
    let ffmpeg = resolve_ffmpeg(&app);
    let cache = media_browser_cache_dir(&app)?;
    let dir = cache.join("previews");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let key = clip_cache_key(&clip, "preview1");
    let out = dir.join(format!("{key}.mp4"));

    let probe = probe_clip_inner(&ffmpeg, &clip)?;
    let truncated = probe.duration > PREVIEW_MAX_SECONDS;
    let reported = probe.duration.min(PREVIEW_MAX_SECONDS);
    if fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(PreviewResult {
            path: out.to_string_lossy().into_owned(),
            duration: reported,
            truncated,
        });
    }

    let lists = cache.join("lists");
    let video_list = write_concat_list(
        &lists,
        &clip.segments.iter().map(|s| s.path.clone()).collect::<Vec<_>>(),
        &format!("{key}-pv"),
    )?;
    // Electron caps separate audio files at 2 channels merged to stereo.
    let audio_channels = clip
        .segments
        .iter()
        .map(|s| s.audio_paths.as_ref().map(|v| v.len()).unwrap_or(0))
        .min()
        .unwrap_or(0)
        .min(2);
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        video_list.to_string_lossy().into_owned(),
    ];
    for c in 0..audio_channels {
        let files: Vec<String> = clip
            .segments
            .iter()
            .filter_map(|s| s.audio_paths.as_ref().and_then(|v| v.get(c)).cloned())
            .collect();
        if files.len() != clip.segments.len() {
            return Err("The preview could not be made: missing audio file for a segment".to_string());
        }
        let list = write_concat_list(&lists, &files, &format!("{key}-pa{c}"))?;
        args.push("-f".to_string());
        args.push("concat".to_string());
        args.push("-safe".to_string());
        args.push("0".to_string());
        args.push("-i".to_string());
        args.push(list.to_string_lossy().into_owned());
    }
    args.push("-t".to_string());
    args.push(format!("{}", PREVIEW_MAX_SECONDS as u64));
    args.push("-map".to_string());
    args.push("0:v:0".to_string());
    if audio_channels == 2 {
        args.push("-filter_complex".to_string());
        args.push("[1:a:0][2:a:0]amerge=inputs=2[pa]".to_string());
        args.push("-map".to_string());
        args.push("[pa]".to_string());
    } else if audio_channels == 1 {
        args.push("-map".to_string());
        args.push("1:a:0".to_string());
    } else {
        args.push("-map".to_string());
        args.push("0:a:0?".to_string());
    }
    let part = dir.join(format!("{key}.part.mp4"));
    args.extend([
        "-vf".to_string(),
        "scale=-2:360,format=yuv420p".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-preset".to_string(),
        "ultrafast".to_string(),
        "-crf".to_string(),
        "30".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "96k".to_string(),
        "-ac".to_string(),
        "2".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        part.to_string_lossy().into_owned(),
    ]);
    let output = run_ffmpeg(&ffmpeg, &args)?;
    if !output.status.success() {
        let err = last_error_lines(&output.stderr);
        let _ = fs::remove_file(&part);
        return Err(format!("The preview could not be made: {err}"));
    }
    rename_replace(&part, &out)?;
    Ok(PreviewResult {
        path: out.to_string_lossy().into_owned(),
        duration: reported,
        truncated,
    })
}

// ---------------------------------------------------------------------------
// media_browser_prepare_import (Electron `prepareClipFile`)
// ---------------------------------------------------------------------------

/// Deduped destination for a plain copy: the plain file name when free (or
/// already there with the source's size), otherwise `name (2).ext`, `(3)`, ...
fn dedupe_dest_path(dir: &Path, file_name: &str, src_size: u64) -> PathBuf {
    let is_free_or_same = |p: &Path| -> bool {
        match fs::metadata(p) {
            Ok(m) => m.is_file() && m.len() == src_size,
            Err(_) => true,
        }
    };
    let candidate = dir.join(file_name);
    if is_free_or_same(&candidate) {
        return candidate;
    }
    let (stem, ext) = match file_name.rfind('.') {
        Some(d) if d > 0 => (&file_name[..d], &file_name[d..]),
        _ => (file_name, ""),
    };
    for n in 2u32.. {
        let cand = dir.join(format!("{stem} ({n}){ext}"));
        if is_free_or_same(&cand) {
            return cand;
        }
    }
    candidate
}

fn copy_file_deduped(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let meta = fs::metadata(src).map_err(|e| format!("cannot stat {}: {e}", src.display()))?;
    if !meta.is_file() {
        return Err(format!("not a file: {}", src.display()));
    }
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("cannot create {}: {e}", dest_dir.display()))?;
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("bad source path: {}", src.display()))?;
    let dest = dedupe_dest_path(dest_dir, &name, meta.len());
    if fs::metadata(&dest).map(|m| m.is_file() && m.len() == meta.len()).unwrap_or(false)
        && dest.exists()
    {
        return Ok(dest); // already copied (same size): dedupe hit
    }
    let tmp = dest_dir.join(format!(".{name}.{}-{}.tmp", std::process::id(), now_ms()));
    fs::copy(src, &tmp).map_err(|e| format!("cannot copy {}: {e}", src.display()))?;
    if let Err(e) = rename_replace(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(dest)
}

/// Electron `prepareClipFile` for the `{ clip }` shape the shim sends: a
/// single video-only segment is imported as the original file untouched;
/// spanned clips (or clips with separate audio files) are losslessly joined
/// (stream copy through the concat demuxer) into the cache, built once per
/// clip key and reused after that. The flattened `{ src, destDir }` fallback
/// copies one file with name dedupe instead (no Electron equivalent in the
/// mediaBrowser surface; project-folder copies remain `ingest.copyToProject`).
#[tauri::command]
pub async fn media_browser_prepare_import(
    app: AppHandle,
    clip: Option<ClipRef>,
    src: Option<String>,
    path: Option<String>,
    dest_dir: Option<String>,
) -> Result<PrepareImportResult, String> {
    let ffmpeg = resolve_ffmpeg(&app);
    if clip.is_none() && (src.is_some() || path.is_some()) {
        let src = src.or(path).unwrap();
        let dest_dir = dest_dir.ok_or_else(|| "destDir is required when src is given".to_string())?;
        let src_path = PathBuf::from(&src);
        let dest = copy_file_deduped(&src_path, Path::new(&dest_dir))?;
        let duration = probe_duration_of(&ffmpeg, &src)?;
        let name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Ok(PrepareImportResult {
            path: dest.to_string_lossy().into_owned(),
            name,
            duration,
            joined: false,
        });
    }
    let clip = resolve_clip_arg(clip, None)?;
    let single = clip.segments.len() == 1
        && clip.segments[0]
            .audio_paths
            .as_ref()
            .map(|v| v.is_empty())
            .unwrap_or(true);
    if single {
        let only = clip.segments[0].path.clone();
        let name = Path::new(&only)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| clip.name.clone());
        let duration = probe_duration_of(&ffmpeg, &only)?;
        return Ok(PrepareImportResult {
            path: only,
            name,
            duration,
            joined: false,
        });
    }

    let cache = media_browser_cache_dir(&app)?;
    let join_dir = cache.join("joined");
    fs::create_dir_all(&join_dir)
        .map_err(|e| format!("cannot create {}: {e}", join_dir.display()))?;
    let lists = cache.join("lists");
    let key = clip_cache_key(&clip, "join1");
    let first = clip.segments[0].path.clone();
    let has_audio_files = clip
        .segments
        .iter()
        .any(|s| s.audio_paths.as_ref().map(|v| !v.is_empty()).unwrap_or(false));
    let candidates: Vec<String> = if clip.kind == "panasonic-p2" {
        vec![".mxf".to_string(), ".mov".to_string()]
    } else {
        vec![ext_of_file(&first)]
    };
    let mut last_error = String::new();
    for ext in &candidates {
        let out = join_dir.join(format!("{key}{ext}"));
        if !fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
            let part = join_dir.join(format!("{key}.part{ext}"));
            let mut args: Vec<String> = vec![
                "-y".to_string(),
                "-hide_banner".to_string(),
                "-nostdin".to_string(),
                "-loglevel".to_string(),
                "error".to_string(),
                "-f".to_string(),
                "concat".to_string(),
                "-safe".to_string(),
                "0".to_string(),
                "-i".to_string(),
                write_concat_list(
                    &lists,
                    &clip.segments.iter().map(|s| s.path.clone()).collect::<Vec<_>>(),
                    &format!("{key}-v"),
                )?
                .to_string_lossy()
                .into_owned(),
            ];
            if has_audio_files {
                let channels = clip
                    .segments
                    .iter()
                    .map(|s| s.audio_paths.as_ref().map(|v| v.len()).unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                for c in 0..channels {
                    let files: Vec<String> = clip
                        .segments
                        .iter()
                        .filter_map(|s| s.audio_paths.as_ref().and_then(|v| v.get(c)).cloned())
                        .collect();
                    if files.len() != clip.segments.len() {
                        break;
                    }
                    let list = write_concat_list(&lists, &files, &format!("{key}-a{c}"))?;
                    args.push("-f".to_string());
                    args.push("concat".to_string());
                    args.push("-safe".to_string());
                    args.push("0".to_string());
                    args.push("-i".to_string());
                    args.push(list.to_string_lossy().into_owned());
                }
                args.push("-map".to_string());
                args.push("0:v:0".to_string());
                let inputs = args.iter().filter(|a| *a == "-i").count();
                for i in 1..inputs {
                    args.push("-map".to_string());
                    args.push(format!("{i}:a:0"));
                }
            } else {
                args.push("-map".to_string());
                args.push("0:v:0".to_string());
                args.push("-map".to_string());
                args.push("0:a?".to_string());
            }
            args.push("-c".to_string());
            args.push("copy".to_string());
            if ext == ".mp4" || ext == ".mov" {
                args.push("-movflags".to_string());
                args.push("+faststart".to_string());
            }
            if ext == ".mts" || ext == ".m2ts" {
                args.push("-f".to_string());
                args.push("mpegts".to_string());
            }
            args.push(part.to_string_lossy().into_owned());
            let output = run_ffmpeg(&ffmpeg, &args)?;
            if !output.status.success() {
                last_error = last_error_lines(&output.stderr);
                let _ = fs::remove_file(&part);
                continue;
            }
            rename_replace(&part, &out)?;
        }
        let duration = probe_duration_of(&ffmpeg, &out.to_string_lossy())?;
        return Ok(PrepareImportResult {
            path: out.to_string_lossy().into_owned(),
            name: format!("{}{}", clip.name, ext),
            duration,
            joined: true,
        });
    }
    if last_error.is_empty() {
        Err(format!(
            "The clip's {} files could not be joined.",
            clip.segments.len()
        ))
    } else {
        Err(format!(
            "The clip's {} files could not be joined: {last_error}",
            clip.segments.len()
        ))
    }
}

// ---------------------------------------------------------------------------
// media_browser_read_xmp / media_browser_write_sidecar
// (Electron: media-browser/xmp-io.ts over packages/core/src/media/xmp.ts;
// simplified: sidecar + head/tail-scanned embedded packets, minimal tag
// scanner for the dc/xmpDM fields, unknown element properties preserved.)
// ---------------------------------------------------------------------------

const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const XMPDM_NS: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// The fields the Metadata panel edits (Electron `XmpFields`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct XmpFieldsOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rights: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub good: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reel: Option<String>,
}

/// Write-side fields: a present key replaces the property (empty clears it),
/// an absent key leaves the existing sidecar property alone, matching
/// Electron `applyXmpFields` hasOwnProperty semantics for JSON payloads
/// (the renderer sends every key, with ""/[] meaning "clear").
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct XmpFieldsInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub creator: Option<String>,
    pub rights: Option<String>,
    pub keywords: Option<Vec<String>>,
    pub scene: Option<String>,
    pub shot: Option<String>,
    pub take: Option<String>,
    pub good: Option<bool>,
    pub log_comment: Option<String>,
    pub reel: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XmpReadResult {
    pub fields: XmpFieldsOut,
    /// `"sidecar"` when a parseable sidecar sits next to the media (it wins
    /// field-by-field over the embedded packet), else `"embedded"`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WriteSidecarResult {
    pub path: String,
}

/// `clip.mov` -> `clip.xmp` (core `sidecarXmpName`).
fn sidecar_xmp_name_for(media_name: &str) -> String {
    match media_name.rfind('.') {
        Some(d) if d > 0 => format!("{}.xmp", &media_name[..d]),
        _ => format!("{media_name}.xmp"),
    }
}

fn sidecar_path_for(media: &Path) -> PathBuf {
    let dir = media.parent().unwrap_or_else(|| Path::new(""));
    let name = media
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dir.join(sidecar_xmp_name_for(&name))
}

fn xml_escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn xml_escape_attr(text: &str) -> String {
    xml_escape_text(text).replace('"', "&quot;")
}

fn decode_entity(body: &str) -> Option<String> {
    match body {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        _ if body.starts_with("#x") || body.starts_with("#X") => u32::from_str_radix(&body[2..], 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string()),
        _ if body.starts_with('#') => body[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string()),
        _ => None,
    }
}

fn decode_xml_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let Some(semi) = after.find(';') else {
            out.push('&');
            rest = after;
            break;
        };
        if semi > 12 {
            out.push('&');
            rest = after;
            continue;
        }
        let body = &after[..semi];
        match decode_entity(body) {
            Some(d) => out.push_str(&d),
            None => {
                out.push('&');
                out.push_str(body);
                out.push(';');
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

/// Trim, collapse whitespace, drop empties, dedupe case-insensitively
/// (core `normalizeKeywords`).
fn normalize_keyword_list(list: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for raw in list {
        let word = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if word.is_empty() {
            continue;
        }
        if !seen.insert(word.to_ascii_lowercase()) {
            continue;
        }
        out.push(word);
    }
    out
}

// --- minimal XML tag scanner ----------------------------------------------

#[derive(Debug, Clone)]
struct XmlTag {
    qname: String,
    closing: bool,
    self_closing: bool,
    start: usize,
    /// Byte index just past `>`.
    end: usize,
    attrs: Vec<(String, String)>,
    /// Reserved for future struct handling; the minimal parser only needs
    /// Description-level values.
    #[allow(dead_code)]
    body_start: usize,
}

fn parse_tag_attrs(rest: &str) -> Vec<(String, String)> {
    let bytes = rest.as_bytes();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len()
            && !(bytes[i] as char).is_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let Some(name) = rest.get(name_start..i) else {
            break;
        };
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let vstart = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                if let Some(v) = rest.get(vstart..i) {
                    value = v.to_string();
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let vstart = i;
                while i < bytes.len() && !(bytes[i] as char).is_whitespace() && bytes[i] != b'/' {
                    i += 1;
                }
                if let Some(v) = rest.get(vstart..i) {
                    value = v.to_string();
                }
            }
        }
        if !name.is_empty() {
            out.push((name.to_string(), decode_xml_entities(&value)));
        }
    }
    out
}

/// Next real tag at or after `from`, skipping comments, CDATA, processing
/// instructions and declarations. `None` at end of input / unterminated tag.
fn next_tag(s: &str, from: usize) -> Option<XmlTag> {
    let bytes = s.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = s.get(i..)?;
        if let Some(after) = rest.strip_prefix("<!--") {
            let e = after.find("-->")?;
            i += 4 + e + 3;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let e = after.find("]]>")?;
            i += 9 + e + 3;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<?") {
            let e = after.find("?>")?;
            i += 2 + e + 2;
            continue;
        }
        if rest.starts_with("<!") {
            let e = rest.find('>')?;
            i += e + 1;
            continue;
        }
        // Opening/closing tag: find '>' outside quotes.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            match quote {
                Some(q) => {
                    if b == q {
                        quote = None;
                    }
                }
                None => {
                    if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        break;
                    }
                }
            }
            j += 1;
        }
        if j >= bytes.len() {
            return None;
        }
        let inside = &s[i + 1..j];
        let trimmed_end = inside.trim_end();
        let self_closing = trimmed_end.ends_with('/');
        let body = if self_closing {
            &trimmed_end[..trimmed_end.len() - 1]
        } else {
            inside
        };
        let body = body.trim_start();
        // Strip a closing tag's leading '/' BEFORE measuring the name: it is
        // itself a name terminator, so measuring first yielded an empty name
        // for every `</…>` tag and closing tags were silently skipped (which
        // broke stack-based child extraction in `top_level_description_children`).
        let (closing, name_part) = match body.strip_prefix('/') {
            Some(stripped) => (true, stripped),
            None => (false, body),
        };
        let name_end = name_part
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(name_part.len());
        let qname = &name_part[..name_end];
        if qname.is_empty() {
            i = j + 1;
            continue;
        }
        let attrs = if closing {
            Vec::new()
        } else {
            parse_tag_attrs(&name_part[name_end..])
        };
        return Some(XmlTag {
            qname: qname.to_string(),
            closing,
            self_closing: self_closing && !closing,
            start: i,
            end: j + 1,
            attrs,
            body_start: j + 1,
        });
    }
    None
}

fn local_name(qname: &str) -> &str {
    match qname.rfind(':') {
        Some(p) => &qname[p + 1..],
        None => qname,
    }
}

fn canonical_prefix_uri(prefix: &str) -> Option<&'static str> {
    match prefix {
        "dc" => Some(DC_NS),
        "xmpDM" => Some(XMPDM_NS),
        "rdf" => Some(RDF_NS),
        "xmp" => Some("http://ns.adobe.com/xap/1.0/"),
        _ => None,
    }
}

fn resolve_qname(qname: &str, xmlns: &HashMap<String, String>) -> (String, String) {
    match qname.split_once(':') {
        Some((prefix, local)) => {
            let uri = xmlns
                .get(prefix)
                .cloned()
                .or_else(|| canonical_prefix_uri(prefix).map(|u| u.to_string()))
                .unwrap_or_default();
            (uri, local.to_string())
        }
        None => (String::new(), qname.to_string()),
    }
}

fn collect_xmlns(s: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut from = 0usize;
    while let Some(tag) = next_tag(s, from) {
        from = tag.end;
        if tag.closing {
            continue;
        }
        for (name, value) in &tag.attrs {
            if name == "xmlns" {
                map.entry(String::new()).or_insert_with(|| value.clone());
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                map.entry(prefix.to_string()).or_insert_with(|| value.clone());
            }
        }
    }
    map
}

/// Text content with tags stripped (CDATA content kept), entities decoded by
/// the caller.
fn strip_tags(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(after) = s.get(i..).and_then(|r| r.strip_prefix("<![CDATA[")) {
                match after.find("]]>") {
                    Some(e) => {
                        out.push_str(&after[..e]);
                        i += 9 + e + 3;
                        continue;
                    }
                    None => break,
                }
            }
            let mut j = i + 1;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                match quote {
                    Some(q) => {
                        if b == q {
                            quote = None;
                        }
                    }
                    None => {
                        if b == b'"' || b == b'\'' {
                            quote = Some(b);
                        } else if b == b'>' {
                            break;
                        }
                    }
                }
                j += 1;
            }
            i = if j < bytes.len() { j + 1 } else { bytes.len() };
        } else {
            let next = s[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            out.push_str(&s[i..next]);
            i = next;
        }
    }
    out
}

/// Inner XML of the first element resolving to (uri, local), if any.
fn find_element_inner(
    packet: &str,
    xmlns: &HashMap<String, String>,
    uri: &str,
    local: &str,
) -> Option<String> {
    let mut from = 0usize;
    while let Some(tag) = next_tag(packet, from) {
        from = tag.end;
        if tag.closing {
            continue;
        }
        let (u, l) = resolve_qname(&tag.qname, xmlns);
        if u == uri && l == local {
            if tag.self_closing {
                return Some(String::new());
            }
            let close = format!("</{}>", tag.qname);
            return packet[tag.end..]
                .find(&close)
                .map(|p| packet[tag.end..tag.end + p].to_string());
        }
    }
    None
}

/// `rdf:li` items of an inner fragment: (texts, langs, found_any).
fn li_items(inner: &str) -> (Vec<String>, Vec<Option<String>>, bool) {
    let mut texts: Vec<String> = Vec::new();
    let mut langs: Vec<Option<String>> = Vec::new();
    let mut from = 0usize;
    while let Some(tag) = next_tag(inner, from) {
        from = tag.end;
        if tag.closing || local_name(&tag.qname) != "li" {
            continue;
        }
        let lang = tag
            .attrs
            .iter()
            .find(|(n, _)| n == "xml:lang" || n.ends_with(":lang"))
            .map(|(_, v)| v.clone());
        if tag.self_closing {
            texts.push(String::new());
            langs.push(lang);
            continue;
        }
        let close = format!("</{}>", tag.qname);
        if let Some(p) = inner[tag.end..].find(&close) {
            let text = decode_xml_entities(&strip_tags(&inner[tag.end..tag.end + p]));
            texts.push(text);
            langs.push(lang);
        }
    }
    let found = !texts.is_empty();
    (texts, langs, found)
}

fn packet_scalar(
    packet: &str,
    xmlns: &HashMap<String, String>,
    uri: &str,
    local: &str,
) -> Option<String> {
    let inner = find_element_inner(packet, xmlns, uri, local)?;
    let (items, langs, found) = li_items(&inner);
    if found {
        // Language alternatives: x-default wins, else the first item
        // (core `scalar`).
        let idx = langs
            .iter()
            .position(|l| l.as_deref() == Some("x-default"))
            .unwrap_or(0);
        return items.get(idx).cloned();
    }
    Some(decode_xml_entities(&strip_tags(&inner)))
}

fn packet_list(
    packet: &str,
    xmlns: &HashMap<String, String>,
    uri: &str,
    local: &str,
) -> Vec<String> {
    let Some(inner) = find_element_inner(packet, xmlns, uri, local) else {
        return Vec::new();
    };
    let (items, _langs, found) = li_items(&inner);
    if found {
        return items.into_iter().filter(|t| !t.trim().is_empty()).collect();
    }
    let text = decode_xml_entities(&strip_tags(&inner));
    if text.trim().is_empty() {
        Vec::new()
    } else {
        vec![text]
    }
}

fn set_xmp_scalar(slot: &mut Option<String>, value: Option<String>) {
    if slot.is_none() {
        if let Some(v) = value.filter(|t| !t.is_empty()) {
            *slot = Some(v);
        }
    }
}

fn xmp_apply_attr(out: &mut XmpFieldsOut, uri: &str, local: &str, value: &str) {
    match (uri, local) {
        (DC_NS, "title") => set_xmp_scalar(&mut out.title, Some(value.to_string())),
        (DC_NS, "description") => set_xmp_scalar(&mut out.description, Some(value.to_string())),
        (DC_NS, "creator") => set_xmp_scalar(&mut out.creator, Some(value.to_string())),
        (DC_NS, "rights") => set_xmp_scalar(&mut out.rights, Some(value.to_string())),
        (DC_NS, "subject") => {
            if out.keywords.is_none() {
                let words = normalize_keyword_list(&[value.to_string()]);
                if !words.is_empty() {
                    out.keywords = Some(words);
                }
            }
        }
        (XMPDM_NS, "scene") => set_xmp_scalar(&mut out.scene, Some(value.to_string())),
        (XMPDM_NS, "shotName") => set_xmp_scalar(&mut out.shot, Some(value.to_string())),
        (XMPDM_NS, "takeNumber") => set_xmp_scalar(&mut out.take, Some(value.to_string())),
        (XMPDM_NS, "good") => {
            if out.good.is_none() {
                out.good = Some(value.trim().eq_ignore_ascii_case("true"));
            }
        }
        (XMPDM_NS, "logComment") => set_xmp_scalar(&mut out.log_comment, Some(value.to_string())),
        (XMPDM_NS, "tapeName") => set_xmp_scalar(&mut out.reel, Some(value.to_string())),
        _ => {}
    }
}

/// Extract the panel-editable fields from an XMP packet (element form first
/// filled from Description attribute form, like core `readStructFields`
/// ordering where attributes precede child elements).
fn parse_xmp_fields(packet_in: &str) -> XmpFieldsOut {
    let packet = packet_in.strip_prefix('\u{feff}').unwrap_or(packet_in);
    let xmlns = collect_xmlns(packet);
    let mut out = XmpFieldsOut::default();

    let mut from = 0usize;
    while let Some(tag) = next_tag(packet, from) {
        from = tag.end;
        if tag.closing || local_name(&tag.qname) != "Description" {
            continue;
        }
        for (aname, aval) in &tag.attrs {
            let (uri, local) = resolve_qname(aname, &xmlns);
            xmp_apply_attr(&mut out, &uri, &local, aval);
        }
    }

    set_xmp_scalar(&mut out.title, packet_scalar(packet, &xmlns, DC_NS, "title"));
    set_xmp_scalar(
        &mut out.description,
        packet_scalar(packet, &xmlns, DC_NS, "description"),
    );
    set_xmp_scalar(&mut out.rights, packet_scalar(packet, &xmlns, DC_NS, "rights"));
    if out.creator.is_none() {
        let items = packet_list(packet, &xmlns, DC_NS, "creator");
        if !items.is_empty() {
            out.creator = Some(items.join(", "));
        }
    }
    if out.keywords.is_none() {
        let words = normalize_keyword_list(&packet_list(packet, &xmlns, DC_NS, "subject"));
        if !words.is_empty() {
            out.keywords = Some(words);
        }
    }
    set_xmp_scalar(&mut out.scene, packet_scalar(packet, &xmlns, XMPDM_NS, "scene"));
    set_xmp_scalar(&mut out.shot, packet_scalar(packet, &xmlns, XMPDM_NS, "shotName"));
    set_xmp_scalar(&mut out.shot, packet_scalar(packet, &xmlns, XMPDM_NS, "shotNumber"));
    set_xmp_scalar(&mut out.take, packet_scalar(packet, &xmlns, XMPDM_NS, "takeNumber"));
    if out.good.is_none() {
        if let Some(v) = packet_scalar(packet, &xmlns, XMPDM_NS, "good") {
            out.good = Some(v.trim().eq_ignore_ascii_case("true"));
        }
    }
    set_xmp_scalar(
        &mut out.log_comment,
        packet_scalar(packet, &xmlns, XMPDM_NS, "logComment"),
    );
    set_xmp_scalar(&mut out.reel, packet_scalar(packet, &xmlns, XMPDM_NS, "tapeName"));
    set_xmp_scalar(&mut out.reel, packet_scalar(packet, &xmlns, XMPDM_NS, "reel"));
    out
}

fn xmp_fields_is_empty(f: &XmpFieldsOut) -> bool {
    f.title.is_none()
        && f.description.is_none()
        && f.creator.is_none()
        && f.rights.is_none()
        && f.keywords.is_none()
        && f.scene.is_none()
        && f.shot.is_none()
        && f.take.is_none()
        && f.good.is_none()
        && f.log_comment.is_none()
        && f.reel.is_none()
}

fn xmp_looks_parseable(text: &str) -> bool {
    let mut from = 0usize;
    while let Some(tag) = next_tag(text.strip_prefix('\u{feff}').unwrap_or(text), from) {
        from = tag.end;
        if local_name(&tag.qname) == "RDF" {
            return true;
        }
    }
    false
}

/// Find an XMP packet anywhere in `bytes` (`<?xpacket begin` ... end, else
/// `<x:xmpmeta` ... `</x:xmpmeta>`), mirroring core `scanForXmpPacket`.
/// Searches raw bytes (not a latin-1 string) so marker offsets stay exact
/// when binary junk precedes the packet.
fn scan_for_xmp_packet(bytes: &[u8]) -> Option<String> {
    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }
    let (start, marker): (usize, &[u8]) = match find_bytes(bytes, b"<?xpacket begin") {
        Some(s) => (s, b"<?xpacket end"),
        None => {
            let s = find_bytes(bytes, b"<x:xmpmeta")?;
            (s, b"</x:xmpmeta>")
        },
    };
    let rel_end = find_bytes(&bytes[start..], marker)?;
    let mut stop = start + rel_end + marker.len();
    if marker.starts_with(b"<?") {
        if let Some(rel) = find_bytes(&bytes[stop..], b"?>") {
            stop += rel + 2;
        }
    }
    Some(String::from_utf8_lossy(&bytes[start..stop]).into_owned())
}

/// Embedded packet, simplified: scan the first and last 4 MiB for the packet
/// markers. This finds the usual MP4 uuid-box, JPEG APP1 and sidecar-as-file
/// packets without a box walker; a packet buried mid-file in a large file is
/// missed (documented gap vs Electron's container walkers).
fn read_embedded_xmp_packet(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let is_xmp_file = extension_of_path(path) == "xmp";
    let head_cap: u64 = if is_xmp_file { 8 * 1024 * 1024 } else { 4 * 1024 * 1024 };
    let head_len = len.min(head_cap);
    let mut head = vec![0u8; head_len as usize];
    file.read_exact(&mut head).ok()?;
    if let Some(packet) = scan_for_xmp_packet(&head) {
        return Some(packet);
    }
    if len > head_len {
        let tail_len = (len - head_len).min(head_cap);
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0u8; tail_len as usize];
        file.read_exact(&mut tail).ok()?;
        return scan_for_xmp_packet(&tail);
    }
    None
}

fn merge_xmp_fields(base: XmpFieldsOut, over: Option<XmpFieldsOut>) -> XmpFieldsOut {
    let Some(over) = over else {
        return base;
    };
    let mut out = base;
    if over.title.is_some() {
        out.title = over.title;
    }
    if over.description.is_some() {
        out.description = over.description;
    }
    if over.creator.is_some() {
        out.creator = over.creator;
    }
    if over.rights.is_some() {
        out.rights = over.rights;
    }
    if over.keywords.is_some() {
        out.keywords = over.keywords;
    }
    if over.scene.is_some() {
        out.scene = over.scene;
    }
    if over.shot.is_some() {
        out.shot = over.shot;
    }
    if over.take.is_some() {
        out.take = over.take;
    }
    if over.good.is_some() {
        out.good = over.good;
    }
    if over.log_comment.is_some() {
        out.log_comment = over.log_comment;
    }
    if over.reel.is_some() {
        out.reel = over.reel;
    }
    out
}

/// Electron `readXmpOfFile`: embedded first, the sidecar next to the media
/// overlaid field-by-field (its keywords replace the embedded ones).
/// Returns Ok(None) when no fields are found anywhere.
#[tauri::command]
pub fn media_browser_read_xmp(path: String) -> Result<Option<XmpReadResult>, String> {
    let media = PathBuf::from(&path);
    let embedded = read_embedded_xmp_packet(&media)
        .map(|p| parse_xmp_fields(&p))
        .filter(|f| !xmp_fields_is_empty(f));
    let sidecar_path = sidecar_path_for(&media);
    let sidecar_text = fs::read_to_string(&sidecar_path).ok();
    let sidecar_fields = sidecar_text
        .as_deref()
        .map(parse_xmp_fields)
        .filter(|f| !xmp_fields_is_empty(f));
    if embedded.is_none() && sidecar_fields.is_none() {
        return Ok(None);
    }
    let fields = merge_xmp_fields(embedded.unwrap_or_default(), sidecar_fields);
    let source = if sidecar_text
        .as_deref()
        .map(xmp_looks_parseable)
        .unwrap_or(false)
    {
        "sidecar"
    } else {
        "embedded"
    }
    .to_string();
    Ok(Some(XmpReadResult {
        fields,
        source,
        sidecar_path: if sidecar_text.is_some() {
            Some(sidecar_path.to_string_lossy().into_owned())
        } else {
            None
        },
    }))
}

// --- sidecar writing -------------------------------------------------------

fn xmp_field_key(uri: &str, local: &str) -> Option<&'static str> {
    match (uri, local) {
        (DC_NS, "title") => Some("title"),
        (DC_NS, "description") => Some("description"),
        (DC_NS, "creator") => Some("creator"),
        (DC_NS, "rights") => Some("rights"),
        (DC_NS, "subject") => Some("keywords"),
        (XMPDM_NS, "scene") => Some("scene"),
        (XMPDM_NS, "shotName") | (XMPDM_NS, "shotNumber") => Some("shot"),
        (XMPDM_NS, "takeNumber") => Some("take"),
        (XMPDM_NS, "good") => Some("good"),
        (XMPDM_NS, "logComment") => Some("logComment"),
        (XMPDM_NS, "tapeName") | (XMPDM_NS, "reel") => Some("reel"),
        _ => None,
    }
}

fn xmp_input_present(fields: &XmpFieldsInput, key: &str) -> bool {
    match key {
        "title" => fields.title.is_some(),
        "description" => fields.description.is_some(),
        "creator" => fields.creator.is_some(),
        "rights" => fields.rights.is_some(),
        "keywords" => fields.keywords.is_some(),
        "scene" => fields.scene.is_some(),
        "shot" => fields.shot.is_some(),
        "take" => fields.take.is_some(),
        "good" => fields.good.is_some(),
        "logComment" => fields.log_comment.is_some(),
        "reel" => fields.reel.is_some(),
        _ => false,
    }
}

/// Verbatim substrings of the top-level property elements inside the first
/// `rdf:Description` (unknown properties survive a rewrite, like Electron).
fn top_level_description_children(packet_in: &str) -> Vec<String> {
    let packet = packet_in.strip_prefix('\u{feff}').unwrap_or(packet_in);
    let mut result: Vec<String> = Vec::new();
    let mut from = 0usize;
    let mut content_start: Option<usize> = None;
    let mut desc_qname = String::new();
    while let Some(tag) = next_tag(packet, from) {
        from = tag.end;
        if !tag.closing && local_name(&tag.qname) == "Description" {
            if tag.self_closing {
                return result;
            }
            desc_qname = tag.qname.clone();
            content_start = Some(tag.end);
            break;
        }
    }
    let Some(mut pos) = content_start else {
        return result;
    };
    let mut stack: Vec<String> = Vec::new();
    let mut child_start: Option<usize> = None;
    while let Some(tag) = next_tag(packet, pos) {
        pos = tag.end;
        if tag.closing {
            if stack.is_empty() {
                if tag.qname == desc_qname {
                    break;
                }
                continue;
            }
            if stack.last().map(|s| s.as_str()) == Some(tag.qname.as_str()) {
                stack.pop();
                if stack.is_empty() {
                    if let Some(st) = child_start.take() {
                        result.push(packet[st..tag.end].to_string());
                    }
                }
            }
            continue;
        }
        if stack.is_empty() && child_start.is_none() {
            child_start = Some(tag.start);
        }
        if !tag.self_closing {
            stack.push(tag.qname.clone());
        } else if stack.is_empty() {
            if let Some(st) = child_start.take() {
                result.push(packet[st..tag.end].to_string());
            }
        }
    }
    result
}

fn used_prefixes(raws: &[String]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for raw in raws {
        let mut from = 0usize;
        while let Some(tag) = next_tag(raw, from) {
            from = tag.end;
            if let Some((prefix, _)) = tag.qname.split_once(':') {
                if prefix != "xmlns" {
                    set.insert(prefix.to_string());
                }
            }
            for (aname, _) in &tag.attrs {
                if let Some((prefix, _)) = aname.split_once(':') {
                    if prefix != "xmlns" {
                        set.insert(prefix.to_string());
                    }
                }
            }
        }
    }
    set.into_iter().collect()
}

fn resolve_write_string(
    input: Option<String>,
    base: Option<String>,
    key: &str,
    captured: &HashSet<&'static str>,
) -> Option<String> {
    if let Some(v) = input {
        return if v.trim().is_empty() { None } else { Some(v) };
    }
    if captured.contains(key) {
        return None; // preserved verbatim below
    }
    base
}

fn alt_element(qname: &str, text: &str) -> String {
    format!(
        "<{qname}><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></{qname}>",
        xml_escape_text(text)
    )
}

fn list_element(qname: &str, kind: &str, items: &[String]) -> String {
    let lis: String = items
        .iter()
        .map(|i| format!("<rdf:li>{}</rdf:li>", xml_escape_text(i)))
        .collect();
    format!("<{qname}><rdf:{kind}>{lis}</rdf:{kind}></{qname}>")
}

fn plain_element(qname: &str, text: &str) -> String {
    format!("<{qname}>{}</{qname}>", xml_escape_text(text))
}

/// Build the next sidecar packet: apply `fields` over the existing packet
/// (present keys replace / clear, absent keys keep the parsed value or the
/// verbatim element), preserving unknown property elements. Mirrors core
/// `applyXmpFields` + `serializeXmp` at a simplified fidelity (known fields
/// are regenerated in canonical dc/xmpDM form; other languages in an Alt and
/// unknown *attributes* are not carried over).
fn build_sidecar_packet(existing: Option<&str>, fields: &XmpFieldsInput) -> String {
    let base = existing.map(parse_xmp_fields).unwrap_or_default();
    let xmlns_existing = existing.map(collect_xmlns).unwrap_or_default();
    let children = existing.map(top_level_description_children).unwrap_or_default();

    let mut captured: HashSet<&'static str> = HashSet::new();
    let mut preserved: Vec<String> = Vec::new();
    for raw in children {
        let key = next_tag(&raw, 0).and_then(|tag| {
            let (uri, local) = resolve_qname(&tag.qname, &xmlns_existing);
            xmp_field_key(&uri, &local)
        });
        match key {
            Some(k) if xmp_input_present(fields, k) => {
                // Replaced/cleared by the regenerated field below.
            }
            Some(k) => {
                captured.insert(k);
                preserved.push(raw);
            }
            None => preserved.push(raw),
        }
    }

    let title = resolve_write_string(fields.title.clone(), base.title.clone(), "title", &captured);
    let description = resolve_write_string(
        fields.description.clone(),
        base.description.clone(),
        "description",
        &captured,
    );
    let rights = resolve_write_string(fields.rights.clone(), base.rights.clone(), "rights", &captured);
    let creator = resolve_write_string(
        fields.creator.clone(),
        base.creator.clone(),
        "creator",
        &captured,
    );
    let scene = resolve_write_string(fields.scene.clone(), base.scene.clone(), "scene", &captured);
    let shot = resolve_write_string(fields.shot.clone(), base.shot.clone(), "shot", &captured);
    let take = resolve_write_string(fields.take.clone(), base.take.clone(), "take", &captured);
    let log_comment = resolve_write_string(
        fields.log_comment.clone(),
        base.log_comment.clone(),
        "logComment",
        &captured,
    );
    let reel = resolve_write_string(fields.reel.clone(), base.reel.clone(), "reel", &captured);
    let keywords = if let Some(list) = &fields.keywords {
        let words = normalize_keyword_list(list);
        if words.is_empty() {
            None
        } else {
            Some(words)
        }
    } else if captured.contains("keywords") {
        None
    } else {
        base.keywords.clone()
    };
    let creator_items: Option<Vec<String>> = creator.as_ref().map(|c| {
        c.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    });
    let good = if fields.good.is_some() {
        fields.good
    } else if captured.contains("good") {
        None
    } else {
        base.good
    };

    let mut elements: Vec<String> = Vec::new();
    let mut uses_dc = false;
    let mut uses_xmpdm = false;
    if let Some(v) = &title {
        uses_dc = true;
        elements.push(alt_element("dc:title", v));
    }
    if let Some(v) = &description {
        uses_dc = true;
        elements.push(alt_element("dc:description", v));
    }
    if let Some(items) = &creator_items {
        if !items.is_empty() {
            uses_dc = true;
            elements.push(list_element("dc:creator", "Seq", items));
        }
    }
    if let Some(v) = &rights {
        uses_dc = true;
        elements.push(alt_element("dc:rights", v));
    }
    if let Some(items) = &keywords {
        if !items.is_empty() {
            uses_dc = true;
            elements.push(list_element("dc:subject", "Bag", items));
        }
    }
    if let Some(v) = &scene {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:scene", v));
    }
    if let Some(v) = &shot {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:shotName", v));
    }
    if let Some(v) = &take {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:takeNumber", v));
    }
    if let Some(v) = good {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:good", if v { "True" } else { "False" }));
    }
    if let Some(v) = &log_comment {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:logComment", v));
    }
    if let Some(v) = &reel {
        uses_xmpdm = true;
        elements.push(plain_element("xmpDM:tapeName", v));
    }

    let mut decls: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    if uses_dc {
        decls.insert("dc".to_string(), DC_NS.to_string());
    }
    if uses_xmpdm {
        decls.insert("xmpDM".to_string(), XMPDM_NS.to_string());
    }
    for prefix in used_prefixes(&preserved) {
        if decls.contains_key(&prefix) {
            continue;
        }
        if let Some(uri) = xmlns_existing.get(&prefix) {
            decls.insert(prefix, uri.clone());
        } else if let Some(uri) = canonical_prefix_uri(&prefix) {
            decls.insert(prefix, uri.to_string());
        }
    }
    let declarations: String = decls
        .iter()
        .map(|(p, u)| format!("\n    xmlns:{p}=\"{}\"", xml_escape_attr(u)))
        .collect();
    let body: String = elements
        .iter()
        .map(|e| format!("   {e}\n"))
        .collect();
    let preserved_xml: String = preserved.iter().map(|r| format!("{r}\n")).collect();
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"OpenReel\">\n <rdf:RDF xmlns:rdf=\"{}\">\n  <rdf:Description rdf:about=\"\"{declarations}>\n{body}{preserved_xml}  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>",
        xml_escape_attr(RDF_NS)
    )
}

/// Electron `writeSidecarFor`: the media must be a file on disk; the sidecar
/// is written next to it through a temp file + rename so a crash leaves the
/// old sidecar. Returns `{ path }` with the sidecar path.
#[tauri::command]
pub fn media_browser_write_sidecar(
    path: String,
    fields: XmpFieldsInput,
) -> Result<WriteSidecarResult, String> {
    let media = PathBuf::from(&path);
    let is_file = fs::metadata(&media).map(|m| m.is_file()).unwrap_or(false);
    if !is_file {
        return Err(
            "The media file is not on disk, so there is nowhere to put the sidecar.".to_string(),
        );
    }
    let sidecar_path = sidecar_path_for(&media);
    let existing = fs::read_to_string(&sidecar_path).ok();
    let next = build_sidecar_packet(existing.as_deref(), &fields);
    let n = ID_COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
    let tmp = PathBuf::from(format!(
        "{}.{}-{n}.tmp",
        sidecar_path.to_string_lossy(),
        std::process::id()
    ));
    let write_attempt = (|| -> Result<(), String> {
        fs::write(&tmp, &next).map_err(|e| e.to_string())?;
        rename_replace(&tmp, &sidecar_path)
    })();
    if let Err(e) = write_attempt {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "The sidecar could not be written next to the media: {e}"
        ));
    }
    Ok(WriteSidecarResult {
        path: sidecar_path.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod media_browser_remaining_tests {
    use super::*;

    #[test]
    fn base64_encode_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xff, 0xfe]), "//4=");
    }

    #[test]
    fn filmstrip_targets_walk_spanned_segments() {
        // 60 s over three segments; positions at 5/15/25/35/45/55 s.
        let targets = filmstrip_targets(60.0, &[10.0, 20.0, 30.0], 6);
        assert_eq!(
            targets,
            vec![(0, 5.0), (1, 5.0), (1, 15.0), (2, 5.0), (2, 15.0), (2, 25.0)]
        );
        // Unknown duration: every frame at 0 of the first segment.
        assert_eq!(
            filmstrip_targets(0.0, &[0.0], 3),
            vec![(0, 0.0), (0, 0.0), (0, 0.0)]
        );
    }

    #[test]
    fn tile_grid_and_filter_cover_count_with_pads() {
        assert_eq!(tile_grid(12), (4, 3));
        assert_eq!(tile_grid(10), (4, 3));
        assert_eq!(tile_grid(2), (2, 1));
        assert_eq!(tile_grid(24), (5, 5));

        let (filter, pads) = build_tile_filter(10, 4, 3, 240, 135);
        assert_eq!(pads, 2);
        assert!(filter.contains("hstack=inputs=4"));
        assert!(filter.contains("vstack=inputs=3"));
        assert!(filter.contains("[out]"));
        assert!(filter.contains("[11:v]format=yuv420p"));
        // Single column/row degenerates use null passthroughs.
        let (filter1, pads1) = build_tile_filter(1, 1, 1, 240, 135);
        assert_eq!(pads1, 0);
        assert!(filter1.contains("[v0]null[row0];"));
        assert!(filter1.contains("[row0]null[out];"));
    }

    #[test]
    fn sidecar_name_and_keyword_normalization() {
        assert_eq!(sidecar_xmp_name_for("clip.mov"), "clip.xmp");
        assert_eq!(sidecar_xmp_name_for("archive.tar.gz"), "archive.tar.xmp");
        assert_eq!(sidecar_xmp_name_for("noext"), "noext.xmp");
        assert_eq!(sidecar_xmp_name_for(".hidden"), ".hidden.xmp");
        assert_eq!(
            normalize_keyword_list(&[
                "  Alpha ".to_string(),
                "beta".to_string(),
                "ALPHA".to_string(),
                "".to_string(),
                "two  words".to_string(),
            ]),
            vec!["Alpha".to_string(), "beta".to_string(), "two words".to_string()]
        );
    }

    #[test]
    fn scan_for_xmp_packet_finds_packet_inside_binary() {
        let mut bytes: Vec<u8> = vec![0x00, 0xff, 0x10];
        bytes.extend_from_slice(b"junk<?xpacket begin=\"x\" id=\"y\"?>hello-packet<?xpacket end=\"w\"?>trailing");
        let packet = scan_for_xmp_packet(&bytes).expect("packet");
        assert!(packet.starts_with("<?xpacket begin"));
        assert!(packet.contains("hello-packet"));
        assert!(packet.ends_with("?>"));
        assert_eq!(scan_for_xmp_packet(b"no packet here"), None);
    }

    const SAMPLE_PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/" xmpDM:scene="AttrScene">
   <dc:title><rdf:Alt><rdf:li xml:lang="en">English</rdf:li><rdf:li xml:lang="x-default">Default &amp; Title</rdf:li></rdf:Alt></dc:title>
   <dc:creator><rdf:Seq><rdf:li>Ann</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator>
   <dc:subject><rdf:Bag><rdf:li>beach</rdf:li><rdf:li>Beach</rdf:li><rdf:li>sun</rdf:li></rdf:Bag></dc:subject>
   <xmpDM:shotName>WS1</xmpDM:shotName>
   <xmpDM:good>True</xmpDM:good>
   <xmpDM:tapeName>REEL7</xmpDM:tapeName>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    #[test]
    fn parse_xmp_fields_reads_alt_seq_bag_and_attributes() {
        let fields = parse_xmp_fields(SAMPLE_PACKET);
        assert_eq!(fields.title.as_deref(), Some("Default & Title"));
        assert_eq!(fields.creator.as_deref(), Some("Ann, Bob"));
        assert_eq!(
            fields.keywords,
            Some(vec!["beach".to_string(), "sun".to_string()])
        );
        // Attribute form on Description is picked up too.
        assert_eq!(fields.scene.as_deref(), Some("AttrScene"));
        assert_eq!(fields.shot.as_deref(), Some("WS1"));
        assert_eq!(fields.good, Some(true));
        assert_eq!(fields.reel.as_deref(), Some("REEL7"));
        assert!(xmp_looks_parseable(SAMPLE_PACKET));
        assert!(!xmp_looks_parseable("<html>no</html>"));
    }

    #[test]
    fn xml_entities_decode_named_and_numeric() {
        assert_eq!(
            decode_xml_entities("a &amp; b &#65; &#x42; &unknown; &lt;x&gt;"),
            "a & b A B &unknown; <x>"
        );
        assert_eq!(decode_xml_entities("no entities"), "no entities");
        assert_eq!(xml_escape_text("a & <b>"), "a &amp; &lt;b&gt;");
    }

    #[test]
    fn build_sidecar_packet_applies_fields_and_preserves_unknowns() {
        let existing = SAMPLE_PACKET.replace(
            "xmpDM:scene=\"AttrScene\"",
            "xmpDM:scene=\"AttrScene\" xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"",
        );
        let existing = existing.replace(
            "<xmpDM:tapeName>REEL7</xmpDM:tapeName>",
            "<xmpDM:tapeName>REEL7</xmpDM:tapeName>\n   <photoshop:Headline>Keep me</photoshop:Headline>",
        );
        let fields = XmpFieldsInput {
            title: Some("New & <Title>".to_string()),
            keywords: Some(vec![" b ".to_string(), "A".to_string(), "a".to_string()]),
            ..Default::default()
        };
        let packet = build_sidecar_packet(Some(&existing), &fields);
        // Edited fields regenerated (escaped), unknown property preserved
        // verbatim with its namespace declared.
        assert!(packet.contains("New &amp; &lt;Title&gt;"), "{packet}");
        assert!(packet.contains("<photoshop:Headline>Keep me</photoshop:Headline>"), "{packet}");
        assert!(packet.contains("xmlns:photoshop="), "{packet}");
        // Untouched known fields survive (scene from the attribute form).
        assert!(packet.contains("AttrScene"), "{packet}");
        assert!(packet.contains("REEL7"), "{packet}");
        assert!(packet.contains("<dc:subject><rdf:Bag>"), "{packet}");
        // Round-trip: parsing the new packet yields the applied fields.
        let parsed = parse_xmp_fields(&packet);
        assert_eq!(parsed.title.as_deref(), Some("New & <Title>"));
        assert_eq!(parsed.keywords, Some(vec!["b".to_string(), "A".to_string()]));
        assert_eq!(parsed.scene.as_deref(), Some("AttrScene"));

        // Clearing keywords removes dc:subject entirely.
        let cleared = build_sidecar_packet(
            Some(SAMPLE_PACKET),
            &XmpFieldsInput {
                keywords: Some(Vec::new()),
                ..Default::default()
            },
        );
        assert!(!cleared.contains("dc:subject"), "{cleared}");
        // Good=false writes False; blank strings clear.
        let edited = build_sidecar_packet(
            Some(SAMPLE_PACKET),
            &XmpFieldsInput {
                good: Some(false),
                scene: Some("  ".to_string()),
                ..Default::default()
            },
        );
        assert!(edited.contains("<xmpDM:good>False</xmpDM:good>"), "{edited}");
        assert!(!edited.contains("AttrScene"), "{edited}");
    }

    #[test]
    fn dedupe_dest_path_reuses_same_size_and_suffixes_others() {
        let dir = std::env::temp_dir().join(format!(
            "openreel-t57-dedupe-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        // a.mp4 present with different size -> next free is a (2).mp4.
        fs::write(dir.join("a.mp4"), b"12345").expect("write");
        assert_eq!(
            dedupe_dest_path(&dir, "a.mp4", 3),
            dir.join("a (2).mp4")
        );
        // Same size already there -> reused as-is (dedupe hit).
        assert_eq!(dedupe_dest_path(&dir, "a.mp4", 5), dir.join("a.mp4"));
        // (2) occupied by same-size file -> reused; otherwise (3).
        fs::write(dir.join("a (2).mp4"), b"123").expect("write");
        assert_eq!(
            dedupe_dest_path(&dir, "a.mp4", 3),
            dir.join("a (2).mp4")
        );
        fs::write(dir.join("a (2).mp4"), b"1234567").expect("rewrite");
        assert_eq!(
            dedupe_dest_path(&dir, "a.mp4", 3),
            dir.join("a (3).mp4")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ext_and_concat_helpers() {
        assert_eq!(ext_of_file("CLIP.MP4"), ".mp4");
        assert_eq!(ext_of_file("noext"), ".mp4");
        assert_eq!(ext_of_file("a/b/clip.mov"), ".mov");
        assert_eq!(sh_quote("/plain/path.mp4"), "'/plain/path.mp4'");
        assert_eq!(sh_quote("it's.mp4"), "'it'\\''s.mp4'");
        assert_eq!(
            last_error_lines(b"line1\n\nline2\nline3\n"),
            "line2 line3"
        );
    }
}

// ---------------------------------------------------------------------------
// Watch folders remaining commands (T86): update / pickOutput / retry /
// clearFinished (Electron `watch/ipc.ts` handlers + `manager.ts`
// `update`/`setOutputDir`/`retry`/`clearFinished`, adapted to the simplified
// Rust store above: `WatchFolder { id, path, kind, enabled, preset?, output?,
// bin, presetId, outputDir, createProxies, includeProjects,
// processExisting }` + path-keyed ledger with `baseline`/`seen` outcomes).
//
// Registration (integrator, `lib.rs` `generate_handler![...]`):
//   commands::media::watch_folders_update,
//   commands::media::watch_folders_pick_output,
//   commands::media::watch_folders_retry,
//   commands::media::watch_folders_clear_finished,
// Short T7-style aliases are also defined below (`watch_update`,
// `watch_pick_output`, `watch_retry`, `watch_clear_finished`) delegating to
// the same inners; registering either set is enough.
//
// Mapping (preload `watchFolders` -> Electron channel -> Tauri shim invoke
// name in `apps/web/src/desktop/tauri-bridge.ts` -> command):
//   list()          watchFoldersList          watch_list                   (T7)
//   add(kind)       watchFoldersAdd           watch_add (bridge picks)     (T7)
//   update(id,p)    watchFoldersUpdate        watch_folders_update {id,patch}
//   pickOutput(id)  watchFoldersPickOutput    watch_folders_pick_output {id}
//   remove(id)      watchFoldersRemove        watch_remove                 (T7)
//   retry(itemId)   watchFoldersRetry         watch_folders_retry {itemId}
//   clearFinished() watchFoldersClearFinished watch_folders_clear_finished
// (`watch_set_enabled` is the Rust-only global switch from T7; the Electron
// per-folder pause goes through `update({ paused })` -> `enabled = !paused`.)
//
// Adaptations / honest gaps vs Electron:
// - Electron config fields `bin createProxies presetId includeProjects
//   processExisting outputDir` are fields on `WatchFolder` (T166), persisted
//   in the main store and surfaced by `watch_list`. `paused` is a derived
//   serialised alias (`!enabled`); `enabled` is canonical and a patch's
//   `paused` maps onto it. The legacy T86 ext sidecar
//   (`<app_data>/watch-folders-ext.json`) is merged on load for keys missing
//   from the main file and is no longer written.
// - `pickOutput` validates the folder before opening the dialog (Electron
//   picks first, then `setOutputDir` throws for unknown/non-export folders);
//   same errors, no wasted dialog. With no `id` (short-form call) it only
//   picks and returns the path with `changed: false`.
// - Rust has no `WatchItem` list, so `retry` targets resolve from the ledger:
//   `folderId`/`id` -> all failed in that folder; `itemId` -> a folder id, a
//   ledger path, or `"<folderId>:<path>"`; no selector -> all failed.
//   Unknown selectors are a silent no-op (`retried: 0`), like Electron
//   `manager.retry`. Retried files are re-emitted immediately as
//   `watch://changed` (`waiting` for ingest, `ready` for export) and
//   re-recorded as `seen` so the poller does not emit them twice.
// - `clearFinished` prunes ledger entries with finished outcomes
//   (`done failed duplicate cancelled imported rendered error`); `baseline`
//   and `seen` stay. NOTE: finished files still present in a folder will be
//   re-emitted by the poller as `new` once settled, because their ledger
//   entry is gone (Electron `clearFinished` only cleared the in-memory item
//   list and kept the duplicate ledger).
// ---------------------------------------------------------------------------

use tauri_plugin_dialog::DialogExt as _;

const WATCH_PRESET_IDS: &[&str] = &["mp4", "1080p-high", "1080p-60", "4k", "wav"];
const WATCH_FAILED_OUTCOMES: &[&str] = &["failed", "error"];
const WATCH_FINISHED_OUTCOMES: &[&str] = &[
    "done", "failed", "duplicate", "cancelled", "imported", "rendered", "error",
];

fn is_failed_outcome(outcome: &str) -> bool {
    WATCH_FAILED_OUTCOMES.contains(&outcome)
}

fn is_finished_outcome(outcome: &str) -> bool {
    WATCH_FINISHED_OUTCOMES.contains(&outcome)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchPickOutputResult {
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WatchRetryResult {
    pub changed: bool,
    pub retried: usize,
    /// The `watch://changed` batches emitted for the retried files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<WatchChangedEvent>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatchClearFinishedResult {
    pub cleared: usize,
}

fn watch_file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

// --- legacy T86 ext sidecar (read-only migration, T166) ---------------------
//
// `watch-folders-ext.json` used to hold the Electron-only folder fields
// (bin/createProxies/presetId/includeProjects/processExisting/outputDir).
// Those fields now live on `WatchFolder` in the main store;
// `load_watch_store` merges any ext values for keys missing from the main
// file, and nothing writes the ext file any more. It can be deleted once a
// migrated store has been saved.

// --- watch_folders_update (Electron `manager.update`) ------------------------

#[derive(Debug, Clone, Default)]
struct WatchPatchParsed {
    paused: Option<bool>,
    enabled: Option<bool>,
    bin: Option<String>,
    create_proxies: Option<bool>,
    preset_id: Option<String>,
    include_projects: Option<bool>,
    process_existing: Option<bool>,
    output_dir: Option<String>,
    /// T95 export/render lane: `{ width?, height?, crf? }` (see `WatchRenderPreset`).
    preset: Option<WatchRenderPreset>,
    /// T95 short spelling of `outputDir`; relative values resolve against the
    /// watched folder in the poller. Empty string clears it in `apply_watch_patch`.
    output: Option<String>,
}

/// Validate a patch object (Electron `watchFolderPatchSchema.strict()` plus
/// the Rust-native `enabled`/`outputDir` extensions). Pure: no store touched
/// on error.
fn parse_watch_patch(patch: &serde_json::Value) -> Result<WatchPatchParsed, String> {
    let obj = patch
        .as_object()
        .ok_or_else(|| "Patch must be an object.".to_string())?;
    let bool_field = |key: &str, v: &serde_json::Value| -> Result<bool, String> {
        v.as_bool()
            .ok_or_else(|| format!("\"{key}\" must be a boolean."))
    };
    let string_field = |key: &str, v: &serde_json::Value| -> Result<String, String> {
        v.as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| format!("\"{key}\" must be a string."))
    };
    let mut out = WatchPatchParsed::default();
    for (key, value) in obj {
        match key.as_str() {
            "paused" => out.paused = Some(bool_field(key, value)?),
            "enabled" => out.enabled = Some(bool_field(key, value)?),
            "bin" => {
                let s = string_field(key, value)?;
                if s.chars().count() > 200 {
                    return Err("Bin name is too long.".to_string());
                }
                out.bin = Some(s);
            }
            "createProxies" => out.create_proxies = Some(bool_field(key, value)?),
            "presetId" => {
                let s = string_field(key, value)?;
                if !WATCH_PRESET_IDS.contains(&s.as_str()) {
                    return Err("Unknown export preset.".to_string());
                }
                out.preset_id = Some(s);
            }
            "includeProjects" => out.include_projects = Some(bool_field(key, value)?),
            "processExisting" => out.process_existing = Some(bool_field(key, value)?),
            "outputDir" => {
                let s = string_field(key, value)?;
                if !s.is_empty() && !Path::new(&s).is_absolute() {
                    return Err("Choose an output folder.".to_string());
                }
                out.output_dir = Some(s);
            }
            "preset" => {
                out.preset = Some(parse_watch_preset_value(value)?);
            }
            "output" => {
                out.output = Some(string_field(key, value)?);
            }
            other => return Err(format!("Unknown watch folder patch field \"{other}\".")),
        }
    }
    Ok(out)
}

/// Merge a validated patch onto the folder itself (T166: the Electron
/// config fields are fields on `WatchFolder`, persisted in the main store).
/// `paused` maps onto the canonical `enabled` (`enabled` applied last when
/// both are present); `paused` itself is only ever the derived serialised
/// alias `!enabled`.
fn apply_watch_patch(folder: &mut WatchFolder, patch: &WatchPatchParsed) {
    if let Some(paused) = patch.paused {
        folder.enabled = !paused;
    }
    if let Some(enabled) = patch.enabled {
        folder.enabled = enabled;
    }
    if let Some(v) = &patch.bin {
        folder.bin = Some(v.clone());
    }
    if let Some(v) = patch.create_proxies {
        folder.create_proxies = v;
    }
    if let Some(v) = &patch.preset_id {
        folder.preset_id = Some(v.clone());
    }
    if let Some(v) = patch.include_projects {
        folder.include_projects = v;
    }
    if let Some(v) = patch.process_existing {
        folder.process_existing = v;
    }
    if let Some(v) = &patch.output_dir {
        folder.output_dir = Some(v.clone());
    }
    if let Some(v) = &patch.preset {
        folder.preset = Some(v.clone());
    }
    if let Some(v) = &patch.output {
        folder.output = if v.trim().is_empty() {
            None
        } else {
            Some(v.clone())
        };
    }
}

fn watch_folders_update_inner(
    app: &AppHandle,
    id: &str,
    patch: &serde_json::Value,
) -> Result<WatchFolder, String> {
    let parsed = parse_watch_patch(patch)?;
    start_watch_poller(app.clone());
    let path = watch_file_path(app)?;
    let _guard = lock_watch_store();
    let mut store = load_watch_store(&path);
    let Some(folder) = store.folders.iter_mut().find(|f| f.id == id) else {
        return Err("That watch folder no longer exists.".to_string());
    };
    apply_watch_patch(folder, &parsed);
    let updated = folder.clone();
    save_watch_store(&path, &store)?;
    Ok(updated)
}

/// Electron `watchFolders.update(id, patch)`: merge a validated patch into
/// the folder config and persist (main watch store). Unknown ids throw
/// "That watch folder no longer exists." like Electron `manager.update`.
#[tauri::command]
pub fn watch_folders_update(
    app: AppHandle,
    id: String,
    patch: serde_json::Value,
) -> Result<WatchFolder, String> {
    watch_folders_update_inner(&app, &id, &patch)
}

/// Short-name alias of [`watch_folders_update`] (same inner).
#[tauri::command]
pub fn watch_update(
    app: AppHandle,
    id: String,
    patch: serde_json::Value,
) -> Result<WatchFolder, String> {
    watch_folders_update_inner(&app, &id, &patch)
}

// --- watch_folders_pick_output (Electron `manager.setOutputDir` + dialog) ---

fn canonical_dir_string(p: &Path) -> Result<String, String> {
    let real = fs::canonicalize(p).map_err(|_| "That folder does not exist.".to_string())?;
    if !real.is_dir() {
        return Err("That folder does not exist.".to_string());
    }
    Ok(strip_verbatim_prefix(&real.to_string_lossy()))
}

async fn watch_folders_pick_output_inner(
    app: &AppHandle,
    id: Option<&str>,
) -> Result<WatchPickOutputResult, String> {
    // Resolve + validate the target folder first (same errors as Electron
    // setOutputDir), and remember a sensible dialog start directory. The
    // store lock is dropped before the dialog opens.
    let mut default_dir: Option<PathBuf> = None;
    if let Some(id) = id {
        let path = watch_file_path(app)?;
        let _guard = lock_watch_store();
        let store = load_watch_store(&path);
        let Some(folder) = store.folders.iter().find(|f| f.id == id) else {
            return Err("That watch folder no longer exists.".to_string());
        };
        if folder.kind != "export" {
            return Err("That watch folder no longer exists.".to_string());
        }
        default_dir = folder
            .output_dir
            .clone()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(&folder.path)));
    }

    let handle = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || -> Result<Option<String>, String> {
        let dialog = handle.dialog();
        let mut builder = dialog.file().set_title("Choose where rendered files go".to_string());
        if let Some(dir) = default_dir {
            builder = builder.set_directory(dir);
        }
        match builder.blocking_pick_folder() {
            Some(p) => match p.into_path() {
                Ok(path) => Ok(Some(path.to_string_lossy().into_owned())),
                Err(e) => Err(e.to_string()),
            },
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("folder picker failed: {e}"))??;

    let Some(picked) = picked else {
        return Ok(WatchPickOutputResult {
            changed: false,
            path: None,
        });
    };
    let picked_str = canonical_dir_string(Path::new(&picked))?;
    let Some(id) = id else {
        // No target folder (short-form call): report the pick, change nothing.
        return Ok(WatchPickOutputResult {
            changed: false,
            path: Some(picked_str),
        });
    };

    let path = watch_file_path(app)?;
    let _guard = lock_watch_store();
    let mut store = load_watch_store(&path);
    let Some(folder) = store.folders.iter().find(|f| f.id == id).cloned() else {
        return Err("That watch folder no longer exists.".to_string());
    };
    if folder.kind != "export" {
        return Err("That watch folder no longer exists.".to_string());
    }
    // Electron `assertUsable` output checks (path comparison only).
    if same_path_key(&picked_str) == same_path_key(&folder.path) {
        return Err(
            "Rendered files cannot go into the watched folder itself; pick a different output folder."
                .to_string(),
        );
    }
    for other in &store.folders {
        if other.id == id {
            continue;
        }
        if same_path_key(&picked_str) == same_path_key(&other.path) {
            return Err(
                "The output folder is watched by another watch folder; rendered files would be picked up again."
                    .to_string(),
            );
        }
        if other.kind == "export" {
            if let Some(out) = other.output_dir.as_deref() {
                if same_path_key(out) == same_path_key(&folder.path) {
                    return Err(
                        "That folder is the output of an export watch folder; watching it would re-process the rendered files."
                            .to_string(),
                    );
                }
            }
        }
    }
    let Some(folder_mut) = store.folders.iter_mut().find(|f| f.id == id) else {
        return Err("That watch folder no longer exists.".to_string());
    };
    folder_mut.output_dir = Some(picked_str.clone());
    save_watch_store(&path, &store)?;
    Ok(WatchPickOutputResult {
        changed: true,
        path: Some(picked_str),
    })
}

/// Electron `watchFolders.pickOutput(id)`: folder dialog (plugin-dialog,
/// blocking pick in `spawn_blocking`), then persist `outputDir` for the
/// export folder. Returns `{ changed, path? }` like Electron.
#[tauri::command]
pub async fn watch_folders_pick_output(
    app: AppHandle,
    id: Option<String>,
) -> Result<WatchPickOutputResult, String> {
    watch_folders_pick_output_inner(&app, id.as_deref()).await
}

/// Short-name alias of [`watch_folders_pick_output`] (same inner).
#[tauri::command]
pub async fn watch_pick_output(
    app: AppHandle,
    id: Option<String>,
) -> Result<WatchPickOutputResult, String> {
    watch_folders_pick_output_inner(&app, id.as_deref()).await
}

// --- watch_folders_retry (Electron `manager.retry`, ledger-adapted) ----------

fn failed_entries_for_folder(store: &WatchStoreFile, folder_id: &str) -> Vec<(String, String)> {
    let Some(entries) = store.ledger.get(folder_id) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = entries
        .iter()
        .filter(|(_, e)| is_failed_outcome(&e.outcome))
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| (folder_id.to_string(), p))
        .collect()
}

/// Pure target resolution for retry (see module notes): explicit `folder_id`
/// wins, then `item_id` as folder id / `"<folderId>:<path>"` / ledger path,
/// then all failed entries. Unknown selectors yield no targets.
fn resolve_retry_targets(
    store: &WatchStoreFile,
    item_id: Option<&str>,
    folder_id: Option<&str>,
) -> Vec<(String, String)> {
    if let Some(fid) = folder_id {
        return if store.folders.iter().any(|f| f.id == fid) {
            failed_entries_for_folder(store, fid)
        } else {
            Vec::new()
        };
    }
    if let Some(item) = item_id {
        if store.folders.iter().any(|f| f.id == item) {
            return failed_entries_for_folder(store, item);
        }
        for folder in &store.folders {
            for sep in [':', '|'] {
                if let Some(rest) = item.strip_prefix(&format!("{}{sep}", folder.id)) {
                    if store
                        .ledger
                        .get(&folder.id)
                        .map(|m| m.contains_key(rest))
                        .unwrap_or(false)
                    {
                        return vec![(folder.id.clone(), rest.to_string())];
                    }
                }
            }
        }
        for folder in &store.folders {
            if store
                .ledger
                .get(&folder.id)
                .map(|m| m.contains_key(item))
                .unwrap_or(false)
            {
                return vec![(folder.id.clone(), item.to_string())];
            }
        }
        for folder in &store.folders {
            if let Some(p) = store
                .ledger
                .get(&folder.id)
                .and_then(|m| m.keys().find(|p| same_path_key(p) == same_path_key(item)))
            {
                return vec![(folder.id.clone(), p.clone())];
            }
        }
        return Vec::new();
    }
    store
        .folders
        .iter()
        .flat_map(|f| failed_entries_for_folder(store, &f.id))
        .collect()
}

fn watch_folders_retry_inner(
    app: &AppHandle,
    item_id: Option<&str>,
    folder_id: Option<&str>,
) -> Result<WatchRetryResult, String> {
    start_watch_poller(app.clone());
    let path = watch_file_path(app)?;
    let mut batches: Vec<WatchChangedEvent> = Vec::new();
    let mut retried: usize = 0;
    {
        let _guard = lock_watch_store();
        let mut store = load_watch_store(&path);
        let targets = resolve_retry_targets(&store, item_id, folder_id);
        let at = now_ms();
        let mut by_folder: Vec<(String, Vec<WatchChangedFile>)> = Vec::new();
        for (folder_id, old_path) in targets {
            let Some(folder) = store.folders.iter().find(|f| f.id == folder_id).cloned() else {
                continue;
            };
            let Some(entry) = store
                .ledger
                .get(&folder_id)
                .and_then(|m| m.get(&old_path))
                .cloned()
            else {
                continue;
            };
            if !is_failed_outcome(&entry.outcome) {
                continue;
            }
            let mut live_path = old_path.clone();
            if !Path::new(&live_path).is_file() {
                // Export sources may sit in `failed/` (Electron moveAside):
                // move the file back into the watched folder, deduped.
                let base = watch_file_name(&old_path);
                let failed_copy = Path::new(&folder.path).join("failed").join(&base);
                if folder.kind != "export" || !failed_copy.is_file() {
                    continue;
                }
                let size = fs::metadata(&failed_copy).map(|m| m.len()).unwrap_or(entry.size);
                let dest = dedupe_dest_path(Path::new(&folder.path), &base, size);
                if rename_replace(&failed_copy, &dest).is_err() {
                    continue;
                }
                let _ = fs::remove_file(format!("{}.error.txt", dest.to_string_lossy()));
                let _ = fs::remove_file(format!("{}.error.txt", failed_copy.to_string_lossy()));
                live_path = dest.to_string_lossy().into_owned();
            }
            let (size, mtime) = fs::metadata(&live_path)
                .map(|m| (m.len(), modified_ms(&m)))
                .unwrap_or((entry.size, entry.mtime_ms));
            if let Some(entries) = store.ledger.get_mut(&folder_id) {
                entries.remove(&old_path);
            }
            let name = watch_file_name(&live_path);
            // T436: carry the stable content identity into the reset entry
            // (fresh fingerprint, else the failed entry's when size matches).
            let fingerprint = {
                let fresh = watch_file_fingerprint(Path::new(&live_path));
                if fresh.is_empty() && size == entry.size {
                    entry.fingerprint.clone()
                } else {
                    fresh
                }
            };
            store
                .ledger
                .entry(folder_id.clone())
                .or_default()
                .insert(
                    live_path.clone(),
                    LedgerEntry {
                        name: name.clone(),
                        size,
                        mtime_ms: mtime,
                        at,
                        outcome: "seen".to_string(),
                        fingerprint,
                    },
                );
            let ext = extension_of_path(Path::new(&live_path));
            let file = WatchChangedFile {
                path: live_path,
                name,
                size,
                modified_ms: mtime,
                extension: if ext.is_empty() { None } else { Some(ext) },
                change: "changed".to_string(),
                outcome: None,
                output_path: None,
                error: None,
            };
            match by_folder.iter_mut().find(|(fid, _)| *fid == folder_id) {
                Some((_, files)) => files.push(file),
                None => by_folder.push((folder_id.clone(), vec![file])),
            }
            retried += 1;
        }
        if retried > 0 {
            for (fid, files) in &by_folder {
                let folder = store.folders.iter().find(|f| &f.id == fid);
                batches.push(WatchChangedEvent {
                    folder_id: fid.clone(),
                    kind: folder.map(|f| f.kind.clone()).unwrap_or_default(),
                    state: if folder.map(|f| f.kind.as_str()) == Some("ingest") {
                        "waiting".to_string()
                    } else {
                        "ready".to_string()
                    },
                    outcome: None,
                    files: files.clone(),
                });
            }
            save_watch_store(&path, &store)?;
        }
    }
    for batch in &batches {
        let _ = app.emit("watch://changed", batch);
    }
    Ok(WatchRetryResult {
        changed: retried > 0,
        retried,
        events: batches,
    })
}

/// Electron `watchFolders.retry(itemId)`, plus the `folderId`/`id` selector
/// forms: reset `failed` ledger entries to `seen`, persist, and re-emit them
/// as `watch://changed` (`waiting`/`ready`). Unknown targets are a no-op.
#[tauri::command]
pub fn watch_folders_retry(
    app: AppHandle,
    item_id: Option<String>,
    folder_id: Option<String>,
    id: Option<String>,
) -> Result<WatchRetryResult, String> {
    let folder_sel = folder_id.or(id);
    watch_folders_retry_inner(&app, item_id.as_deref(), folder_sel.as_deref())
}

/// Short-name alias of [`watch_folders_retry`] (same inner).
#[tauri::command]
pub fn watch_retry(
    app: AppHandle,
    item_id: Option<String>,
    folder_id: Option<String>,
    id: Option<String>,
) -> Result<WatchRetryResult, String> {
    let folder_sel = folder_id.or(id);
    watch_folders_retry_inner(&app, item_id.as_deref(), folder_sel.as_deref())
}

// --- watch_folders_clear_finished (Electron `manager.clearFinished`) ---------

fn prune_finished_ledger(store: &mut WatchStoreFile) -> usize {
    let mut cleared = 0usize;
    for entries in store.ledger.values_mut() {
        let before = entries.len();
        entries.retain(|_, e| !is_finished_outcome(&e.outcome));
        cleared += before - entries.len();
    }
    store.ledger.retain(|_, entries| !entries.is_empty());
    cleared
}

fn watch_folders_clear_finished_inner(app: &AppHandle) -> Result<WatchClearFinishedResult, String> {
    let path = watch_file_path(app)?;
    let _guard = lock_watch_store();
    let mut store = load_watch_store(&path);
    let cleared = prune_finished_ledger(&mut store);
    save_watch_store(&path, &store)?;
    Ok(WatchClearFinishedResult { cleared })
}

/// Prune finished (`done`-like) ledger entries and persist. See the section
/// notes on poller re-emission of still-present pruned files.
#[tauri::command]
pub fn watch_folders_clear_finished(app: AppHandle) -> Result<WatchClearFinishedResult, String> {
    watch_folders_clear_finished_inner(&app)
}

/// Short-name alias of [`watch_folders_clear_finished`] (same inner).
#[tauri::command]
pub fn watch_clear_finished(app: AppHandle) -> Result<WatchClearFinishedResult, String> {
    watch_folders_clear_finished_inner(&app)
}

#[cfg(test)]
mod watch_remaining_tests {
    use super::*;

    fn test_folder(id: &str, kind: &str) -> WatchFolder {
        WatchFolder {
            id: id.to_string(),
            path: format!(r"C:\watch\{id}"),
            kind: kind.to_string(),
            enabled: true,
            preset: None,
            output: None,
            bin: None,
            preset_id: None,
            output_dir: None,
            create_proxies: false,
            include_projects: false,
            process_existing: false,
        }
    }

    fn test_entry(outcome: &str) -> LedgerEntry {
        LedgerEntry {
            name: "a.mp4".to_string(),
            size: 1,
            mtime_ms: 2,
            at: 3,
            outcome: outcome.to_string(),
            fingerprint: String::new(),
        }
    }

    fn test_store() -> WatchStoreFile {
        let mut ledger: HashMap<String, HashMap<String, LedgerEntry>> = HashMap::new();
        ledger
            .entry("f1".to_string())
            .or_default()
            .insert(r"C:\watch\f1\a.mp4".to_string(), test_entry("failed"));
        ledger
            .entry("f1".to_string())
            .or_default()
            .insert(r"C:\watch\f1\b.mp4".to_string(), test_entry("seen"));
        ledger
            .entry("f2".to_string())
            .or_default()
            .insert(r"C:\watch\f2\c.mp4".to_string(), test_entry("failed"));
        ledger
            .entry("f2".to_string())
            .or_default()
            .insert(r"C:\watch\f2\d.mp4".to_string(), test_entry("baseline"));
        WatchStoreFile {
            version: 1,
            enabled: true,
            folders: vec![test_folder("f1", "ingest"), test_folder("f2", "export")],
            ledger,
        }
    }

    #[test]
    fn patch_paused_maps_to_enabled_and_rest_merges_into_folder() {
        let out_dir = std::env::temp_dir().to_string_lossy().into_owned();
        let parsed = parse_watch_patch(&serde_json::json!({
            "paused": true, "bin": "Watch folder", "createProxies": true,
            "presetId": "4k", "includeProjects": true, "processExisting": false,
            "outputDir": out_dir
        }))
        .expect("valid patch");
        let mut folder = test_folder("f1", "ingest");
        apply_watch_patch(&mut folder, &parsed);
        assert!(!folder.enabled, "paused must map to enabled=false");
        assert_eq!(folder.bin.as_deref(), Some("Watch folder"));
        assert_eq!(folder.preset_id.as_deref(), Some("4k"));
        assert_eq!(folder.output_dir.as_deref(), Some(out_dir.as_str()));
        assert!(folder.create_proxies);
        assert!(folder.include_projects);
        assert!(!folder.process_existing);
        // Serialised Electron shape: derived `paused` alias alongside the
        // canonical `enabled`, new fields in camelCase.
        let v = serde_json::to_value(&folder).expect("serialise folder");
        assert_eq!(v.get("paused").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get("enabled").and_then(|x| x.as_bool()), Some(false));
        assert_eq!(v.get("bin").and_then(|x| x.as_str()), Some("Watch folder"));
        assert_eq!(v.get("presetId").and_then(|x| x.as_str()), Some("4k"));
        assert_eq!(v.get("outputDir").and_then(|x| x.as_str()), Some(out_dir.as_str()));
        assert_eq!(v.get("createProxies").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get("includeProjects").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get("processExisting").and_then(|x| x.as_bool()), Some(false));
    }

    #[test]
    fn patch_enabled_alias_wins_over_paused() {
        let parsed = parse_watch_patch(&serde_json::json!({ "paused": true, "enabled": true }))
            .expect("valid patch");
        let mut folder = test_folder("f1", "ingest");
        apply_watch_patch(&mut folder, &parsed);
        assert!(folder.enabled);
    }

    #[test]
    fn load_watch_store_defaults_missing_fields_and_merges_legacy_ext() {
        let dir = std::env::temp_dir().join(format!(
            "openreel-t166-watch-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let f1_path = dir.join("f1").to_string_lossy().into_owned();
        let f2_path = dir.join("f2").to_string_lossy().into_owned();
        let out_dir = dir.join("out").to_string_lossy().into_owned();
        // Pre-T166 main shape: no bin/presetId/outputDir/createProxies/
        // includeProjects/processExisting keys on f1; f2 already carries
        // bin/createProxies (main must win over the legacy ext for those).
        let main = serde_json::json!({
            "version": 1,
            "enabled": true,
            "folders": [
                { "id": "f1", "path": f1_path, "kind": "ingest", "enabled": true },
                { "id": "f2", "path": f2_path, "kind": "export", "enabled": false,
                  "bin": "Mine", "createProxies": true }
            ],
            "ledger": {}
        });
        let ext = serde_json::json!({
            "f1": { "bin": "Watch folder", "createProxies": true, "presetId": "4k",
                    "outputDir": out_dir, "includeProjects": true, "processExisting": true },
            "f2": { "bin": "FromExt", "presetId": "wav" }
        });
        let main_path = dir.join("watch-folders.json");
        fs::write(&main_path, main.to_string()).expect("write main store");
        fs::write(dir.join("watch-folders-ext.json"), ext.to_string()).expect("write ext store");

        let store = load_watch_store(&main_path);
        assert_eq!(store.folders.len(), 2);
        let f1 = &store.folders[0];
        assert_eq!(f1.bin.as_deref(), Some("Watch folder"));
        assert_eq!(f1.preset_id.as_deref(), Some("4k"));
        assert_eq!(f1.output_dir.as_deref(), Some(out_dir.as_str()));
        assert!(f1.create_proxies);
        assert!(f1.include_projects);
        assert!(f1.process_existing);
        let f2 = &store.folders[1];
        assert!(!f2.enabled, "enabled stays canonical");
        assert_eq!(f2.bin.as_deref(), Some("Mine"), "main-file bin wins over ext");
        assert_eq!(f2.preset_id.as_deref(), Some("wav"), "ext fills missing presetId");
        assert!(!f2.include_projects, "missing everywhere defaults false");
        // Serialised shape: `paused` is the derived alias of `enabled`, and
        // the new fields ride along in camelCase.
        let v = serde_json::to_value(f2).expect("serialise folder");
        assert_eq!(v.get("paused").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get("enabled").and_then(|x| x.as_bool()), Some(false));
        assert_eq!(v.get("presetId").and_then(|x| x.as_str()), Some("wav"));
        assert_eq!(v.get("createProxies").and_then(|x| x.as_bool()), Some(true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_rejects_unknown_preset_key_types_and_long_bin() {
        assert_eq!(
            parse_watch_patch(&serde_json::json!({ "presetId": "8k" })).unwrap_err(),
            "Unknown export preset."
        );
        assert!(parse_watch_patch(&serde_json::json!({ "bogus": 1 }))
            .unwrap_err()
            .contains("Unknown watch folder patch field"));
        assert!(parse_watch_patch(&serde_json::json!({ "paused": "yes" })).is_err());
        assert!(parse_watch_patch(&serde_json::json!({ "bin": 3 })).is_err());
        assert!(parse_watch_patch(&serde_json::json!({ "outputDir": "relative/out" })).is_err());
        assert!(parse_watch_patch(&serde_json::json!("nope")).is_err());
        let long_bin = serde_json::json!({ "bin": "x".repeat(201) });
        assert!(parse_watch_patch(&long_bin).is_err());
        assert!(parse_watch_patch(&serde_json::json!({ "presetId": "wav" })).is_ok());
    }

    #[test]
    fn prune_finished_keeps_baseline_and_seen_only() {
        let mut store = test_store();
        store
            .ledger
            .get_mut("f2")
            .expect("f2 ledger")
            .insert(r"C:\watch\f2\e.mp4".to_string(), test_entry("rendered"));
        store
            .ledger
            .get_mut("f1")
            .expect("f1 ledger")
            .insert(r"C:\watch\f1\f.mp4".to_string(), test_entry("done"));
        let cleared = prune_finished_ledger(&mut store);
        assert_eq!(cleared, 4, "failed x2 + rendered + done");
        let mut remaining: Vec<&str> = store
            .ledger
            .values()
            .flat_map(|m| m.values().map(|e| e.outcome.as_str()))
            .collect();
        remaining.sort_unstable();
        assert_eq!(remaining, vec!["baseline", "seen"]);
        assert!(is_finished_outcome("imported") && !is_finished_outcome("seen"));
        assert!(is_failed_outcome("error") && !is_failed_outcome("baseline"));
    }

    #[test]
    fn retry_targets_resolve_by_folder_item_path_and_all() {
        let store = test_store();
        assert_eq!(
            resolve_retry_targets(&store, None, Some("f1")),
            vec![("f1".to_string(), r"C:\watch\f1\a.mp4".to_string())]
        );
        assert_eq!(
            resolve_retry_targets(&store, Some("f2"), None),
            vec![("f2".to_string(), r"C:\watch\f2\c.mp4".to_string())]
        );
        assert_eq!(
            resolve_retry_targets(&store, Some(r"C:\watch\f2\c.mp4"), None),
            vec![("f2".to_string(), r"C:\watch\f2\c.mp4".to_string())]
        );
        assert_eq!(
            resolve_retry_targets(&store, Some(r"f1:C:\watch\f1\a.mp4"), None),
            vec![("f1".to_string(), r"C:\watch\f1\a.mp4".to_string())]
        );
        assert_eq!(resolve_retry_targets(&store, None, None).len(), 2);
        assert!(resolve_retry_targets(&store, Some("nope"), None).is_empty());
        assert!(resolve_retry_targets(&store, None, Some("nope")).is_empty());
    }

    #[test]
    fn watch_render_args_default_libx264_crf23_no_scale() {
        let args = build_watch_render_args(
            Path::new("in.mov"),
            Path::new("out.mp4"),
            &WatchRenderPreset::default(),
        );
        assert_eq!(
            args,
            vec![
                "-y", "-nostdin", "-i", "in.mov", "-c:v", "libx264", "-crf", "23",
                "-pix_fmt", "yuv420p", "-movflags", "+faststart", "out.mp4",
            ]
        );
    }

    #[test]
    fn watch_render_args_scale_width_and_preset_crf() {
        let preset = WatchRenderPreset {
            width: Some(640),
            height: None,
            crf: Some(18),
        };
        let args = build_watch_render_args(Path::new("in.mov"), Path::new("out.mp4"), &preset);
        assert!(args.iter().any(|a| a == "scale=640:-2"), "args: {args:?}");
        assert!(args.iter().any(|a| a == "18"), "args: {args:?}");
        // Both dimensions fixed -> exact scale; crf clamps to 51.
        let preset = WatchRenderPreset {
            width: Some(1280),
            height: Some(720),
            crf: Some(99),
        };
        let args = build_watch_render_args(Path::new("in.mov"), Path::new("out.mp4"), &preset);
        assert!(args.iter().any(|a| a == "scale=1280:720"), "args: {args:?}");
        assert!(args.iter().any(|a| a == "51"), "args: {args:?}");
        assert!(watch_outcome_is_terminal("done") && watch_outcome_is_terminal("failed"));
        assert!(!watch_outcome_is_terminal("seen") && !watch_outcome_is_terminal("baseline"));
    }

    #[test]
    fn watch_patch_preset_and_output_passthrough() {
        let parsed = parse_watch_patch(&serde_json::json!({
            "preset": { "width": 640, "crf": 20 },
            "output": "rendered"
        }))
        .expect("valid preset/output patch");
        let mut folder = test_folder("f2", "export");
        apply_watch_patch(&mut folder, &parsed);
        let preset = folder.preset.clone().expect("preset stored on folder");
        assert_eq!(preset.width, Some(640));
        assert_eq!(preset.crf, Some(20));
        assert_eq!(folder.output.as_deref(), Some("rendered"));
        // Bad preset shapes are rejected; empty output clears.
        assert!(parse_watch_patch(&serde_json::json!({ "preset": { "width": "wide" } })).is_err());
        assert!(parse_watch_patch(&serde_json::json!({ "preset": { "bitrate": 100 } })).is_err());
        assert!(parse_watch_patch(&serde_json::json!({ "preset": 640 })).is_err());
        let parsed = parse_watch_patch(&serde_json::json!({ "output": "" })).expect("clear output");
        apply_watch_patch(&mut folder, &parsed);
        assert_eq!(folder.output, None);
    }

    #[test]
    fn watch_effective_preset_and_output_resolution() {
        let mut folder = test_folder("f2", "export");
        // Defaults: no preset, <folder>/output.
        assert_eq!(watch_effective_preset(&folder, None), WatchRenderPreset::default());
        assert_eq!(
            watch_export_output_dir(&folder, None),
            Path::new(&folder.path).join("output")
        );
        // Electron presetId/outputDir fall back when preset/output are unset.
        folder.preset_id = Some("1080p-high".to_string());
        folder.output_dir = Some(r"C:\elsewhere\out".to_string());
        assert_eq!(watch_effective_preset(&folder, None).width, Some(1920));
        assert_eq!(
            watch_export_output_dir(&folder, None),
            PathBuf::from(r"C:\elsewhere\out")
        );
        // Explicit preset/output win over the Electron spellings.
        folder.preset = Some(WatchRenderPreset {
            width: Some(320),
            height: None,
            crf: Some(28),
        });
        folder.output = Some("rel-out".to_string());
        let effective = watch_effective_preset(&folder, None);
        assert_eq!(effective.width, Some(320));
        assert_eq!(effective.crf, Some(28));
        assert_eq!(
            watch_export_output_dir(&folder, None),
            Path::new(&folder.path).join("rel-out")
        );
    }

    #[test]
    fn ledger_content_matches_ignores_mtime_touch_but_not_edits() {
        // T436: a settled file whose mtime moved (touch) but whose size and
        // content are unchanged must match the ledger entry, so the poller
        // refreshes the ledger instead of re-emitting/re-rendering. The
        // helper takes no mtime at all, so a touch cannot change the verdict.
        let mut entry = test_entry("seen");
        entry.size = 10;
        entry.fingerprint = "10-0123456789abcdef".to_string();
        assert!(ledger_content_matches(&entry, 10, "10-0123456789abcdef"));
        // Same-size content edit: fingerprint differs -> treated as changed.
        assert!(!ledger_content_matches(&entry, 10, "10-fedcba9876543210"));
        // Size change: not handled even if a fingerprint string matched.
        assert!(!ledger_content_matches(&entry, 11, "10-0123456789abcdef"));
        // Stored fingerprint but unreadable now (empty): fall through to emit.
        assert!(!ledger_content_matches(&entry, 10, ""));
        // Legacy entry without a fingerprint (pre-T436 store): same size is
        // the stable identity available; a size change still differs.
        let legacy = test_entry("baseline");
        assert!(ledger_content_matches(&legacy, legacy.size, ""));
        assert!(!ledger_content_matches(&legacy, legacy.size + 1, ""));
    }

    #[test]
    fn watch_file_fingerprint_stable_for_same_content_changes_for_edit() {
        let dir = std::env::temp_dir().join(format!(
            "openreel-t436-watch-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("clip.mp4");
        fs::write(&file, b"hello watch folder").expect("write");
        let first = watch_file_fingerprint(&file);
        assert!(!first.is_empty());
        // Touch simulation: rewrite identical bytes (fresh mtime) -> same fingerprint.
        fs::write(&file, b"hello watch folder").expect("rewrite same bytes");
        assert_eq!(watch_file_fingerprint(&file), first);
        // Same-length edit -> different fingerprint.
        fs::write(&file, b"hello watch foldeR").expect("rewrite edited bytes");
        assert_ne!(watch_file_fingerprint(&file), first);
        // Tail sample (>256 KiB): an edit in the last bytes is still caught.
        let big = dir.join("big.mp4");
        let mut bytes = vec![7u8; 300_000];
        fs::write(&big, &bytes).expect("write big");
        let big_first = watch_file_fingerprint(&big);
        assert!(!big_first.is_empty());
        bytes[299_999] = 9;
        fs::write(&big, &bytes).expect("rewrite big tail");
        assert_ne!(watch_file_fingerprint(&big), big_first);
        // Missing file -> empty (callers fall back instead of failing the poll).
        assert_eq!(watch_file_fingerprint(&dir.join("missing.mp4")), "");
        let _ = fs::remove_dir_all(&dir);
    }
}








