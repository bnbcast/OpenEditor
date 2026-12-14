//! Media pool panel (T511): import list, duration probing, and
//! add-to-timeline actions for the native editor.
//!
//! [`MediaPool`] is runtime UI state, not project JSON: its [`MediaItem`]
//! is a panel-local type (distinct from the serialized `model::MediaItem`)
//! holding a local path, classified [`MediaKind`], probed duration, and a
//! thumbnail handle that stays `None` until thumbnail generation lands.
//! [`media_item_to_timeline_clip`] converts an item to a
//! [`timeline::TimelineClip`] and [`add_media_to_timeline`] appends it
//! at the end of a track, for the integrator to call on
//! [`MediaPoolAction::AddToTimeline`].
//!
//! Wire-up: declare `pub mod media_pool;` in `lib.rs`, hold a
//! `media_pool::MediaPool` in app state, and call [`MediaPool::show_panel`]
//! inside a panel each frame. It requests duration probes for unprobed
//! items and polls their results itself, so no extra plumbing is needed:
//!
//! ```ignore
//! egui::SidePanel::left("media_pool").show(ctx, |ui| {
//!     let actions = self.media_pool.show_panel(ui, &mut pick_files);
//!     for action in actions {
//!         match action {
//!             media_pool::MediaPoolAction::AddToTimeline(id) => { /* ... */ }
//!         }
//!     }
//! });
//! ```
//!
//! File picking is injected as a closure: T505's `project_io` landed
//! single-file `rfd` dialogs but no media multi-select helper, so pass
//! a closure mapping `rfd::FileDialog::new().pick_files()` handles to
//! their `path()`s, or [`pick_files_stub`] (imports nothing) until a
//! shared picker exists.
//!
//! OS drag-and-drop is handled by the app shell polling egui's
//! `ctx.input(|i| i.raw.dropped_files.clone())` each frame and calling
//! [`MediaPool::add_dropped_files`] (which filters via
//! [`dropped_paths`]); the pool panel itself needs no changes.
//!
//! Durations come from a background thread per item running
//! `ffprobe`/`ffmpeg -i <path>`; stderr is parsed by `editor-core`
//! (`editor_core::probe::parse_ffmpeg_probe`, via
//! [`probe_duration_from_stderr`]). Honest gap: editor-core (T651/M2)
//! exposes only pure text parsers -- it has no process-spawn or
//! path-based probe entry point -- so spawning the probe program
//! stays here in [`probe_duration_with_program`] and editor-core owns
//! the parsing; the pre-wiring local parser ([`parse_duration_secs`])
//! remains as the fallback when editor-core yields no duration. No
//! timeout is enforced on the probe child (it runs off the UI thread,
//! and `-i` header reads are short-lived); a failed/absent duration
//! leaves `duration_sec: None` (never panics, never blocks the UI).

use crate::timeline;
use editor_core::probe::MediaProbe;
use eframe::egui;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};

// ---------------------------------------------------------------------------
// Media kind classification (pure)
// ---------------------------------------------------------------------------

/// Video file extensions (lowercase, no leading dot).
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "3g2", "3gp", "asf", "avi", "divx", "f4v", "flv", "m2ts", "m4v", "mkv", "mov", "mp4",
    "mpeg", "mpg", "mts", "mxf", "ogv", "rm", "rmvb", "ts", "vob", "webm", "wmv",
];

/// Audio file extensions (lowercase, no leading dot).
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "aac", "ac3", "aif", "aiff", "amr", "ape", "dts", "ec3", "flac", "m4a", "mid", "midi",
    "mp3", "oga", "ogg", "opus", "ra", "wav", "wma",
];

/// Image file extensions (lowercase, no leading dot).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "avif", "bmp", "gif", "heic", "heif", "ico", "jpeg", "jpg", "jxl", "png", "svg", "tif",
    "tiff", "webp",
];

/// Kind of a media file, classified from its name extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
    Unknown,
}

impl MediaKind {
    /// Classify by file extension; see [`classify_extension`].
    pub fn from_extension(ext: &str) -> Self {
        classify_extension(ext)
    }

    /// Classify by path extension; see [`classify_path`].
    pub fn from_path(path: &Path) -> Self {
        classify_path(path)
    }

    /// Whether this kind normally carries a duration worth probing
    /// (video/audio; stills and unknown files are not probed).
    pub fn requires_duration_probe(self) -> bool {
        matches!(self, Self::Video | Self::Audio)
    }

    /// Human-readable label for display in the panel.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Image => "Image",
            Self::Unknown => "Unknown",
        }
    }
}

/// Classify a bare extension (with or without a leading dot,
/// case-insensitive) into a [`MediaKind`]. Anything unrecognized —
/// including no extension — is [`MediaKind::Unknown`].
pub fn classify_extension(ext: &str) -> MediaKind {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if VIDEO_EXTENSIONS.contains(&normalized.as_str()) {
        MediaKind::Video
    } else if AUDIO_EXTENSIONS.contains(&normalized.as_str()) {
        MediaKind::Audio
    } else if IMAGE_EXTENSIONS.contains(&normalized.as_str()) {
        MediaKind::Image
    } else {
        MediaKind::Unknown
    }
}

/// Classify a path by its extension; see [`classify_extension`]. A path
/// with no (or a non-UTF-8) extension is [`MediaKind::Unknown`].
pub fn classify_path(path: &Path) -> MediaKind {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(classify_extension)
        .unwrap_or(MediaKind::Unknown)
}

// ---------------------------------------------------------------------------
// OS drag-and-drop import (pure helpers, T618)
// ---------------------------------------------------------------------------

/// Whether `path` can be imported into the pool from an OS drop (or a
/// file dialog): non-empty and its extension classifies to a known
/// video/audio/image kind (see [`classify_path`], case-insensitive).
/// Unsupported extensions and extensionless paths (dropped folders
/// included) are rejected.
pub fn is_supported_media_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && classify_path(path) != MediaKind::Unknown
}

/// Keep only importable paths (see [`is_supported_media_path`]) from
/// `paths`, preserving input order and dropping duplicates within the
/// batch (identity is [`media_id_for_path`], the same dedupe the pool
/// itself applies). Pure: no filesystem access — a path that does not
/// exist on disk still passes here and is left to probing/import.
pub fn supported_media_paths<I: IntoIterator<Item = PathBuf>>(paths: I) -> Vec<PathBuf> {
    let mut seen: HashSet<MediaId> = HashSet::new();
    let mut kept = Vec::new();
    for path in paths {
        if !is_supported_media_path(&path) {
            continue;
        }
        if seen.insert(media_id_for_path(&path)) {
            kept.push(path);
        }
    }
    kept
}

/// Extract the importable filesystem paths from one frame's OS-dropped
/// files (T618). egui 0.29 has no `Event::CopyFiles`/`DroppedFiles`
/// variant: the native backend reports drops as
/// `RawInput::dropped_files: Vec<egui::DroppedFile>` (read it via
/// `ctx.input(|i| i.raw.dropped_files.clone())`), with `path` set by
/// egui-winit. Entries without a path (the web backend carries
/// `name`/`bytes` instead — the pool is path-based) and unsupported
/// extensions are skipped; see [`supported_media_paths`].
pub fn dropped_paths(dropped: &[egui::DroppedFile]) -> Vec<PathBuf> {
    supported_media_paths(dropped.iter().filter_map(|file| file.path.clone()))
}

// ---------------------------------------------------------------------------
// Media item identity (pure)
// ---------------------------------------------------------------------------

/// Stable identity of a pooled media file: a hash of its normalized path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MediaId(pub u64);

impl fmt::Display for MediaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// Hash a path into a [`MediaId`] (FNV-1a 64 over the normalized path
/// string: `\` becomes `/`, trailing separators are dropped, and on
/// Windows the path is lowercased since its filesystem is
/// case-insensitive). Pure and deterministic across runs/platforms.
pub fn media_id_for_path(path: &Path) -> MediaId {
    let mut normalized = path.to_string_lossy().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if cfg!(windows) {
        normalized = normalized.to_ascii_lowercase();
    }
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    for byte in normalized.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    MediaId(hash)
}

// ---------------------------------------------------------------------------
// Media item
// ---------------------------------------------------------------------------

/// One file in the media pool. `thumb` is an `egui::TextureHandle` slot
/// reserved for a later thumbnail pass; it is always `None` for now (no
/// producer fills it), so the panel shows a placeholder instead.
pub struct MediaItem {
    pub id: MediaId,
    pub path: PathBuf,
    /// Low-resolution proxy rendition of `path`, when one has been
    /// generated/attached; `None` until then. Additive: constructors
    /// default it to `None`, and [`effective_source_path`] falls back
    /// to `path` while it is absent.
    pub proxy_path: Option<PathBuf>,
    pub name: String,
    pub kind: MediaKind,
    /// Container duration in seconds, filled in by the probe thread;
    /// `None` until probing finishes (or forever, if probing fails or
    /// the kind needs no probe).
    pub duration_sec: Option<f64>,
    pub thumb: Option<egui::TextureHandle>,
    /// User-assigned tags (trimmed, non-empty, deduped
    /// ASCII-case-insensitively; see [`sanitize_tags`],
    /// [`MediaItem::add_tag`]). Empty for newly imported items.
    pub tags: Vec<String>,
}

// Manual Debug: `egui::TextureHandle` has no `Debug` impl.
impl fmt::Debug for MediaItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaItem")
            .field("id", &self.id)
            .field("path", &self.path)
            .field("proxy_path", &self.proxy_path)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("duration_sec", &self.duration_sec)
            .field("tags", &self.tags)
            .field("thumb_present", &self.thumb.is_some())
            .finish()
    }
}

// Manual PartialEq: compares thumbnails by texture identity rather than
// requiring `TextureHandle: PartialEq`.
impl PartialEq for MediaItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.path == other.path
            && self.proxy_path == other.proxy_path
            && self.name == other.name
            && self.kind == other.kind
            && self.duration_sec == other.duration_sec
            && self.tags == other.tags
            && self.thumb.as_ref().map(|t| t.id()) == other.thumb.as_ref().map(|t| t.id())
    }
}

impl Clone for MediaItem {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            path: self.path.clone(),
            proxy_path: self.proxy_path.clone(),
            name: self.name.clone(),
            kind: self.kind,
            duration_sec: self.duration_sec,
            thumb: self.thumb.clone(),
            tags: self.tags.clone(),
        }
    }
}

impl MediaItem {
    /// Build an item from a path: id/kind/name derive from the path,
    /// duration and thumbnail start empty.
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        Self {
            id: media_id_for_path(&path),
            path: path.clone(),
            proxy_path: None,
            name,
            kind: classify_path(&path),
            duration_sec: None,
            thumb: None,
            tags: Vec::new(),
        }
    }

    /// Alias for [`Self::new`].
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::new(path)
    }

    /// Builder form of [`Self::add_tag`]: replace this item's tags
    /// with `tags`, sanitized via [`sanitize_tags`], and return it.
    pub fn with_tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.tags = sanitize_tags(tags);
        self
    }

    /// Add one tag (trimmed; empty or already-present tags — compared
    /// ASCII-case-insensitively — are rejected). Returns whether the
    /// tag was added.
    pub fn add_tag(&mut self, tag: &str) -> bool {
        let tag = tag.trim();
        if tag.is_empty()
            || self
                .tags
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(tag))
        {
            return false;
        }
        self.tags.push(tag.to_string());
        true
    }

    /// Remove every occurrence of `tag` (trimmed, ASCII-case-insensitive).
    /// Returns whether anything was removed.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        let tag = tag.trim();
        if tag.is_empty() {
            return false;
        }
        let before = self.tags.len();
        self.tags.retain(|existing| !existing.eq_ignore_ascii_case(tag));
        self.tags.len() != before
    }

    /// Whether `tag` (trimmed, ASCII-case-insensitive) is present.
    pub fn has_tag(&self, tag: &str) -> bool {
        let tag = tag.trim();
        !tag.is_empty()
            && self
                .tags
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(tag))
    }
}

/// Normalize a tag list: trim each tag, drop empties, and dedupe
/// ASCII-case-insensitively, keeping the first occurrence's casing
/// and position. Pure.
pub fn sanitize_tags<I, S>(tags: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut sanitized: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.as_ref().trim();
        if tag.is_empty()
            || sanitized
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(tag))
        {
            continue;
        }
        sanitized.push(tag.to_string());
    }
    sanitized
}

/// Effective source path for `item`: its proxy path when `use_proxy`
/// is set and a proxy is present (`item.proxy_path.is_some()`),
/// otherwise the original `item.path`. Pure: no filesystem access,
/// and the no-proxy case always falls back to the original path.
pub fn effective_source_path(item: &MediaItem, use_proxy: bool) -> &Path {
    match (use_proxy, item.proxy_path.as_deref()) {
        (true, Some(proxy_path)) => proxy_path,
        _ => &item.path,
    }
}

// ---------------------------------------------------------------------------
// Duration probing (pure parser + background-thread spawn)
// ---------------------------------------------------------------------------

/// Parse the container duration (seconds) out of `ffmpeg -i` /
/// `ffprobe -i` stderr, from its `Duration: HH:MM:SS.cc` line. Returns
/// `None` when there is no such line or the value is not a well-formed
/// non-negative time (`Duration: N/A`, garbage, negative, ...).
/// Ported from `parse_duration_secs` in the Tauri `media.rs`.
/// Retained as the local fallback parser: the probe path delegates to
/// `editor_core::probe::parse_ffmpeg_probe` first (see
/// [`probe_duration_from_stderr`]) and uses this only when that yields
/// no usable duration.
pub fn parse_duration_secs(stderr: &str) -> Option<f64> {
    let pos = stderr.find("Duration:")?;
    let rest = stderr[pos + "Duration:".len()..].trim_start();
    let token = rest
        .split(|c: char| c == ',' || c.is_whitespace())
        .next()
        .filter(|token| !token.is_empty())?;
    let mut parts = token.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds)
}

/// Map an `editor-core` [`MediaProbe`] onto the duration a pooled item
/// carries: its `duration` when finite and non-negative, else `None`.
/// Pure: the only [`MediaItem`] field a probe result feeds today is
/// `duration_sec` (see [`apply_media_probe`]); the probe's width /
/// codec / stream fields have no pooled field yet.
pub fn duration_from_probe(probe: &MediaProbe) -> Option<f64> {
    probe
        .duration
        .filter(|duration| duration.is_finite() && *duration >= 0.0)
}

/// Apply an `editor-core` [`MediaProbe`] to `item`: a usable probed
/// duration (see [`duration_from_probe`]) replaces
/// `item.duration_sec`; an absent/unusable one leaves the item
/// untouched (the previous stub behavior: `duration_sec` stays `None`,
/// or keeps its earlier value). Pure and never panics.
pub fn apply_media_probe(item: &mut MediaItem, probe: &MediaProbe) {
    if let Some(duration_sec) = duration_from_probe(probe) {
        item.duration_sec = Some(duration_sec);
    }
}

/// Parse a probe duration out of `ffprobe`/`ffmpeg -i` stderr via
/// `editor-core` (`editor_core::probe::parse_ffmpeg_probe`, pure text
/// in/out -- editor-core has no process-spawn or path-based entry
/// point, so running the program stays in
/// [`probe_duration_with_program`]). Falls back to the pre-wiring
/// local [`parse_duration_secs`] when editor-core yields no usable
/// duration, so behavior on unparseable stderr is unchanged (`None`).
pub fn probe_duration_from_stderr(stderr: &str) -> Option<f64> {
    let probe = editor_core::probe::parse_ffmpeg_probe(stderr);
    duration_from_probe(&probe).or_else(|| parse_duration_secs(stderr))
}

/// Probe program candidates, in order: `OPENREEL_FFPROBE`,
/// `OPENREEL_FFPROBE_PATH`, `OPENREEL_FFMPEG`, `OPENREEL_FFMPEG_PATH`,
/// `OPENEDITOR_FFMPEG_PATH` (when set and non-empty), then bare
/// `"ffprobe"` and `"ffmpeg"` on `PATH`.
pub fn duration_probe_programs() -> Vec<String> {
    let mut programs: Vec<String> = Vec::new();
    let mut push = |program: &str| {
        let program = program.trim();
        if !program.is_empty() && !programs.iter().any(|p| p == program) {
            programs.push(program.to_string());
        }
    };
    for key in [
        "OPENREEL_FFPROBE",
        "OPENREEL_FFPROBE_PATH",
        "OPENREEL_FFMPEG",
        "OPENREEL_FFMPEG_PATH",
        "OPENEDITOR_FFMPEG_PATH",
    ] {
        if let Ok(value) = std::env::var(key) {
            push(&value);
        }
    }
    push("ffprobe");
    push("ffmpeg");
    programs
}

/// Run one probe program against `path` (when `path` is a local file)
/// and parse its stderr via `editor-core` (see
/// [`probe_duration_from_stderr`]; spawning stays here because
/// editor-core is pure-text only). Blocking; call only from a worker
/// thread. The exit status is ignored (`ffmpeg -i` with no output
/// means an error exit by design); a missing program or an
/// unparseable/absent Duration line yields `None`.
pub fn probe_duration_with_program(program: &str, path: &Path) -> Option<f64> {
    let output = Command::new(program)
        .arg("-hide_banner")
        .arg("-i")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    probe_duration_from_stderr(&String::from_utf8_lossy(&output.stderr))
}

/// Blocking duration probe trying [`duration_probe_programs`] in order.
pub fn probe_duration_blocking(path: &Path) -> Option<f64> {
    duration_probe_programs()
        .iter()
        .find_map(|program| probe_duration_with_program(program, path))
}

/// Result of one background duration probe (`None` = probe failed).
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeResult {
    pub id: MediaId,
    pub path: PathBuf,
    pub duration_sec: Option<f64>,
}

/// Spawn a named background thread that probes `programs` in order for
/// `id`/`path` and reports exactly one [`ProbeResult`] on `tx` (a
/// thread-spawn failure reports `duration_sec: None` instead).
fn spawn_probe_thread(
    tx: Sender<ProbeResult>,
    id: MediaId,
    path: PathBuf,
    programs: Vec<String>,
) {
    let thread_path = path.clone();
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("media-pool-probe".to_string())
        .spawn(move || {
            let duration_sec = programs
                .iter()
                .find_map(|program| probe_duration_with_program(program, &thread_path));
            let _ = thread_tx.send(ProbeResult {
                id,
                path: thread_path,
                duration_sec,
            });
        });
    if spawned.is_err() {
        let _ = tx.send(ProbeResult {
            id,
            path,
            duration_sec: None,
        });
    }
}

/// Format a duration as `MM:SS.cc` (or `H:MM:SS.cc` past an hour).
/// Non-finite or negative input formats as `--:--`.
pub fn format_duration(duration_sec: f64) -> String {
    if !duration_sec.is_finite() || duration_sec < 0.0 {
        return "--:--".to_string();
    }
    let total_cs = (duration_sec * 100.0).round() as u64;
    let cs = total_cs % 100;
    let total_s = total_cs / 100;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{cs:02}")
    } else {
        format!("{m:02}:{s:02}.{cs:02}")
    }
}

// ---------------------------------------------------------------------------
// Pool state + panel
// ---------------------------------------------------------------------------

/// User intent emitted by the media pool panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPoolAction {
    /// The user clicked "Add to timeline" for this item.
    AddToTimeline(MediaId),
}

/// Placeholder picker for the panel: imports nothing. Use it as the
/// body of the dialog closure until a real multi-select picker is
/// wired in.
pub fn pick_files_stub() -> Vec<PathBuf> {
    Vec::new()
}

/// The media pool: imported items plus duration-probe plumbing.
///
/// Holds an mpsc receiver fed by per-item probe threads; call
/// [`Self::poll_probe_results`] each frame (or just use
/// [`Self::show_panel`], which polls and requests probes itself). Not
/// `Clone`/`Debug` (it owns the receiver) and intentionally not
/// serializable — project persistence belongs to the model types.
#[derive(Default)]
pub struct MediaPool {
    items: Vec<MediaItem>,
    probe_tx: Option<Sender<ProbeResult>>,
    probe_rx: Option<Receiver<ProbeResult>>,
    probe_pending: HashSet<MediaId>,
    /// Ids whose probe has reported back (successfully or not), so a
    /// failed probe is not retried every frame.
    probe_done: HashSet<MediaId>,
}

/// Sort order for [`MediaPool::sorted_items`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PoolSort {
    /// Display name ([`MediaItem::name`]), case-insensitive
    /// ascending; ties break by [`MediaId`].
    #[default]
    Name,
    /// Time added: insertion order. The pool keeps no timestamps, so
    /// this is the order items were added in (`add_path`/`add_paths`
    /// append; re-adding an already pooled path does not move it).
    TimeAdded,
    /// Probed duration ([`MediaItem::duration_sec`]) ascending, with
    /// unknown durations (`None`) last; ties break by display name,
    /// then [`MediaId`].
    Duration,
}

impl MediaPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[MediaItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: MediaId) -> Option<&MediaItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Borrowed view of the pooled items in `sort` order (see
    /// [`PoolSort`]); the pool's own insertion order is unchanged.
    pub fn sorted_items(&self, sort: PoolSort) -> Vec<&MediaItem> {
        let mut sorted: Vec<&MediaItem> = self.items.iter().collect();
        match sort {
            PoolSort::Name => {
                sorted.sort_by(|a, b| {
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            PoolSort::TimeAdded => {
                // `items` is already in add order (append-only).
            }
            PoolSort::Duration => {
                sorted.sort_by(|a, b| {
                    let by_duration = match (a.duration_sec, b.duration_sec) {
                        (Some(left), Some(right)) => {
                            left.partial_cmp(&right).unwrap_or(std::cmp::Ordering::Equal)
                        }
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    };
                    by_duration
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
        }
        sorted
    }

    /// Add one path, returning its id. Re-adding an already pooled path
    /// returns the existing id without duplicating the item.
    pub fn add_path(&mut self, path: impl AsRef<Path>) -> MediaId {
        let item = MediaItem::new(path);
        if let Some(existing) = self.items.iter().find(|existing| existing.id == item.id) {
            return existing.id;
        }
        let id = item.id;
        self.items.push(item);
        id
    }

    /// Add paths (e.g. from a file dialog), returning the ids of the
    /// *newly added* items in input order. Duplicates of pooled paths
    /// are skipped. Does not start probes — [`Self::show_panel`] and
    /// [`Self::import_via_dialog`] request them.
    pub fn add_paths<I: IntoIterator<Item = PathBuf>>(&mut self, paths: I) -> Vec<MediaId> {
        let mut added = Vec::new();
        for path in paths {
            let id = media_id_for_path(&path);
            if self.items.iter().any(|item| item.id == id) {
                continue;
            }
            self.items.push(MediaItem::new(path));
            added.push(id);
        }
        added
    }

    /// Import whatever the injected file dialog returns, and request
    /// duration probes for the new items. Returns the newly added ids.
    pub fn import_via_dialog(
        &mut self,
        pick_files: &mut dyn FnMut() -> Vec<PathBuf>,
    ) -> Vec<MediaId> {
        let paths = pick_files();
        let added = self.add_paths(paths);
        self.request_probes();
        added
    }

    /// Import files dropped from the OS onto the window (T618; see
    /// [`dropped_paths`]), requesting duration probes for the new
    /// items like [`Self::import_via_dialog`]. Returns the ids of the
    /// newly added items; unsupported types, pathless entries, and
    /// duplicates of already pooled paths are skipped.
    pub fn add_dropped_files(&mut self, dropped: &[egui::DroppedFile]) -> Vec<MediaId> {
        let added = self.add_paths(dropped_paths(dropped));
        self.request_probes();
        added
    }

    /// Remove an item (and its probe bookkeeping). A late probe result
    /// for the id is ignored. Returns whether the item was present.
    pub fn remove(&mut self, id: MediaId) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.probe_pending.remove(&id);
        self.probe_done.remove(&id);
        self.items.len() != before
    }

    /// Rename the pooled item `id` to `new_name`: sets its display
    /// `name` (what the panel row and the timeline clip label show).
    /// The name is trimmed; an empty-after-trim name or an unknown
    /// `id` is rejected (`false`, nothing changes). `path` and `id`
    /// are never changed: the id is a hash of the path
    /// ([`media_id_for_path`]), so a rename must not pretend the
    /// underlying file moved.
    pub fn rename_item(&mut self, id: MediaId, new_name: &str) -> bool {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return false;
        }
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        item.name = new_name.to_string();
        true
    }

    /// Remove every pooled item whose id is in `ids`, returning how
    /// many were actually removed (unknown ids count for nothing and
    /// duplicates in `ids` count once). Probe bookkeeping — the
    /// `probe_pending`/`probe_done` sets — for the requested ids is
    /// cleared as well, so a late probe result for a removed item is
    /// ignored on arrival, like [`Self::remove`]. The pool tracks no
    /// selection state, so there is no selected item to repair.
    pub fn remove_items(&mut self, ids: &[MediaId]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let to_remove: HashSet<MediaId> = ids.iter().copied().collect();
        let before = self.items.len();
        self.items.retain(|item| !to_remove.contains(&item.id));
        for id in ids {
            self.probe_pending.remove(id);
            self.probe_done.remove(id);
        }
        before - self.items.len()
    }

    /// Replace the tags of pooled item `id` with `tags`, sanitized
    /// via [`sanitize_tags`]. Returns `false` for an unknown `id`.
    pub fn retag_item(&mut self, id: MediaId, tags: &[String]) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        item.tags = sanitize_tags(tags.iter().map(|tag| tag.as_str()));
        true
    }

    /// Add one tag to pooled item `id` (see [`MediaItem::add_tag`]);
    /// `false` for an unknown `id`, an empty tag, or a duplicate.
    pub fn add_tag(&mut self, id: MediaId, tag: &str) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        item.add_tag(tag)
    }

    /// Remove one tag from pooled item `id`
    /// (see [`MediaItem::remove_tag`]); `false` for an unknown `id`,
    /// an empty tag, or a tag that is not present.
    pub fn remove_tag(&mut self, id: MediaId, tag: &str) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        item.remove_tag(tag)
    }

    /// Drop all items and probe bookkeeping (a late probe result for a
    /// dropped id is ignored on arrival).
    pub fn clear(&mut self) {
        self.items.clear();
        self.probe_pending.clear();
        self.probe_done.clear();
    }

    /// Number of duration probes currently in flight.
    pub fn probe_pending_count(&self) -> usize {
        self.probe_pending.len()
    }

    /// Spawn background probes (via [`duration_probe_programs`]) for
    /// pooled video/audio items whose duration is still unknown and
    /// whose probe has not already reported. Returns how many probes
    /// were started.
    pub fn request_probes(&mut self) -> usize {
        self.request_probes_with(&duration_probe_programs())
    }

    /// [`Self::request_probes`] with explicit probe programs
    /// (tests pass a bogus program to exercise the failure path).
    pub fn request_probes_with(&mut self, programs: &[String]) -> usize {
        let needed: Vec<(MediaId, PathBuf)> = self
            .items
            .iter()
            .filter(|item| {
                item.kind.requires_duration_probe()
                    && item.duration_sec.is_none()
                    && !self.probe_pending.contains(&item.id)
                    && !self.probe_done.contains(&item.id)
            })
            .map(|item| (item.id, item.path.clone()))
            .collect();
        if needed.is_empty() {
            return 0;
        }
        if self.probe_rx.is_none() || self.probe_tx.is_none() {
            let (tx, rx) = channel::<ProbeResult>();
            self.probe_tx = Some(tx);
            self.probe_rx = Some(rx);
        }
        let Some(tx) = self.probe_tx.clone() else {
            return 0;
        };
        let programs = programs.to_vec();
        let mut started = 0;
        for (id, path) in needed {
            self.probe_pending.insert(id);
            spawn_probe_thread(tx.clone(), id, path, programs.clone());
            started += 1;
        }
        started
    }

    /// Drain any completed probe results into the pooled items
    /// (non-blocking). Returns how many results were applied.
    pub fn poll_probe_results(&mut self) -> usize {
        // Collect first: applying results needs `&mut self.items` while
        // the receiver is borrowed from `self`.
        let mut results: Vec<ProbeResult> = Vec::new();
        if let Some(rx) = &self.probe_rx {
            loop {
                match rx.try_recv() {
                    Ok(result) => results.push(result),
                    Err(_) => break,
                }
            }
        }
        let applied = results.len();
        for result in results {
            self.probe_pending.remove(&result.id);
            self.probe_done.insert(result.id);
            if let Some(duration_sec) = result.duration_sec {
                if let Some(item) = self.items.iter_mut().find(|item| item.id == result.id) {
                    item.duration_sec = Some(duration_sec);
                }
            }
        }
        applied
    }

    /// Render the media pool panel into `ui`: an "Import media" button
    /// (backed by the injected `pick_files` dialog closure), then one
    /// row per item (kind, name, "Proxy" badge when a proxy is present,
    /// duration/probing state, thumbnail placeholder) with an
    /// "Add to timeline" button. Requests probes for unprobed items
    /// and polls results before drawing. Returns
    /// the actions clicked this frame (usually empty or one
    /// [`MediaPoolAction::AddToTimeline`]).
    pub fn show_panel(
        &mut self,
        ui: &mut egui::Ui,
        pick_files: &mut dyn FnMut() -> Vec<PathBuf>,
    ) -> Vec<MediaPoolAction> {
        self.request_probes();
        self.poll_probe_results();

        let mut actions = Vec::new();
        ui.heading("Media Pool");
        if ui.button("Import media").clicked() {
            self.import_via_dialog(pick_files);
        }
        ui.separator();
        if self.items.is_empty() {
            ui.label("No media imported yet.");
            return actions;
        }

        let pending: Vec<MediaId> = self.probe_pending.iter().copied().collect();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for item in &self.items {
                ui.horizontal(|ui| {
                    if item.thumb.is_some() {
                        // Thumbnail painting lands with generation;
                        // until then just mark the slot.
                        ui.label("[thumb]");
                    }
                    ui.label(format!("[{}]", item.kind.label()));
                    ui.label(&item.name);
                    if item.proxy_path.is_some() {
                        ui.label("Proxy");
                    }
                    match item.duration_sec {
                        Some(duration_sec) => {
                            ui.label(format_duration(duration_sec));
                        }
                        None if pending.contains(&item.id) => {
                            ui.label("probing…");
                        }
                        None => {
                            ui.label("unknown duration");
                        }
                    }
                    if ui.button("Add to timeline").clicked() {
                        actions.push(MediaPoolAction::AddToTimeline(item.id));
                    }
                });
            }
        });
        actions
    }
}

// ---------------------------------------------------------------------------
// Media pool -> timeline conversion (glue)
// ---------------------------------------------------------------------------

/// Fallback clip duration (seconds) for a pooled item whose duration is
/// unknown (`duration_sec: None`, e.g. not yet probed or a still image).
pub const DEFAULT_MEDIA_CLIP_DURATION_SEC: f64 = 5.0;

/// Timeline clip fill colour for [`MediaKind::Video`] items (blue).
pub const VIDEO_CLIP_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 140, 220);
/// Timeline clip fill colour for [`MediaKind::Audio`] items (green).
pub const AUDIO_CLIP_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 190, 90);
/// Timeline clip fill colour for [`MediaKind::Image`] items (purple).
pub const IMAGE_CLIP_COLOR: egui::Color32 = egui::Color32::from_rgb(170, 105, 220);
/// Timeline clip fill colour for [`MediaKind::Unknown`] items (gray).
pub const UNKNOWN_CLIP_COLOR: egui::Color32 = egui::Color32::from_rgb(128, 128, 128);

/// Timeline clip fill colour for `kind`; see the `*_CLIP_COLOR`
/// constants.
pub fn timeline_color_for_kind(kind: MediaKind) -> egui::Color32 {
    match kind {
        MediaKind::Video => VIDEO_CLIP_COLOR,
        MediaKind::Audio => AUDIO_CLIP_COLOR,
        MediaKind::Image => IMAGE_CLIP_COLOR,
        MediaKind::Unknown => UNKNOWN_CLIP_COLOR,
    }
}

/// Convert a pooled item to a [`timeline::TimelineClip`] on `track`
/// starting at `start_sec`: the duration is the probed
/// `item.duration_sec` (cast to `f32`), or
/// [`DEFAULT_MEDIA_CLIP_DURATION_SEC`] (5 seconds) when unknown, the
/// label is the item's name, and the colour depends on its
/// [`MediaKind`] (see [`timeline_color_for_kind`]). Duration/start
/// sanitization is [`timeline::TimelineClip::new`]'s (invalid values
/// become `0.0`).
pub fn media_item_to_timeline_clip(
    item: &MediaItem,
    track: usize,
    start_sec: f32,
) -> timeline::TimelineClip {
    let duration_sec = item.duration_sec.unwrap_or(DEFAULT_MEDIA_CLIP_DURATION_SEC) as f32;
    timeline::TimelineClip::new(
        track,
        start_sec,
        duration_sec,
        item.name.clone(),
        timeline_color_for_kind(item.kind),
    )
}

/// Append the pooled item `id` to `clips` on `track`, starting at the
/// end of that track (the maximum [`timeline::TimelineClip::end_sec`]
/// among clips already on it, or `0.0` when the track is empty), via
/// [`media_item_to_timeline_clip`]. Returns `false` — leaving `clips`
/// unchanged — when `id` is not in `pool`.
pub fn add_media_to_timeline(
    pool: &MediaPool,
    clips: &mut Vec<timeline::TimelineClip>,
    id: MediaId,
    track: usize,
) -> bool {
    let Some(item) = pool.get(id) else {
        return false;
    };
    let start_sec = clips
        .iter()
        .filter(|clip| clip.track == track)
        .map(|clip| clip.end_sec())
        .fold(0.0_f32, f32::max);
    clips.push(media_item_to_timeline_clip(item, track, start_sec));
    true
}

/// Free-function form of [`MediaPool::show_panel`], mirroring the
/// inspector panel's `render_*` entry point.
pub fn render_media_pool_panel(
    ui: &mut egui::Ui,
    pool: &mut MediaPool,
    pick_files: &mut dyn FnMut() -> Vec<PathBuf>,
) -> Vec<MediaPoolAction> {
    pool.show_panel(ui, pick_files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn classify_extension_cases() {
        assert_eq!(classify_extension("mp4"), MediaKind::Video);
        assert_eq!(classify_extension(".MP4"), MediaKind::Video);
        assert_eq!(classify_extension(" MkV "), MediaKind::Video);
        assert_eq!(classify_extension("webm"), MediaKind::Video);
        assert_eq!(classify_extension("mp3"), MediaKind::Audio);
        assert_eq!(classify_extension(".WAV"), MediaKind::Audio);
        assert_eq!(classify_extension("flac"), MediaKind::Audio);
        assert_eq!(classify_extension("png"), MediaKind::Image);
        assert_eq!(classify_extension("JPEG"), MediaKind::Image);
        assert_eq!(classify_extension("svg"), MediaKind::Image);
        assert_eq!(classify_extension("txt"), MediaKind::Unknown);
        assert_eq!(classify_extension(""), MediaKind::Unknown);
        assert_eq!(classify_extension("."), MediaKind::Unknown);
        assert_eq!(MediaKind::from_extension("mov"), MediaKind::Video);
    }

    #[test]
    fn classify_path_cases() {
        assert_eq!(
            classify_path(Path::new("/media/clip.MP4")),
            MediaKind::Video
        );
        assert_eq!(
            classify_path(Path::new("/media/song.mp3")),
            MediaKind::Audio
        );
        assert_eq!(
            classify_path(Path::new("/media/photo.png")),
            MediaKind::Image
        );
        assert_eq!(
            classify_path(Path::new("/media/archive.tar.gz")),
            MediaKind::Unknown
        );
        assert_eq!(classify_path(Path::new("/media/noext")), MediaKind::Unknown);
        assert_eq!(
            MediaKind::from_path(Path::new("a.mov")),
            MediaKind::Video
        );
        assert!(MediaKind::Video.requires_duration_probe());
        assert!(MediaKind::Audio.requires_duration_probe());
        assert!(!MediaKind::Image.requires_duration_probe());
        assert!(!MediaKind::Unknown.requires_duration_probe());
    }

    #[test]
    fn parse_duration_from_synthetic_ffmpeg_stderr() {
        let stderr = "ffmpeg version 6.1 Copyright (c) 2000-2023 the FFmpeg developers\n\
            built with gcc 13 (Debian 13.2.0-7)\n\
            Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':\n\
              Metadata:\n\
                major_brand     : isom\n\
                minor_version   : 512\n\
              Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s\n\
              Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), \
            yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 25 fps, 25 tbr, 12800 tbn (default)\n\
              Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 128 kb/s (default)\n\
            At least one output file must be specified\n";
        let duration = parse_duration_secs(stderr).expect("duration line parses");
        assert!((duration - 83.45).abs() < 1e-9, "got {duration}");

        assert_eq!(parse_duration_secs("  Duration: 00:00:00.00, start: 0.0\n"), Some(0.0));
        assert_eq!(
            parse_duration_secs("Duration: 02:00:00.50, start: 0.000000\n"),
            Some(7200.5)
        );
        // No trailing comma / end of string still parses.
        assert_eq!(parse_duration_secs("Duration: 00:00:10.00"), Some(10.0));
    }

    #[test]
    fn parse_duration_rejects_missing_and_malformed() {
        assert_eq!(parse_duration_secs(""), None);
        assert_eq!(parse_duration_secs("no duration here\n"), None);
        assert_eq!(parse_duration_secs("Duration: N/A, start: 0.0\n"), None);
        assert_eq!(parse_duration_secs("Duration: abc, start: 0.0\n"), None);
        assert_eq!(parse_duration_secs("Duration: 00:99x:10.00\n"), None);
        assert_eq!(parse_duration_secs("Duration: -01:00:00.00\n"), None);
    }

    #[test]
    fn editor_core_probe_maps_duration_onto_media_item() {
        // Synthetic editor-core return value: MediaProbe is Default +
        // pub fields, so no filesystem/probe thread is involved.
        let mut probe = MediaProbe::default();
        probe.duration = Some(12.5);
        // Width has no pooled field today: mapping ignores it.
        probe.width = Some(1920);
        assert_eq!(duration_from_probe(&probe), Some(12.5));

        let mut item = MediaItem::new("/media/clip.mp4");
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.duration_sec, Some(12.5));
        // Every other pooled field is untouched by probe mapping.
        assert_eq!(item.kind, MediaKind::Video);
        assert_eq!(item.name, "clip.mp4");
        assert_eq!(item.path, PathBuf::from("/media/clip.mp4"));
    }

    #[test]
    fn editor_core_probe_without_usable_duration_leaves_item_unchanged() {
        for duration in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let mut probe = MediaProbe::default();
            probe.duration = duration;
            assert_eq!(duration_from_probe(&probe), None);
            let mut item = MediaItem::new("/media/clip.mp4");
            apply_media_probe(&mut item, &probe);
            assert_eq!(
                item.duration_sec, None,
                "duration {duration:?} must not map onto the item"
            );
        }
        // An existing duration is likewise preserved on a failed probe
        // (fallback stub behavior: probe failure never clears it).
        let mut item = MediaItem::new("/media/clip.mp4");
        item.duration_sec = Some(3.0);
        apply_media_probe(&mut item, &MediaProbe::default());
        assert_eq!(item.duration_sec, Some(3.0));
    }

    #[test]
    fn probe_duration_from_stderr_uses_editor_core_parser() {
        let stderr = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':\n\
              Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s\n\
              Stream #0:0(und): Video: h264 (High), yuv420p(progressive), \
            1920x1080 [SAR 1:1 DAR 16:9], 25 fps\n";
        let duration =
            probe_duration_from_stderr(stderr).expect("editor-core duration parses");
        assert!((duration - 83.45).abs() < 1e-9, "got {duration}");

        // Fallback path (mirrors pool_probe_with_bogus_program_reports_failure,
        // but synchronous and thread-free): empty/garbage stderr and a
        // bogus program against a nonexistent path all yield None --
        // the pre-wiring stub result -- never a panic.
        assert_eq!(probe_duration_from_stderr(""), None);
        assert_eq!(probe_duration_from_stderr("no duration here\n"), None);
        assert_eq!(
            probe_duration_with_program(
                "definitely-missing-probe-xyz",
                Path::new("/nonexistent/clip.mp4"),
            ),
            None
        );
    }

    #[test]
    fn media_id_is_deterministic_and_normalizes_separators() {
        let a = media_id_for_path(Path::new("/media/clip.mp4"));
        let b = media_id_for_path(Path::new("/media/clip.mp4"));
        let c = media_id_for_path(Path::new("/media/other.mp4"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        // Backslash separators hash the same as forward slashes.
        assert_eq!(
            media_id_for_path(Path::new("media\\clip.mp4")),
            media_id_for_path(Path::new("media/clip.mp4"))
        );
        // Trailing separator does not change identity.
        assert_eq!(
            media_id_for_path(Path::new("/media/clip.mp4/")),
            a
        );
    }

    #[test]
    fn media_item_new_derives_fields_from_path() {
        let item = MediaItem::new("/media/My Clip.MP4");
        assert_eq!(item.id, media_id_for_path(Path::new("/media/My Clip.MP4")));
        assert_eq!(item.path, PathBuf::from("/media/My Clip.MP4"));
        assert_eq!(item.proxy_path, None);
        assert_eq!(item.name, "My Clip.MP4");
        assert_eq!(item.kind, MediaKind::Video);
        assert_eq!(item.duration_sec, None);
        assert!(item.thumb.is_none());
    }

    #[test]
    fn effective_source_path_prefers_proxy_only_when_requested_and_present() {
        // No proxy: both modes fall back to the original path.
        let item = MediaItem::new("/media/clip.mp4");
        assert_eq!(item.proxy_path, None);
        assert_eq!(effective_source_path(&item, false), Path::new("/media/clip.mp4"));
        assert_eq!(effective_source_path(&item, true), Path::new("/media/clip.mp4"));

        // Proxy present: used only when `use_proxy` is set.
        let mut item = MediaItem::new("/media/clip.mp4");
        item.proxy_path = Some(PathBuf::from("/media/proxies/clip.proxy.mp4"));
        assert_eq!(effective_source_path(&item, false), Path::new("/media/clip.mp4"));
        assert_eq!(
            effective_source_path(&item, true),
            Path::new("/media/proxies/clip.proxy.mp4")
        );
        // The returned path borrows from the item (no copy/allocation).
        assert!(std::ptr::eq(
            effective_source_path(&item, true),
            item.proxy_path.as_deref().expect("proxy present")
        ));
        assert!(std::ptr::eq(effective_source_path(&item, false), item.path.as_path()));
    }

    #[test]
    fn media_item_proxy_path_clone_and_partial_eq() {
        let mut item = MediaItem::new("/media/clip.mp4");
        assert_eq!(item.clone(), item);

        item.proxy_path = Some(PathBuf::from("/media/proxies/clip.proxy.mp4"));
        let cloned = item.clone();
        assert_eq!(cloned, item);
        assert_eq!(
            cloned.proxy_path,
            Some(PathBuf::from("/media/proxies/clip.proxy.mp4"))
        );

        // A differing proxy path breaks equality even when every other
        // field matches.
        let other = MediaItem::new("/media/clip.mp4");
        assert_ne!(other, item);
        assert_ne!(format!("{:?}", item), format!("{:?}", other));
    }

    #[test]
    fn pool_import_dedupes_and_looks_up() {
        let mut pool = MediaPool::new();
        assert!(pool.is_empty());
        let added = pool.add_paths([
            PathBuf::from("/media/a.mp4"),
            PathBuf::from("/media/b.mp3"),
            PathBuf::from("/media/a.mp4"),
        ]);
        assert_eq!(added.len(), 2);
        assert_eq!(pool.len(), 2);
        // Re-adding an existing path returns its id, adds nothing.
        assert_eq!(pool.add_path("/media/a.mp4"), added[0]);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.get(added[1]).map(|item| item.name.as_str()), Some("b.mp3"));
        assert_eq!(pool.get(added[1]).map(|item| item.kind), Some(MediaKind::Audio));
        assert_eq!(pool.get(MediaId(0)), None);
        assert!(pool.remove(added[0]));
        assert!(!pool.remove(added[0]));
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn pool_import_via_dialog_uses_injected_picker() {
        let mut pool = MediaPool::new();
        let mut picker = || vec![PathBuf::from("/media/x.png"), PathBuf::from("/media/y.wav")];
        let added = pool.import_via_dialog(&mut picker);
        assert_eq!(added.len(), 2);
        assert_eq!(pool.items()[0].kind, MediaKind::Image);
        assert_eq!(pool.items()[1].kind, MediaKind::Audio);
        // The stub picker imports nothing.
        let mut pool = MediaPool::new();
        let mut stub = pick_files_stub as fn() -> Vec<PathBuf>;
        assert!(pool.import_via_dialog(&mut stub).is_empty());
        assert!(pool.is_empty());
    }

    #[test]
    fn pool_poll_applies_probe_results() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        let (tx, rx) = channel::<ProbeResult>();
        pool.probe_rx = Some(rx);
        pool.probe_pending.insert(id);
        tx.send(ProbeResult {
            id,
            path: PathBuf::from("/media/clip.mp4"),
            duration_sec: Some(12.5),
        })
        .expect("send probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        assert_eq!(pool.get(id).and_then(|item| item.duration_sec), Some(12.5));
        assert_eq!(pool.probe_pending_count(), 0);
        assert!(pool.probe_done.contains(&id));
        // A second poll is a no-op.
        assert_eq!(pool.poll_probe_results(), 0);
        // A result for an unknown id (e.g. a removed item) is consumed
        // but changes nothing.
        tx.send(ProbeResult {
            id: MediaId(999),
            path: PathBuf::from("/media/gone.mp4"),
            duration_sec: Some(1.0),
        })
        .expect("send unknown-id result");
        assert_eq!(pool.poll_probe_results(), 1);
        assert_eq!(pool.get(id).and_then(|item| item.duration_sec), Some(12.5));
    }

    #[test]
    fn pool_probe_with_bogus_program_reports_failure() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        let started = pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]);
        assert_eq!(started, 1);
        assert_eq!(pool.probe_pending_count(), 1);
        // A second request does not double-spawn while pending.
        assert_eq!(
            pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]),
            0
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while pool.probe_pending_count() > 0 && Instant::now() < deadline {
            pool.poll_probe_results();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(pool.probe_pending_count(), 0, "probe thread never reported");
        assert!(pool.probe_done.contains(&id));
        assert_eq!(pool.get(id).and_then(|item| item.duration_sec), None);
        // Images are never probed.
        pool.add_path("/media/photo.png");
        assert_eq!(
            pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]),
            0
        );
    }

    #[test]
    fn format_duration_cases() {
        assert_eq!(format_duration(0.0), "00:00.00");
        assert_eq!(format_duration(83.45), "01:23.45");
        assert_eq!(format_duration(3723.5), "1:02:03.50");
        assert_eq!(format_duration(59.999), "01:00.00");
        assert_eq!(format_duration(-1.0), "--:--");
        assert_eq!(format_duration(f64::NAN), "--:--");
        assert_eq!(format_duration(f64::INFINITY), "--:--");
    }

    fn pooled_item(path: &str, duration_sec: Option<f64>) -> MediaItem {
        let mut item = MediaItem::new(path);
        item.duration_sec = duration_sec;
        item
    }

    #[test]
    fn media_item_to_timeline_clip_converts_fields_and_colour_by_kind() {
        let video = pooled_item("/media/clip.mp4", Some(12.5));
        let clip = media_item_to_timeline_clip(&video, 2, 3.5);
        assert_eq!(clip.track, 2);
        assert_eq!(clip.start_sec, 3.5);
        assert_eq!(clip.duration_sec, 12.5);
        assert_eq!(clip.end_sec(), 16.0);
        assert_eq!(clip.label, "clip.mp4");
        assert_eq!(clip.color, VIDEO_CLIP_COLOR);
        assert_eq!(timeline_color_for_kind(MediaKind::Video), VIDEO_CLIP_COLOR);

        let audio = pooled_item("/media/song.mp3", Some(4.25));
        let clip = media_item_to_timeline_clip(&audio, 1, 0.0);
        assert_eq!(clip.track, 1);
        assert_eq!(clip.duration_sec, 4.25);
        assert_eq!(clip.label, "song.mp3");
        assert_eq!(clip.color, AUDIO_CLIP_COLOR);
        assert_eq!(timeline_color_for_kind(MediaKind::Audio), AUDIO_CLIP_COLOR);

        let image = pooled_item("/media/photo.png", Some(2.0));
        let clip = media_item_to_timeline_clip(&image, 0, 1.0);
        assert_eq!(clip.label, "photo.png");
        assert_eq!(clip.color, IMAGE_CLIP_COLOR);
        assert_eq!(timeline_color_for_kind(MediaKind::Image), IMAGE_CLIP_COLOR);

        let unknown = pooled_item("/media/notes.txt", Some(1.0));
        let clip = media_item_to_timeline_clip(&unknown, 0, 0.0);
        assert_eq!(clip.label, "notes.txt");
        assert_eq!(clip.color, UNKNOWN_CLIP_COLOR);
        assert_eq!(
            timeline_color_for_kind(MediaKind::Unknown),
            UNKNOWN_CLIP_COLOR
        );

        // The colours actually read as blue/green/purple/gray.
        assert!(VIDEO_CLIP_COLOR.b() > VIDEO_CLIP_COLOR.r());
        assert!(AUDIO_CLIP_COLOR.g() > AUDIO_CLIP_COLOR.r());
        assert!(IMAGE_CLIP_COLOR.b() > IMAGE_CLIP_COLOR.g());
        assert_eq!(UNKNOWN_CLIP_COLOR.r(), UNKNOWN_CLIP_COLOR.g());
        assert_eq!(UNKNOWN_CLIP_COLOR.g(), UNKNOWN_CLIP_COLOR.b());
    }

    #[test]
    fn media_item_to_timeline_clip_unknown_duration_defaults_to_five_seconds() {
        let item = pooled_item("/media/unprobed.mp4", None);
        let clip = media_item_to_timeline_clip(&item, 0, 2.0);
        assert_eq!(clip.duration_sec, 5.0);
        assert_eq!(clip.duration_sec, DEFAULT_MEDIA_CLIP_DURATION_SEC as f32);
        assert_eq!(clip.end_sec(), 7.0);
        // A known duration is used as-is (not replaced by the default).
        let item = pooled_item("/media/unprobed.mp4", Some(0.5));
        assert_eq!(media_item_to_timeline_clip(&item, 0, 0.0).duration_sec, 0.5);
    }

    #[test]
    fn add_media_to_timeline_appends_after_existing_clip_on_same_track() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        if let Some(item) = pool.items.iter_mut().find(|item| item.id == id) {
            item.duration_sec = Some(2.5);
        }
        let mut clips = vec![
            // Track 1 ends at max(4.0, 6.0) = 6.0.
            timeline::TimelineClip::new(1, 0.0, 4.0, "first", VIDEO_CLIP_COLOR),
            timeline::TimelineClip::new(1, 2.0, 4.0, "second", VIDEO_CLIP_COLOR),
            // A longer clip on another track must not affect track 1.
            timeline::TimelineClip::new(0, 0.0, 10.0, "other", AUDIO_CLIP_COLOR),
        ];
        assert!(add_media_to_timeline(&pool, &mut clips, id, 1));
        assert_eq!(clips.len(), 4);
        let appended = clips.last().expect("appended clip");
        assert_eq!(appended.track, 1);
        assert_eq!(appended.start_sec, 6.0);
        assert_eq!(appended.duration_sec, 2.5);
        assert_eq!(appended.end_sec(), 8.5);
        assert_eq!(appended.label, "clip.mp4");
        assert_eq!(appended.color, VIDEO_CLIP_COLOR);

        // An empty track starts at 0.0; a second add now lands after
        // the clip just appended on track 1.
        assert!(add_media_to_timeline(&pool, &mut clips, id, 3));
        assert_eq!(clips.last().expect("appended clip").start_sec, 0.0);
        assert!(add_media_to_timeline(&pool, &mut clips, id, 1));
        assert_eq!(clips.last().expect("appended clip").start_sec, 8.5);

        // Unknown id: returns false and leaves the clips unchanged.
        let before = clips.clone();
        assert!(!add_media_to_timeline(&pool, &mut clips, MediaId(999), 1));
        assert_eq!(clips, before);
    }

    #[test]
    fn supported_media_path_filter_by_extension() {
        assert!(is_supported_media_path(Path::new("/media/clip.mp4")));
        assert!(is_supported_media_path(Path::new("/media/CLIP.MKV")));
        assert!(is_supported_media_path(Path::new("song.FlaC")));
        assert!(is_supported_media_path(Path::new("/media/photo.JPEG")));
        assert!(!is_supported_media_path(Path::new("/media/notes.txt")));
        assert!(!is_supported_media_path(Path::new("/media/archive.tar.gz")));
        assert!(!is_supported_media_path(Path::new("/media/noext")));
        assert!(!is_supported_media_path(Path::new("")));
        assert!(!is_supported_media_path(Path::new("/media/folder")));
    }

    #[test]
    fn supported_media_paths_filters_and_dedupes_in_order() {
        let kept = supported_media_paths([
            PathBuf::from("/media/a.mp4"),
            PathBuf::from("/media/notes.txt"),
            PathBuf::from("/media/b.PNG"),
            PathBuf::from("/media/a.mp4"),
            PathBuf::from("/media/c.mp3"),
        ]);
        assert_eq!(
            kept,
            vec![
                PathBuf::from("/media/a.mp4"),
                PathBuf::from("/media/b.PNG"),
                PathBuf::from("/media/c.mp3"),
            ]
        );
        assert!(supported_media_paths(Vec::<PathBuf>::new()).is_empty());
        assert!(supported_media_paths([PathBuf::from("/media/x.txt")]).is_empty());
    }

    fn dropped_file(path: Option<&str>) -> egui::DroppedFile {
        egui::DroppedFile {
            path: path.map(PathBuf::from),
            ..Default::default()
        }
    }

    #[test]
    fn dropped_paths_extracts_supported_paths_only() {
        // Synthetic egui 0.29 drops: native entries carry `path`; a
        // pathless entry (web-style name/bytes drop) is skipped.
        let dropped = vec![
            dropped_file(Some("/media/clip.mp4")),
            dropped_file(Some("/media/notes.txt")),
            dropped_file(Some("/media/song.mp3")),
            dropped_file(None),
            dropped_file(Some("/media/clip.mp4")),
            dropped_file(Some("/media/photo.png")),
        ];
        assert_eq!(
            dropped_paths(&dropped),
            vec![
                PathBuf::from("/media/clip.mp4"),
                PathBuf::from("/media/song.mp3"),
                PathBuf::from("/media/photo.png"),
            ]
        );
        assert!(dropped_paths(&[]).is_empty());
    }

    #[test]
    fn pool_add_dropped_files_imports_supported_new_items_only() {
        // Images only, so no duration probes spawn in this test.
        let mut pool = MediaPool::new();
        let dropped = vec![
            dropped_file(Some("/media/photo.png")),
            dropped_file(Some("/media/notes.txt")),
            dropped_file(None),
            dropped_file(Some("/media/pic.jpg")),
            dropped_file(Some("/media/photo.png")),
        ];
        let added = pool.add_dropped_files(&dropped);
        assert_eq!(added.len(), 2);
        assert_eq!(pool.len(), 2);
        assert_eq!(
            pool.get(added[0]).map(|item| item.name.as_str()),
            Some("photo.png")
        );
        assert_eq!(
            pool.get(added[1]).map(|item| item.kind),
            Some(MediaKind::Image)
        );
        // Dropping again imports nothing new (pool dedupe).
        assert!(pool.add_dropped_files(&dropped).is_empty());
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn pool_rename_item_trims_and_never_touches_path_or_id() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        assert!(pool.rename_item(id, "  Premiere Cut.mp4  "));
        let item = pool.get(id).expect("renamed item still pooled under its id");
        assert_eq!(item.name, "Premiere Cut.mp4");
        // Identity is path-derived: path and id are untouched.
        assert_eq!(item.id, id);
        assert_eq!(item.id, media_id_for_path(Path::new("/media/clip.mp4")));
        assert_eq!(item.path, PathBuf::from("/media/clip.mp4"));
        // The timeline clip label follows the display name.
        assert_eq!(
            media_item_to_timeline_clip(item, 0, 0.0).label,
            "Premiere Cut.mp4"
        );
    }

    #[test]
    fn pool_rename_item_rejects_empty_and_unknown() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        for empty in ["", "   ", "\t\n"] {
            assert!(!pool.rename_item(id, empty));
            assert_eq!(
                pool.get(id).map(|item| item.name.as_str()),
                Some("clip.mp4")
            );
        }
        assert!(!pool.rename_item(MediaId(999), "anything.mp4"));
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn pool_remove_items_counts_and_clears_probe_state() {
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.mp4");
        let b = pool.add_path("/media/b.mp3");
        let c = pool.add_path("/media/c.png");
        // Pretend probes are in flight / reported for all three.
        pool.probe_pending.insert(a);
        pool.probe_pending.insert(b);
        pool.probe_done.insert(b);
        pool.probe_done.insert(c);

        // Duplicates and unknown ids do not inflate the count.
        assert_eq!(pool.remove_items(&[a, b, a, MediaId(999)]), 2);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.get(a), None);
        assert_eq!(pool.get(b), None);
        assert!(pool.get(c).is_some());
        // Probe bookkeeping for removed ids is gone; c's is untouched.
        assert_eq!(pool.probe_pending_count(), 0);
        assert!(!pool.probe_pending.contains(&a));
        assert!(!pool.probe_done.contains(&b));
        assert!(pool.probe_done.contains(&c));

        // Empty and already-removed id lists are no-ops.
        assert_eq!(pool.remove_items(&[]), 0);
        assert_eq!(pool.remove_items(&[a]), 0);
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn pool_sorted_items_by_name_case_insensitive_and_non_mutating() {
        let mut pool = MediaPool::new();
        pool.add_paths([
            PathBuf::from("/media/banana.mp4"),
            PathBuf::from("/media/Apple.mp4"),
            PathBuf::from("/media/cherry.mp4"),
        ]);
        let sorted = pool.sorted_items(PoolSort::Name);
        let names: Vec<&str> = sorted
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(names, vec!["Apple.mp4", "banana.mp4", "cherry.mp4"]);
        // Sorting is a view: pool order is still insertion order.
        let insertion: Vec<&str> = pool
            .items()
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(insertion, vec!["banana.mp4", "Apple.mp4", "cherry.mp4"]);
        assert!(MediaPool::new().sorted_items(PoolSort::Name).is_empty());
    }

    #[test]
    fn pool_sorted_items_time_added_is_insertion_order() {
        let mut pool = MediaPool::new();
        let added = pool.add_paths([
            PathBuf::from("/media/z-first.mp4"),
            PathBuf::from("/media/a-second.mp4"),
            PathBuf::from("/media/m-third.mp4"),
        ]);
        // Renaming or re-adding does not move an item.
        assert!(pool.rename_item(added[0], "renamed.mp4"));
        pool.add_path("/media/z-first.mp4");
        let ids: Vec<MediaId> = pool
            .sorted_items(PoolSort::TimeAdded)
            .iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(ids, added);
        assert_eq!(
            pool.sorted_items(PoolSort::TimeAdded)[0].name.as_str(),
            "renamed.mp4"
        );
    }

    #[test]
    fn pool_sorted_items_by_duration_puts_unknown_last() {
        let mut pool = MediaPool::new();
        let d30 = pool.add_path("/media/d30.mp4");
        let z_none = pool.add_path("/media/z-none.mp4");
        let d10 = pool.add_path("/media/d10.mp4");
        let a_none = pool.add_path("/media/a-none.mp4");
        let d20 = pool.add_path("/media/d20.mp4");
        for (id, duration) in [(d30, 30.0), (d10, 10.0), (d20, 20.0)] {
            if let Some(item) = pool.items.iter_mut().find(|item| item.id == id) {
                item.duration_sec = Some(duration);
            }
        }
        let ids: Vec<MediaId> = pool
            .sorted_items(PoolSort::Duration)
            .iter()
            .map(|item| item.id)
            .collect();
        // Known durations ascending; `None` durations last, name-tiebroken.
        assert_eq!(ids, vec![d10, d20, d30, a_none, z_none]);
    }

    #[test]
    fn media_item_tags_sanitize_add_remove() {
        // New items start untagged.
        let item = MediaItem::new("/media/clip.mp4");
        assert!(item.tags.is_empty());
        assert!(!item.has_tag("b-roll"));

        assert_eq!(
            sanitize_tags([" a ", "A", "", "b"]),
            vec!["a".to_string(), "b".to_string()]
        );

        // Builder sanitizes: trim, drop empties, dedupe
        // case-insensitively keeping the first casing.
        let mut item = MediaItem::new("/media/clip.mp4")
            .with_tags(["  B-roll ", "", "b-roll", "keep", " KEEP "]);
        assert_eq!(item.tags, vec!["B-roll".to_string(), "keep".to_string()]);
        assert!(item.has_tag(" b-roll "));
        assert!(item.has_tag("KEEP"));

        // add_tag: new -> true; duplicate (any case) / empty -> false.
        assert!(item.add_tag("  Title "));
        assert_eq!(item.tags.last().map(|tag| tag.as_str()), Some("Title"));
        assert!(!item.add_tag("title"));
        assert!(!item.add_tag("   "));
        assert_eq!(item.tags.len(), 3);

        // remove_tag is trimmed and case-insensitive.
        assert!(item.remove_tag(" B-ROLL"));
        assert_eq!(item.tags, vec!["keep".to_string(), "Title".to_string()]);
        assert!(!item.remove_tag("b-roll"));
        assert!(!item.remove_tag(""));

        // Tags participate in equality; cloning keeps them equal.
        let cloned = item.clone();
        assert_eq!(cloned, item);
        let untagged = MediaItem::new("/media/clip.mp4");
        assert_ne!(untagged, item);
    }

    #[test]
    fn pool_retag_and_tag_ops() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        assert!(pool.retag_item(
            id,
            &["  Fav ".to_string(), "fav".to_string(), "".to_string()],
        ));
        assert_eq!(
            pool.get(id).map(|item| item.tags.clone()),
            Some(vec!["Fav".to_string()])
        );
        assert!(pool.add_tag(id, "b-roll"));
        assert!(!pool.add_tag(id, "B-Roll"));
        assert!(pool.remove_tag(id, "FAV"));
        assert_eq!(
            pool.get(id).map(|item| item.tags.clone()),
            Some(vec!["b-roll".to_string()])
        );
        // Unknown id: all three ops fail.
        assert!(!pool.retag_item(MediaId(999), &["x".to_string()]));
        assert!(!pool.add_tag(MediaId(999), "x"));
        assert!(!pool.remove_tag(MediaId(999), "x"));
    }
}
