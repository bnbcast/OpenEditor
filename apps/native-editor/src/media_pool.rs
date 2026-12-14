//! Media pool panel (T511): import list, duration probing, and
//! add-to-timeline actions for the native editor.
//!
//! [`MediaPool`] is runtime UI state, not project JSON: its [`MediaItem`]
//! is a panel-local type (distinct from the serialized `model::MediaItem`)
//! holding a local path, classified [`MediaKind`], probed
//! duration/dimensions/stream flags, and a thumbnail handle that stays
//! `None` (no producer wires a thumbnail sidecar into it yet; see
//! [`thumbnail_cache_path_for_media`]) -- the panel paints that texture
//! when it is `Some` (T1975), but the generation/upload pump that would
//! fill it is an app-shell follow-up, so it stays `None` until then.
//! The MIGRATION 3.7.2 thumbnail
//! cache backend (see [`thumbnail_cache_path`],
//! [`MediaPool::thumbnail_path_for`] and
//! [`MediaPool::pool_thumbnail_requests`]) is path/freshness logic
//! only: which cache directory to use, generating a thumbnail into
//! it, and uploading it as an egui texture are follow-ups for the
//! app shell.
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
//! Probe results come from a background thread per item. For each
//! probe program in order (see [`duration_probe_programs`]) the
//! thread first tries the ffprobe JSON leg when the program is
//! ffprobe-named or is an ffmpeg-like path with a sibling ffprobe
//! (`editor_core::probe::sibling_ffprobe_path`, gated on that
//! sibling being a file), spawning
//! `editor_core::probe::run_ffprobe_json_with_timeout` with
//! [`FFPROBE_TIMEOUT`]; on any JSON-leg failure it falls through to the
//! existing stderr leg with the same program (`ffmpeg`/`ffprobe -i
//! <path>`, parsed by `editor-core`'s
//! `editor_core::probe::parse_ffmpeg_probe` via
//! [`probe_from_stderr`]). The whole `MediaProbe` is retained
//! through the probe channel ([`ProbeResult::probe`]), then mapped
//! onto the item by [`apply_media_probe`] (duration, dimensions,
//! stream flags, pixel/sample aspect ratio, frame rate, video codec,
//! colour tags, and loudness when the probe carries it). On a
//! successful background probe the worker also measures loudness
//! onto that probe before sending it (see [`attach_loudness`],
//! T1970: a duration-scaled `measure_loudnorm_timed` pass on the
//! resolved ffmpeg program, plain semantics -- a loudness failure
//! leaves `loudness` as `None` and never fails the probe).
//! editor-core
//! owns the JSON spawn runner (T1448) and both parsers; spawning the
//! stderr-leg program stays here
//! ([`probe_with_program`] / [`probe_with_program_timed`]), and the
//! pre-wiring local parser
//! ([`parse_duration_secs`]) remains as the fallback when the
//! stderr parser yields no duration. The synchronous blocking
//! helpers ([`probe_with_program`], [`probe_blocking`]) remain
//! stderr-only and unbounded (no loudness leg); only the
//! background thread is ffprobe-JSON-first and loudness-measuring
//! (its loudness pass is bounded by the duration-scaled budget in
//! [`attach_loudness`]).
//! Both production background legs are bounded: the ffprobe JSON
//! leg by [`FFPROBE_TIMEOUT`] (the timed runner kills the child on
//! expiry; its timeout error classifies as `NoSignal` -- the
//! program ran -- see `classify_ffprobe_json_error`), and the
//! stderr leg by [`STDERR_PROBE_TIMEOUT`] via
//! [`probe_with_program_timed`] (parity with [`FFPROBE_TIMEOUT`];
//! a timed-out stderr program yields `NoSignal` carrying
//! `"probe timed out after …: …"` directly, with no classify
//! step). A failed probe leaves the probed fields at `None` and
//! records why in [`MediaItem::probe_error`]
//! (never panics, never blocks the UI; see [`probe_status_label`]).
//!
//! Async work carries a generation (see [`next_generation`] /
//! [`GenerationToken`]): probes capture the pool's current generation
//! when requested ([`MediaPool::request_probes`]) and
//! [`MediaPool::poll_probe_results`] drops results from an older
//! generation (after [`MediaPool::advance_generation`] or
//! [`MediaPool::clear`] -- e.g. a welcome/media switch -- while the
//! probe was in flight), instead of applying them to a replacement
//! item that merely shares the same path-derived [`MediaId`]. The
//! synchronous [`generate_thumbnail_sidecar`] has a
//! [`generate_thumbnail_sidecar_with_generation`] fail-fast variant;
//! thumbnail application in the app shell must likewise re-check the
//! captured token before using a result.

use crate::timeline;
use editor_core::audio_probe::LoudnormStats;
use editor_core::probe::MediaProbe;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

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

/// Whether `path` looks like a URL (or otherwise non-local-location)
/// instead of a local filesystem path (T850/F1).
///
/// Case-insensitive prefixes: `http://`, `https://`, `ftp://`,
/// `ftps://`, `file://`, `rtmp://`, `rtmps://`, and `data:`, plus a
/// leading `//` (protocol-relative, `//host/...` style). Leading
/// whitespace is ignored for the check. A crafted project file can
/// otherwise smuggle e.g. `https://attacker.example/clip.mp4` into a
/// media path, where ffmpeg would fetch it on probe/preview/export.
///
/// Deliberate decisions:
/// - A leading `//` IS rejected as URL-like, even though POSIX also
///   allows it as a local path prefix: in a project-supplied string
///   `//host/file` reads protocol-relative, and ffmpeg would treat
///   it as a network location.
/// - A leading `\\` (Windows UNC, `\\server\share\file`) is NOT
///   rejected: it is a local-file path that the OS resolves (SMB),
///   and ffmpeg's `file` protocol handles it through the OS. The
///   `-protocol_whitelist file,...` on every spawn still permits it
///   at the OS level -- the guard targets URL protocols, not a UNC
///   share the user explicitly picked. Plain drive paths (`C:\...`,
///   `C:/...`) are likewise local and pass.
///
/// Pure: inspects the string only, touches no filesystem.
pub fn is_url_like_path(path: &str) -> bool {
    let trimmed = path.trim_start();
    // Windows UNC (`\\server\share`): local file via the OS, keep.
    if trimmed.starts_with(r"\\") {
        return false;
    }
    // Protocol-relative / host-style leading `//`: reject (see docs).
    if trimmed.starts_with("//") {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "http://", "https://", "ftp://", "ftps://", "file://", "rtmp://", "rtmps://", "data:",
    ];
    PREFIXES.iter().any(|prefix| {
        trimmed
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

/// Classify a path by its extension; see [`classify_extension`]. A path
/// with no (or a non-UTF-8) extension is [`MediaKind::Unknown`].
///
/// URL-like paths (see [`is_url_like_path`]) are always
/// [`MediaKind::Unknown`] regardless of extension, so a crafted
/// project path such as `https://attacker.example/clip.mp4` never
/// classifies as importable/probeable media (T850/F1); local paths
/// (`C:\...`, relative, with spaces, UNC `\\server\share\...`) are
/// classified by extension exactly as before.
pub fn classify_path(path: &Path) -> MediaKind {
    if is_url_like_path(&path.to_string_lossy()) {
        return MediaKind::Unknown;
    }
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
/// included) are rejected. URL-like paths are rejected too (T850/F1),
/// inherited through `classify_path`'s [`is_url_like_path`] guard.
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

/// Drag-and-drop payload for dragging a pool item onto the timeline
/// canvas (T2439, Parity R5): set on the row/cell response via egui
/// 0.29's `Response::dnd_set_drag_payload` when that widget's drag
/// starts, and read by the timeline widget via
/// `egui::DragAndDrop::payload` / `take_payload` to paint the drop
/// ghost and report `timeline::TimelineOutcome::dropped_pool_item`.
/// `duration_sec` is only the ghost width hint (the probed duration,
/// or [`DEFAULT_MEDIA_CLIP_DURATION_SEC`] when unknown); the app
/// re-derives the real duration from the pool item on drop, exactly
/// as `add_pool_item` does. `MediaId` is `Copy` and the payload is
/// `Send + Sync + 'static`, satisfying egui's
/// `Payload: Any + Send + Sync` bound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolDragPayload {
    /// Pooled item being dragged.
    pub media_id: MediaId,
    /// Ghost-width hint in seconds (sanitized by the consumer).
    pub duration_sec: f32,
}

impl PoolDragPayload {
    /// Payload for dragging `item`: its probed duration when finite
    /// and positive (and representable as `f32`), else
    /// [`DEFAULT_MEDIA_CLIP_DURATION_SEC`]. Pure.
    pub fn for_item(item: &MediaItem) -> Self {
        let duration_sec = item
            .duration_sec
            .filter(|d| d.is_finite() && *d > 0.0 && *d <= f64::from(f32::MAX))
            .map(|d| d as f32)
            .unwrap_or(DEFAULT_MEDIA_CLIP_DURATION_SEC as f32);
        Self {
            media_id: item.id,
            duration_sec,
        }
    }
}

// ---------------------------------------------------------------------------
// Async work generation (generation-cancel for probe/thumbnail work)
// ---------------------------------------------------------------------------

/// Next generation value after `current`: `current.wrapping_add(1)`,
/// except that `0` is skipped -- `next_generation(0) == 1` and
/// `next_generation(u64::MAX) == 1` -- so the values increase strictly
/// (monotonic) through every value except the single wrap, and no
/// generation is ever `0`. `0` is reserved as the initial /
/// ungenerationed generation (`GenerationToken::default()`, a fresh
/// [`MediaPool`]) and is never re-issued after a wrap, so a post-wrap
/// generation can never collide with the pre-first-advance one. Pure.
///
/// This mirrors the `wrapping_add(1)` scan counter in
/// `crate::welcome` (`scan_generation`), with the skip-`0` guard added
/// so the reserved initial value stays unambiguous.
pub fn next_generation(current: u64) -> u64 {
    let next = current.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

/// Capture of one [`MediaPool`] work generation, taken when async
/// work (a background probe, or a thumbnail grab issued by the app
/// shell) is requested and re-checked when its result lands: a token
/// whose value no longer equals the pool's current generation is
/// *stale* (the pool was switched/cleared meanwhile -- see
/// [`MediaPool::advance_generation`] / [`MediaPool::clear`]) and its
/// result must be dropped instead of applied to whatever item
/// happens to carry the same id now. `Copy`: capture it freely at
/// request time. The default token (value `0`) is a fresh pool's
/// generation; [`next_generation`] never re-issues `0` after the
/// first advance, so `0` unambiguously means "before any switch".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct GenerationToken {
    value: u64,
}

impl GenerationToken {
    /// Wrap a raw generation value (e.g. [`MediaPool::work_generation`]
    /// at request time). Used as-is: `0` is the initial generation.
    pub const fn new(value: u64) -> Self {
        Self { value }
    }

    /// The raw generation value this token captured.
    pub const fn value(self) -> u64 {
        self.value
    }

    /// Whether this token still matches `current` (typically
    /// [`MediaPool::work_generation`]): `false` once the generation
    /// has advanced past the capture (`next_generation` never returns
    /// to a previous value, short of a full `u64` wrap cycle).
    pub fn matches(self, current: u64) -> bool {
        self.value == current
    }
}

// ---------------------------------------------------------------------------
// Media item
// ---------------------------------------------------------------------------

/// One file in the media pool. `thumb` is an `egui::TextureHandle` slot
/// reserved for a later thumbnail pass; it is always `None` for now (no
/// producer fills it -- generation/upload is an app-shell follow-up), and
/// the panel paints the texture when it is `Some` (T1975: fitted into the
/// grid thumb box, or as a small 32px-wide image in list rows) and shows
/// a fixed-size muted placeholder box when it is `None` (T2231: the
/// slot is always allocated, so rows do not shift when a thumbnail
/// lands). The
/// on-disk thumbnail sidecar convention and its (playerless) generator
/// live alongside this type; see [`thumbnail_cache_path_for_media`] --
/// generating a sidecar does not fill this slot, which needs an
/// `egui::Context` texture upload by the app shell.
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
    /// Reason the most recent probe failed (e.g. `"could not run
    /// ffprobe: …"` when the program could not be spawned, or `"no
    /// probe data from ffmpeg"` when it ran but its output carried no
    /// usable signal; see `spawn_probe_thread`); `None` for a newly
    /// imported item and after a successful probe (cleared by
    /// [`apply_media_probe`]). Set by
    /// [`MediaPool::poll_probe_results`] on failure. The panel row
    /// shows only the short [`probe_status_label`] text; this field
    /// carries the detail.
    pub probe_error: Option<String>,
    /// Probed frame width in pixels; `None` until probing finishes, for
    /// media without a video stream, or when the probe reports a zero
    /// (or unrepresentably large) dimension (see [`apply_media_probe`]).
    pub width: Option<u32>,
    /// Probed frame height in pixels; same `None` cases as [`Self::width`].
    pub height: Option<u32>,
    /// Whether the probed media carries a video stream; `None` until
    /// probing finishes (distinguishing "unknown" from probed-false).
    pub has_video: Option<bool>,
    /// Whether the probed media carries an audio stream; `None` until
    /// probing finishes (distinguishing "unknown" from probed-false).
    pub has_audio: Option<bool>,
    /// Probed pixel aspect ratio (e.g. `1.333` for anamorphic SAR
    /// `4:3`; `MediaProbe::pixel_aspect_ratio`, editor-core reports it
    /// only when not square); `None` until probing finishes, for
    /// square/absent PAR, or media without a video stream. Carried
    /// onto the item by [`apply_media_probe`], which overwrites it
    /// (including with `None`) on every apply -- see there.
    pub pixel_aspect_ratio: Option<f64>,
    /// Probed raw sample aspect ratio token (e.g. `"4:3"`, keeping an
    /// explicit square `"1:1"`; `MediaProbe::sample_aspect_ratio`,
    /// T1731); `None` until probing finishes or when absent/unparseable.
    /// Unlike [`Self::pixel_aspect_ratio`] this is the verbatim token,
    /// not a float. Overwritten (including with `None`) on every
    /// [`apply_media_probe`].
    pub sample_aspect_ratio: Option<String>,
    /// Probed frame rate in frames per second
    /// (`MediaProbe::frame_rate`, already gated upstream to finite,
    /// `> 0` and `<= 1000`); `None` until probing finishes or for
    /// media without a video stream. Overwritten (including with
    /// `None`) on every [`apply_media_probe`].
    pub frame_rate: Option<f64>,
    /// Probed video codec name (e.g. `"h264"`; `MediaProbe::video_codec`);
    /// `None` until probing finishes or for media without a video
    /// stream. Overwritten (including with `None`) on every
    /// [`apply_media_probe`].
    pub video_codec: Option<String>,
    /// Probed colour primaries tag (e.g. `"bt709"`, `"bt2020"`;
    /// `MediaProbe::color_primaries`, T1731 -- `"unknown"` /
    /// `"unspecified"` stay `None` upstream); `None` until probing
    /// finishes or when the probe reports none. Overwritten
    /// (including with `None`) on every [`apply_media_probe`].
    pub color_primaries: Option<String>,
    /// Probed colour transfer tag (e.g. `"bt709"`, `"smpte2084"`;
    /// `MediaProbe::color_transfer`, T1731); `None` cases as
    /// [`Self::color_primaries`]. Overwritten (including with `None`)
    /// on every [`apply_media_probe`].
    pub color_transfer: Option<String>,
    /// Probed colour space (matrix) tag (e.g. `"bt709"`, `"bt2020nc"`;
    /// `MediaProbe::color_space`, T1731); `None` cases as
    /// [`Self::color_primaries`]. Overwritten (including with `None`)
    /// on every [`apply_media_probe`].
    pub color_space: Option<String>,
    /// Measured integrated loudness (`MediaProbe::loudness`, T1695;
    /// `LoudnormStats` is `Copy`, so the `Option` copies on apply).
    /// `None` until a probe that actually measured loudness is
    /// applied. The background import probe now measures it on the
    /// probe worker after a successful probe (see
    /// [`attach_loudness`], T1970: plain semantics -- a loudness
    /// failure such as no audio stream, a missing ffmpeg, or a
    /// measure timeout leaves it `None` while the rest of the
    /// probe still applies); the parsers themselves never measure
    /// it, and the app shell may still measure loudness itself
    /// (via `editor_core::probe::probe_with_loudness`) and re-apply
    /// such a probe. Overwritten (including with `None`) on every
    /// [`apply_media_probe`], exactly like the other carried fields.
    pub loudness: Option<LoudnormStats>,
    pub thumb: Option<egui::TextureHandle>,
    /// User-assigned tags (trimmed, non-empty, deduped
    /// ASCII-case-insensitively; see [`sanitize_tags`],
    /// [`MediaItem::add_tag`]). Empty for newly imported items.
    pub tags: Vec<String>,
    /// Waveform peak amplitudes for this item (AUDIT-MEDIA-37):
    /// normalized samples in `0.0..=1.0`, attached via
    /// [`MediaPool::attach_peaks`] (which sanitizes). `None` for
    /// newly imported items and after
    /// [`MediaPool::clear_peaks`]. Runtime-only cache on the item
    /// itself -- this type carries no serde derive (the pool is not
    /// serializable), so peaks are never persisted; they die with
    /// the item on [`MediaPool::remove`] / [`MediaPool::clear`].
    pub peaks: Option<Vec<f32>>,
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
            .field("probe_error", &self.probe_error)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("has_video", &self.has_video)
            .field("has_audio", &self.has_audio)
            .field("pixel_aspect_ratio", &self.pixel_aspect_ratio)
            .field("sample_aspect_ratio", &self.sample_aspect_ratio)
            .field("frame_rate", &self.frame_rate)
            .field("video_codec", &self.video_codec)
            .field("color_primaries", &self.color_primaries)
            .field("color_transfer", &self.color_transfer)
            .field("color_space", &self.color_space)
            .field("loudness", &self.loudness)
            .field("tags", &self.tags)
            .field("peaks", &self.peaks)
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
            && self.probe_error == other.probe_error
            && self.width == other.width
            && self.height == other.height
            && self.has_video == other.has_video
            && self.has_audio == other.has_audio
            && self.pixel_aspect_ratio == other.pixel_aspect_ratio
            && self.sample_aspect_ratio == other.sample_aspect_ratio
            && self.frame_rate == other.frame_rate
            && self.video_codec == other.video_codec
            && self.color_primaries == other.color_primaries
            && self.color_transfer == other.color_transfer
            && self.color_space == other.color_space
            && self.loudness == other.loudness
            && self.tags == other.tags
            && self.peaks == other.peaks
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
            probe_error: self.probe_error.clone(),
            width: self.width,
            height: self.height,
            has_video: self.has_video,
            has_audio: self.has_audio,
            pixel_aspect_ratio: self.pixel_aspect_ratio,
            sample_aspect_ratio: self.sample_aspect_ratio.clone(),
            frame_rate: self.frame_rate,
            video_codec: self.video_codec.clone(),
            color_primaries: self.color_primaries.clone(),
            color_transfer: self.color_transfer.clone(),
            color_space: self.color_space.clone(),
            loudness: self.loudness,
            thumb: self.thumb.clone(),
            tags: self.tags.clone(),
            peaks: self.peaks.clone(),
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
            probe_error: None,
            width: None,
            height: None,
            has_video: None,
            has_audio: None,
            pixel_aspect_ratio: None,
            sample_aspect_ratio: None,
            frame_rate: None,
            video_codec: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            loudness: None,
            thumb: None,
            tags: Vec::new(),
            peaks: None,
        }
    }

    /// Alias for [`Self::new`].
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::new(path)
    }

    /// Probed display aspect ratio (`width / height`) when both
    /// dimensions are known and positive; `None` otherwise (unprobed,
    /// audio/still media, or a zero dimension set directly). Pure.
    pub fn aspect_ratio(&self) -> Option<f32> {
        let (width, height) = (self.width?, self.height?);
        if width == 0 || height == 0 {
            return None;
        }
        let ratio = width as f32 / height as f32;
        (ratio.is_finite() && ratio > 0.0).then_some(ratio)
    }

    /// Whether probing found audio but no video
    /// (`has_video == Some(false) && has_audio == Some(true)`); `false`
    /// while either stream flag is still unknown. Pure.
    pub fn is_audio_only(&self) -> bool {
        self.has_video == Some(false) && self.has_audio == Some(true)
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

/// Sanitize waveform peaks for [`MediaItem::peaks`] (AUDIT-MEDIA-37):
/// an empty input stores `None` (no peaks), otherwise each sample is
/// mapped to `0.0` when non-finite (`NaN`, `+/-inf` -- so `+inf`
/// becomes `0.0`, not a clamped `1.0`) and finite samples are clamped
/// to `0.0..=1.0`. Pure.
fn sanitize_peaks(peaks: Vec<f32>) -> Option<Vec<f32>> {
    if peaks.is_empty() {
        return None;
    }
    Some(
        peaks
            .into_iter()
            .map(|peak| {
                if peak.is_finite() {
                    peak.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect(),
    )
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
// Proxy generation queue (pure types, T2193; MIGRATION 3.17.2 groundwork)
// ---------------------------------------------------------------------------
//
// Audit (T2193, read before adding anything):
// - [`MediaItem::proxy_path`] already exists (T1701): the attached/
//   generated low-resolution rendition path, `None` until one is
//   attached, defaulted to `None` by every constructor (and carried by
//   the manual `Clone`/`Debug`/`PartialEq` impls for `MediaItem`).
// - [`effective_source_path`] above (T1701) already picks proxy vs.
//   original purely, falling back to [`MediaItem::path`] while no
//   proxy is present.
// - `MediaProxyRef` exists only as the *serialized* model type in
//   `crate::model` (project JSON: `storage`/`path`/`width`/`height`/
//   `codec`/`status`/`preset`/...). It is not a runtime queue job
//   keyed by pool [`MediaId`] and is deliberately not reused here.
// - No `ProxyJob` / `ProxyQueue` existed in this crate (grep: no
//   matches), so the pure types below are new.
//
// Scope: state only -- no ffmpeg spawn, no filesystem access, no
// threads, and no UI. The queue below owns *which* proxy generations
// are queued/running/finished; producing a proxy file is a follow-up
// (the tauri port, sized L): the AUDIT-TAURI-PARITY proxy row (read by
// the parent in ci-logs) and the MIGRATION 3.17.2 row in
// `apps/native-editor/MIGRATION.md` ("Proxy creation
// queue/presets/background generation") point at the tauri ingest
// proxy lane (`apps/desktop-tauri/.../commands/ingest.rs`, proxy
// ffmpeg arguments ported from `proxy-args.ts buildProxyArgs`, plus
// the one-shot `media_generate_proxy`). That follow-up (app shell,
// not here) would: call [`ProxyQueue::claim_next`] under the queue
// lock, spawn ffmpeg with the tauri-ported proxy arguments on a
// worker thread (never the UI thread) writing `ProxyJob::proxy_path`,
// then report via [`ProxyQueue::finish`]; on `Ok` it attaches the
// result by setting the pooled item's [`MediaItem::proxy_path`] to
// the job's `proxy_path` (re-checking the captured
// [`GenerationToken`] via [`MediaPool::is_generation_current`]
// before applying, exactly like stale probe results are dropped),
// and on `Err` leaves `proxy_path` untouched and surfaces the
// `Failed` error. Preset/argument selection, cancellation, and
// progress reporting for that spawn remain follow-ups too.

/// Lifecycle state of one [`ProxyJob`] in a [`ProxyQueue`].
#[derive(Debug, Clone, PartialEq)]
pub enum ProxyJobState {
    /// Waiting for the single-flight claim ([`ProxyQueue::claim_next`]).
    Queued,
    /// Claimed by a worker; no other job may claim while any job is in
    /// this state (single-flight, mirroring `crate::export_queue`).
    Running,
    /// Generation succeeded; the proxy file is at
    /// [`ProxyJob::proxy_path`] (attaching it to the pooled item is
    /// the follow-up worker's job -- see the section note above).
    Done,
    /// Generation failed; carries the worker's error message.
    Failed(String),
}

/// One queued proxy generation: build the proxy at `proxy_path` from
/// the original media at `source_path` (typically the pooled item's
/// [`MediaItem::path`] -- never its effective/proxy path) for the
/// pooled item identified by `media_id`. Runtime state only; see the
/// section note above for what is deliberately not here yet.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyJob {
    pub media_id: MediaId,
    pub source_path: PathBuf,
    pub proxy_path: PathBuf,
    pub state: ProxyJobState,
}

/// Ordered queue of [`ProxyJob`]s, at most one job per [`MediaId`]
/// (see [`ProxyQueue::enqueue`]). Queue order is enqueue order; a
/// re-queued finished job keeps its original position (it is replaced
/// in place, not moved to the back). Pure state: no method here
/// spawns, blocks, or touches the filesystem.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyQueue {
    jobs: Vec<ProxyJob>,
}

impl Default for ProxyQueue {
    fn default() -> Self {
        Self { jobs: Vec::new() }
    }
}

impl ProxyQueue {
    /// An empty queue (same as `ProxyQueue::default()`).
    pub fn new() -> Self {
        Self { jobs: Vec::new() }
    }

    /// Whether the queue holds no jobs in any state.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// How many jobs the queue holds, in any state.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    /// Enqueue a proxy generation for `media_id`, deduped by
    /// `media_id` (at most one job per medium):
    ///
    /// - No existing job for `media_id`: append a new
    ///   [`ProxyJobState::Queued`] job and return `true`.
    /// - Existing `Queued` or `Running` job: return `false` and
    ///   change nothing (the in-flight/waiting job for that medium
    ///   already covers the request; its paths and state are kept,
    ///   even if the new paths differ).
    /// - Existing `Done` or `Failed` job: *replace* it in place --
    ///   `source_path`/`proxy_path` are overwritten with the new
    ///   values, the state returns to `Queued`, and the job keeps its
    ///   queue position -- and return `true`. Re-generating a proxy
    ///   (e.g. after a failure, or at a new destination) is therefore
    ///   an explicit re-enqueue, never a second concurrent job.
    pub fn enqueue(
        &mut self,
        media_id: MediaId,
        source_path: impl Into<PathBuf>,
        proxy_path: impl Into<PathBuf>,
    ) -> bool {
        if let Some(existing) = self.jobs.iter_mut().find(|job| job.media_id == media_id) {
            if matches!(
                existing.state,
                ProxyJobState::Queued | ProxyJobState::Running
            ) {
                return false;
            }
            existing.source_path = source_path.into();
            existing.proxy_path = proxy_path.into();
            existing.state = ProxyJobState::Queued;
            return true;
        }
        self.jobs.push(ProxyJob {
            media_id,
            source_path: source_path.into(),
            proxy_path: proxy_path.into(),
            state: ProxyJobState::Queued,
        });
        true
    }

    /// The first [`ProxyJobState::Queued`] job (front of the line),
    /// without claiming it; `None` when no job is queued. Snapshot
    /// only -- mirrors `ExportQueue::next_queued`: it reports the
    /// first queued job even while another job is `Running`, so it is
    /// *not* claim eligibility (that is [`ProxyQueue::claim_next`]'s
    /// single-flight check) and must not be treated as a reservation.
    pub fn next_queued(&self) -> Option<&ProxyJob> {
        self.jobs
            .iter()
            .find(|job| matches!(job.state, ProxyJobState::Queued))
    }

    /// Claim the first queued job for a worker: flip it
    /// `Queued -> Running` and return its [`MediaId`]; the caller
    /// then reads the job's paths via [`ProxyQueue::job_for`].
    ///
    /// Single-flight, mirroring the export queue's claim semantics
    /// (`crate::export_queue`, T973/T2070): while any job is already
    /// `Running`, this refuses with `None` and changes no state, so
    /// callers can never start a second concurrent proxy generation;
    /// `None` also when no job is queued. The has-running check and
    /// the flip happen inside this one `&mut self` call -- a caller
    /// sharing the queue across threads must hold its queue lock
    /// across the call (as the export runners do), so concurrent
    /// claims serialize and the second necessarily observes the
    /// first's `Running` state.
    pub fn claim_next(&mut self) -> Option<MediaId> {
        if self
            .jobs
            .iter()
            .any(|job| matches!(job.state, ProxyJobState::Running))
        {
            return None;
        }
        let job = self
            .jobs
            .iter_mut()
            .find(|job| matches!(job.state, ProxyJobState::Queued))?;
        job.state = ProxyJobState::Running;
        Some(job.media_id)
    }

    /// Write a worker result back onto its claimed job:
    /// `Running -> Done` for `Ok(())`, `Running -> Failed(error)` for
    /// `Err(error)`. Returns `true` only in those cases.
    ///
    /// Any other state (`Queued`, `Done`, `Failed`) -- or an unknown
    /// `media_id` -- returns `false` and changes nothing: a late or
    /// duplicate result is discarded instead of overwriting a job
    /// that was re-queued or already finished (mirroring the export
    /// queue's `finish_claimed` write-back guard).
    pub fn finish(&mut self, media_id: MediaId, result: Result<(), String>) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|job| job.media_id == media_id) else {
            return false;
        };
        if !matches!(job.state, ProxyJobState::Running) {
            return false;
        }
        job.state = match result {
            Ok(()) => ProxyJobState::Done,
            Err(error) => ProxyJobState::Failed(error),
        };
        true
    }

    /// The job for `media_id`, in whatever state it currently is;
    /// `None` when the queue holds no job for that medium.
    pub fn job_for(&self, media_id: MediaId) -> Option<&ProxyJob> {
        self.jobs.iter().find(|job| job.media_id == media_id)
    }

    /// Remove every finished job (`Done` / `Failed`), keeping queued
    /// and running jobs in their original order. Returns how many
    /// jobs were removed. Mirrors `ExportQueue::clear_finished`
    /// (T2070 semantics; that queue's terminal set also includes
    /// `Cancelled`, which proxy jobs do not have).
    pub fn clear_finished(&mut self) -> usize {
        let before = self.jobs.len();
        self.jobs.retain(|job| {
            !matches!(job.state, ProxyJobState::Done | ProxyJobState::Failed(_))
        });
        before - self.jobs.len()
    }
}

// ---------------------------------------------------------------------------
// Proxy generation planning (pure, T2215; spawn remains a follow-up)
// ---------------------------------------------------------------------------
//
// T2193 above deliberately left preset/argument selection and the ffmpeg
// spawn as follow-ups. T2215 resolves the *pure planning* half here --
// [`ProxyOptions`], [`build_proxy_args`], [`proxy_output_path`] and
// [`plan_proxy_job`] -- and leaves process spawning, cancellation and
// progress reporting to the app-shell worker (exact follow-up shape at
// the end of this note). Nothing below spawns, touches the filesystem,
// reads the environment/clock, or mutates the queue.
//
// Tauri reference read first (read-only): there are TWO proxy arg
// builders in the tauri app, and they are different lanes.
//
// (a) Ingest queue lane -- `apps/desktop-tauri/src-tauri/src/commands/
//     ingest.rs`, `build_proxy_args` (lines 1498-1596), used by
//     `run_proxy_job` (lines 2360-2499) for queued `ProxyJob`s. This is
//     the lane ported below: it is the queue lane the T2193
//     [`ProxyQueue`] keys against, and its module docs (lines 66-81)
//     state the simplified sketch is NOT what runs. For the `h264`
//     profile it emits, arg-for-arg (line numbers = ingest.rs):
//       -y -hide_banner -nostdin -loglevel error        (1514-1517)
//       [-hwaccel auto]  (first attempt; software retry) (1518-1521, 2445-2451)
//       -i <src>                                        (1522-1523)
//       -threads <proxy_threads(concurrency)>           (1524-1525, 1661-1665)
//       -vf scale=<W>:<H>:flags=bicubic,format=yuv420p  (1503, 1549-1550)
//       -map 0:v:0                                      (1551-1552)
//       keep audio: -map 0:a:0?  / strip audio: -an     (1527-1532, 1553)
//       -c:v libx264 -preset veryfast -crf 24 -g 12 -bf 0
//                                                       (1533-1536, 1554)
//       [keep audio: -c:a aac -b:a 128k]                (1537-1541, 1555)
//       -movflags +faststart -f mp4 <out>               (1556-1557)
//       -progress pipe:1 -nostats                       (1592-1594, after <out>)
//     `<W>:<H>` comes from `proxy_dimensions` (682-706) over the probed
//     source size: aspect preserved, even dimensions (`even_dim`,
//     671-678, minimum 2), a fixed height never upscales, and a zero
//     source size is an error (1499-1502). No frame-rate conversion
//     happens on either lane: there is no `-r` and no `fps=` filter in
//     lines 1498-1596 (frame rate is read only for the optional
//     drawtext burn-in rate, 1402-1421/1471, which this port does not
//     include -- see deviations). Audio is `-map 0:a:0?` (optional
//     first audio stream) transcoded to AAC 128k, or `-an` when the
//     profile strips audio; note `-an` replaces the audio map and
//     suppresses the AAC args entirely (1528-1541).
//
// (b) One-shot preview lane -- `media_generate_proxy` in
//     `apps/desktop-tauri/src-tauri/src/commands/media_ops.rs` (lines
//     777-803) over its own `build_proxy_args` (637-675) and
//     `h264_video_args` (603-633): `-y [-hwaccel auto] -i <src>
//     -vf scale=-2:<H> -c:v <encoder> ... -g 30 -pix_fmt yuv420p
//     -threads 0 -c:a aac -b:a 128k -movflags +faststart
//     -progress pipe:2 <temp out>`, with preset tables (125-128)
//     low = height 540 / crf 32 / ultrafast, medium = 720 / 28 / fast,
//     high = 1080 / 23 / medium, hardware-encoder selection by probing
//     `ffmpeg -encoders`, and a software fallback retry. That lane is
//     deliberately NOT ported here: it writes a temp preview file (789),
//     picks encoders by probing the installed ffmpeg, and serves the
//     one-shot `media_generate_proxy` command -- none of which fits a
//     pure planner feeding the persisted [`ProxyQueue`] lane (a). The
//     constants in [`ProxyOptions::default`] therefore mirror lane (a)
//     (veryfast / crf 24), not lane (b)'s medium preset (fast / crf 28).
//
// Native patterns checked (read-only): `crate::export::build_ffmpeg_args`
// (export.rs lines 1044-1193) returns `Vec<OsString>` argv *without* the
// program name, one `OsString` element per path, `-threads 0` (1155),
// `-preset fast` for exports (1161 -- an export default, not a proxy
// one), `-progress pipe:2`; `crate::whisper_sidecar::build_whisper_args`
// (whisper_sidecar.rs 817-819) likewise returns `Vec<OsString>` without
// the program, and its spawn is `Command::new(&program).args(&args)
// .stdin(Stdio::null())` (1392-1393) plus Windows `CREATE_NO_WINDOW`
// (1394-1401). Deviations from tauri lane (a), each deliberate:
//
// 1. Return type / program element: tauri returns `Vec<String>`
//    without the program and spawns `Command::new(ffmpeg).args(args)`
//    (ingest.rs 2263-2264). This fn takes `ffmpeg: &Path`, so it
//    returns the full argv as `Vec<OsString>` with the program as
//    element 0 (the native OsString convention, extended to carry the
//    program the caller already handed us). Paths are copied verbatim
//    as single elements -- a source with spaces stays one element and
//    needs no shell quoting (there is no shell); non-UTF-8 paths are
//    preserved instead of lossy-converted. Element order otherwise
//    matches lane (a) exactly, including `-progress pipe:1 -nostats`
//    after the output path.
// 2. Sizing: lane (a) computes `<W>:<H>` from probed dimensions and
//    errors on a zero size. This pure builder has no probe input and
//    an infallible signature, so [`ProxyOptions::scale`] carries the
//    already-computed target: `Some((w,h))` (both > 0) emits the
//    `scale=w:h:flags=bicubic` segment; `None` -- or a zero dimension,
//    the defensive equivalent of lane (a)'s error -- emits only
//    `format=yuv420p` (full-size re-encode, no scale segment).
//    Dimensions are passed through verbatim (odd sizes included):
//    evening/aspect sizing is the caller's job, mirroring
//    `proxy_dimensions`/`even_dim` upstream (worker follow-up below).
// 3. Threads: lane (a) computes roughly a quarter of the cores at
//    spawn time (`proxy_threads`, 1661-1665). A pure, golden-testable
//    builder must not read the CPU count, so [`ProxyOptions::threads`]
//    is emitted verbatim and defaults to `0` (ffmpeg/libx264 auto) --
//    the same value lane (b) (media_ops.rs 629-630) and native export
//    (export.rs 1155) use. A worker that wants lane (a)'s budgeting
//    computes it at spawn time and passes it in.
// 4. No validation: crf/preset/dimension validity is the caller's
//    (x264 crf and preset names, even dimensions for yuv420p). Lane
//    (a)'s unknown-size/font errors have no pure equivalent here.
// 5. Not ported (worker/UI follow-ups, not [2]'s scope): ProRes/DNxHR
//    intermediate profiles and the preview twin (1558-1589), drawtext
//    burn-in (1443-1485), hardware-encoder probing (lane b), the
//    per-run `.part` output with rename-on-success (2390-2396,
//    2461-2464), stale-part sweeping, probe-back of the finished
//    proxy (2473-2478), progress parsing, and cancellation.
//
// Worker spawn follow-up (app shell, exact shape; NOT implemented
// here): capture `GenerationToken::new(pool.work_generation())` when a
// job is planned; on a worker thread (never the UI thread) lock the
// queue (however the shell shares `MediaPool::proxy_queue`), call
// [`ProxyQueue::claim_next`], copy the claimed job's paths via
// [`ProxyQueue::job_for`] under the same lock, then unlock *before*
// spawning. Create `proxy_dir` (`create_dir_all`, ingest.rs
// 2380-2381) and pick a per-run `.part` output next to
// `ProxyJob::proxy_path` (2390-2396). Compute `opts.scale` from the
// pooled item's probed width/height with lane (a)'s
// `proxy_dimensions`/`even_dim` logic (682-706/671-678), or `None`
// when unprobed. Build `argv = build_proxy_args(ffmpeg, &job.source_path,
// &part, &opts)` and spawn split at element 0 --
// `Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null())
// .stdout(Stdio::piped()).stderr(Stdio::piped())`, plus Windows
// `CREATE_NO_WINDOW` (whisper_sidecar.rs 1394-1401) -- draining stdout
// (`-progress pipe:1`, parse `out_time_us`/`out_time_ms` like ingest.rs
// 1615-1632) and stderr concurrently on helper threads (the
// `run_ffmpeg_encode` shape, ingest.rs 2257-2358) so neither pipe can
// deadlock the child. On exit 0, rename `.part` over
// `job.proxy_path` (Windows-safe overwrite, 1698-1701/2461), then
// under the queue lock call [`ProxyQueue::finish`] with `Ok(())` and,
// only if the captured generation is still current
// ([`MediaPool::is_generation_current`]), attach by setting the item's
// [`MediaItem::proxy_path`]. On failure cleanup the `.part`, retry
// once with `opts.hwaccel = false` (2445-2451), then `finish` with
// `Err(stderr_tail)`; `finish` only transitions `Running` jobs, so a
// late/duplicate result is discarded by the queue itself.

/// Options for [`build_proxy_args`]: the explicit target size (if any),
/// the libx264 quality/speed pair, and the lane-(a) toggles (hwaccel
/// first attempt, audio strip) plus the encode thread budget.
///
/// Field values are passed through verbatim -- see the section note
/// for the citations and the caller-owned validity rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyOptions {
    /// Explicit output frame size `(width, height)` in pixels, already
    /// computed by the caller (see the section note, deviation 2).
    /// `Some((w, h))` with both > 0 emits
    /// `-vf scale=<w>:<h>:flags=bicubic,format=yuv420p`; `None` (the
    /// default) or any zero dimension emits `-vf format=yuv420p` only.
    pub scale: Option<(u32, u32)>,
    /// libx264 constant-rate-factor quality, verbatim after `-crf`.
    /// Default 24 (ingest.rs line 1533).
    pub crf: u8,
    /// libx264 speed preset name, verbatim after `-preset`. Default
    /// `"veryfast"` (ingest.rs line 1533).
    pub preset: String,
    /// Emit `-hwaccel auto` before `-i` (the first-attempt decode
    /// accel of ingest.rs 1518-1521; the worker's software retry sets
    /// this `false`, ingest.rs 2448-2450). Default `true`.
    pub hwaccel: bool,
    /// Strip audio: `-an` and no AAC args (ingest.rs 1527-1541).
    /// Default `false` (keep: `-map 0:a:0?` + AAC 128k).
    pub strip_audio: bool,
    /// Value emitted after `-threads`, verbatim. Default `0`
    /// (ffmpeg/libx264 auto; section note deviation 3).
    pub threads: u32,
}

impl Default for ProxyOptions {
    /// Lane-(a) defaults (ingest.rs line 1533): crf 24, preset
    /// `"veryfast"`, hwaccel on, audio kept, `-threads 0`, and no
    /// explicit scale (`None` -- the caller sizes from probed
    /// dimensions; see the section note, deviation 2).
    fn default() -> Self {
        Self {
            scale: None,
            crf: 24,
            preset: "veryfast".to_string(),
            hwaccel: true,
            strip_audio: false,
            threads: 0,
        }
    }
}

/// Build the full ffmpeg argv (program included as element 0) that
/// generates the proxy at `proxy` from `source`, mirroring the tauri
/// ingest queue lane's h264 profile arg-for-arg (ingest.rs lines
/// 1498-1596; see the section note above for the full citation map,
/// the second tauri lane that was not ported, and every deviation).
///
/// Pure: no filesystem, process, environment or clock access, and no
/// validation (empty paths and out-of-range crf/preset/dimensions are
/// passed through; a zero scale dimension selects the no-scale form).
/// The frame rate is never converted and no fps filter is emitted --
/// neither tauri lane alters fps. Spawn shape for the follow-up
/// worker: `Command::new(&argv[0]).args(&argv[1..])` (section note).
pub fn build_proxy_args(
    ffmpeg: &Path,
    source: &Path,
    proxy: &Path,
    opts: &ProxyOptions,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![ffmpeg.as_os_str().to_os_string()];
    // Ingest prefix (ingest.rs 1514-1517), with the hwaccel toggle of
    // the first attempt / software retry (1518-1521).
    args.extend(
        ["-y", "-hide_banner", "-nostdin", "-loglevel", "error"]
            .iter()
            .map(|arg| OsString::from(*arg)),
    );
    if opts.hwaccel {
        args.push("-hwaccel".into());
        args.push("auto".into());
    }
    args.push("-i".into());
    args.push(source.as_os_str().to_os_string());
    args.push("-threads".into());
    args.push(opts.threads.to_string().into());
    // Video filter: lane (a) `scale=...:flags=bicubic` chain segment
    // plus `format=yuv420p` (1503, 1549-1550); no scale segment when
    // unsized (deviation 2).
    let vf = match opts.scale {
        Some((width, height)) if width > 0 && height > 0 => {
            format!("scale={width}:{height}:flags=bicubic,format=yuv420p")
        }
        _ => "format=yuv420p".to_string(),
    };
    args.push("-vf".into());
    args.push(vf.into());
    args.push("-map".into());
    args.push("0:v:0".into());
    // Audio map (1527-1532): strip replaces it with `-an`.
    if opts.strip_audio {
        args.push("-an".into());
    } else {
        args.push("-map".into());
        args.push("0:a:0?".into());
    }
    // Video encoder (1533-1536): codec/preset/crf from opts, then the
    // fixed `-g 12 -bf 0` of the lane.
    args.push("-c:v".into());
    args.push("libx264".into());
    args.push("-preset".into());
    args.push(opts.preset.as_str().into());
    args.push("-crf".into());
    args.push(opts.crf.to_string().into());
    args.push("-g".into());
    args.push("12".into());
    args.push("-bf".into());
    args.push("0".into());
    // Audio encoder (1540), suppressed entirely when stripping.
    if !opts.strip_audio {
        args.push("-c:a".into());
        args.push("aac".into());
        args.push("-b:a".into());
        args.push("128k".into());
    }
    args.extend(
        ["-movflags", "+faststart", "-f", "mp4"]
            .iter()
            .map(|arg| OsString::from(*arg)),
    );
    args.push(proxy.as_os_str().to_os_string());
    // Machine-readable progress on stdout (1592-1594), after <out>.
    args.extend(
        ["-progress", "pipe:1", "-nostats"]
            .iter()
            .map(|arg| OsString::from(*arg)),
    );
    args
}

/// Proxy output path for `source` inside `proxy_dir`:
/// `<proxy_dir>/<stem>.proxy.mp4`, where `<stem>` is `source`'s file
/// stem (final extension stripped: `archive.tar.mp4` ->
/// `archive.tar.proxy.mp4`, extensionless `clip` -> `clip`), falling
/// back to the full file name and then to `"media"` when the source
/// has neither (e.g. a root or empty path). Pure: the directory is
/// not created and nothing is checked on disk.
///
/// Documented naming deviation: tauri's ingest lane names proxies
/// `proxy_file_name` = `<safe_stem>-<shortId8>_<token>_proxy.(mp4|mov)`
/// (ingest.rs 769-775, token at 740-767, stem sanitizer at 715-738),
/// which needs the media id and profile -- neither is in this
/// signature, so the collision-free id/token suffix cannot be formed.
/// The `<stem>.proxy.mp4` choice keeps the source stem verbatim
/// (spaces included) under one directory; two same-stem sources from
/// different folders would collide there, which the follow-up
/// worker/UI (which does have the id/profile) may revisit by passing
/// a different `proxy_dir` or renaming -- [`ProxyJob`] stores the
/// full path, so the queue shape does not depend on this choice.
pub fn proxy_output_path(source: &Path, proxy_dir: &Path) -> PathBuf {
    let stem = source
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .map(|stem| stem.to_string_lossy().into_owned())
        .or_else(|| {
            source
                .file_name()
                .filter(|name| !name.is_empty())
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "media".to_string());
    proxy_dir.join(format!("{stem}.proxy.mp4"))
}

/// Plan (but do not enqueue) a proxy generation for `media_id`:
/// `Some(ProxyJob { state: Queued, source_path: <the item's original
/// path>, proxy_path: proxy_output_path(..) })` when the item exists
/// in `pool` and [`ProxyQueue::job_for`] holds no job for it in any
/// state; `None` when the item is unknown or a job already exists.
///
/// Pure: takes `&MediaPool`, mutates nothing and enqueues nothing --
/// the caller enqueues the returned job's fields via
/// [`ProxyQueue::enqueue`] (which re-dedupes, and replaces a
/// `Done`/`Failed` job in place, so explicit regeneration after a
/// finish goes through `enqueue`, not back through this planner; a
/// finished job therefore also yields `None` here). `source_path` is
/// always [`MediaItem::path`], never the effective/proxy path (no
/// proxy-of-a-proxy; see [`ProxyJob`]). No kind/probe gate is applied
/// (the queue keys any [`MediaId`]; the spawn worker is where a
/// non-video source fails probing, ingest.rs 2376-2379), and an
/// already-attached [`MediaItem::proxy_path`] does not block planning
/// a fresh destination -- callers wanting skip-if-present check
/// [`effective_source_path`] themselves.
pub fn plan_proxy_job(pool: &MediaPool, media_id: MediaId, proxy_dir: &Path) -> Option<ProxyJob> {
    let item = pool.get(media_id)?;
    if pool.proxy_queue.job_for(media_id).is_some() {
        return None;
    }
    Some(ProxyJob {
        media_id,
        source_path: item.path.clone(),
        proxy_path: proxy_output_path(&item.path, proxy_dir),
        state: ProxyJobState::Queued,
    })
}

// ---------------------------------------------------------------------------
// Proxy generation worker (T2254; synchronous spawn of the T2215 plan)
// ---------------------------------------------------------------------------
//
// This section implements the worker follow-up sketched at the end of
// the T2215 note above (that note is preserved verbatim as the
// planning record), with these documented deviations from the sketch:
//
// - No helper threads drain the pipes and no progress is parsed:
//   `Command::output()` collects stdout/stderr while the child runs
//   (the `-progress pipe:1` stdout is captured and discarded), so
//   neither pipe can deadlock the child, but progress reporting and
//   cancellation remain follow-ups and a spawned generation cannot be
//   cancelled. The stderr tail used on failure is the last 500 chars
//   of the trimmed stderr (the whisper sidecar's `output()` shape,
//   whisper_sidecar.rs 1392-1425, with a shorter tail).
// - The pump is [`MediaPool::pump_proxy_queue`] in this file instead
//   of app-shell code; the shell follow-up is now only to call it and
//   to supply the ffmpeg program. Threading: the pump is blocking for
//   the whole encode (`&mut self` plus a synchronous spawn), so
//   calling it from the per-frame UI poll would stall the UI for the
//   encode duration -- call it from a worker thread that owns the
//   pool, or accept the block for short proxies for now. A
//   non-blocking pump (worker thread plus a result channel, like the
//   probe threads) is a further follow-up.
// - Hwaccel retry mirrors the tauri ingest lane exactly: tauri's
//   `run_proxy_job` runs the first attempt with hwaccel on and, on a
//   non-zero exit, cleans the `.part` and retries once in software
//   (ingest.rs 2445-2451). [`run_proxy_generation`] gates that retry
//   on `opts.hwaccel`: first attempt as given, one retry with
//   `hwaccel: false` when the first attempt fails for any reason
//   (non-zero exit, spawn failure, or rename failure); with
//   `opts.hwaccel == false` there is exactly one run.
// - Staging is deterministic ([`proxy_part_path`]) rather than
//   tauri's per-run tokenized `.part` name (ingest.rs 2390-2396):
//   concurrent runs of the same job would share one `.part` file, so
//   direct callers of [`run_proxy_generation`] must not run the same
//   job concurrently (the pump's single-flight claim already
//   guarantees this for queue-driven runs). `-y` in the argv
//   overwrites a stale `.part` from a crashed earlier run, and every
//   failure path removes it.
// - No source probe and no probe-back of the finished proxy (tauri
//   ingest.rs 2372-2379, 2473-2478): success here means exit 0 plus
//   the `.part` renamed into place; a missing/undecodable source
//   surfaces as ffmpeg's own non-zero exit and stderr tail.
//
// ffmpeg location: [`run_proxy_generation`] and
// [`MediaPool::pump_proxy_queue`] take the program as an `ffmpeg:
// &Path` parameter and never resolve one themselves. Crate callers
// supply the resolved program the rest of the shell uses --
// `crate::export::ffmpeg_program` (export.rs 5048, exposed as
// `crate::preview::ffmpeg_path`, preview.rs 438: env
// `OPENREEL_FFMPEG`/`OPENREEL_FFMPEG_PATH`, then a `PATH` hit, then
// bare `"ffmpeg"`). Unlike whisper there is no app-sibling sidecar
// lookup for ffmpeg in this crate; the caller-supplied path is the
// whole contract.

/// Staging path for one proxy generation run: `proxy_path`'s file
/// stem plus `".part.mp4"`, in the same directory as `proxy_path`
/// (`<dir>/clip.proxy.mp4` -> `<dir>/clip.proxy.part.mp4`,
/// extensionless `<dir>/clip` -> `<dir>/clip.part.mp4`, relative
/// `clip.mp4` -> `clip.part.mp4`). The file stem is used verbatim as
/// an `OsString` (multi-dot stems keep their dots; non-UTF-8 stems
/// survive), falling back to the full file name, then to `"media"`,
/// when the path has no usable stem (e.g. the root `/`, which yields
/// the relative `media.part.mp4`). Pure: nothing is checked or
/// created on disk. See the section note for why the name is
/// deterministic rather than per-run tokenized.
pub fn proxy_part_path(proxy_path: &Path) -> PathBuf {
    let stem = proxy_path
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .map(|stem| stem.to_os_string())
        .or_else(|| {
            proxy_path
                .file_name()
                .filter(|name| !name.is_empty())
                .map(|name| name.to_os_string())
        })
        .unwrap_or_else(|| OsString::from("media"));
    let mut file_name = stem;
    file_name.push(".part.mp4");
    match proxy_path.parent() {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    }
}

/// Run one proxy generation synchronously (blocking) and return the
/// finished proxy path (`job.proxy_path`): build the argv with
/// [`build_proxy_args`] -- program as element 0, split for the spawn
/// as `Command::new(&argv[0]).args(&argv[1..])` -- aimed at the
/// staging path [`proxy_part_path`] (`job.proxy_path` file stem +
/// `".part.mp4"` sibling), spawn it with stdin null and stdout/stderr
/// captured via `Command::output()` (see the section note), and on
/// exit 0 rename the `.part` over `job.proxy_path`.
///
/// Order of operations: the proxy's parent directory is created
/// first (`create_dir_all`, mirroring ingest.rs 2380-2381; a failure
/// here errors before any spawn and is not retried), then the spawn.
/// On success the rename is Windows-safe-overwrite style (remove the
/// destination first, ignoring the result, then `rename` --
/// ingest.rs 1698-1701 `rename_overwrite`). On any failure (spawn
/// error, non-zero exit, rename failure) the `.part` is removed
/// best-effort and an existing destination is left untouched (except
/// the rename-overwrite removal already attempted). If the first
/// attempt fails and `opts.hwaccel` is set, the run is retried once
/// with a cloned `opts` whose `hwaccel` is `false` (ingest.rs
/// 2445-2451; see the section note).
///
/// Errors: `"could not run ffmpeg <program>: …"` on spawn failure;
/// `"ffmpeg exited with code <code>: <tail>"` (tail omitted when
/// empty) on non-zero exit, where `<tail>` is the last 500 chars of
/// the trimmed stderr; `"cannot move … into place …"` on rename
/// failure; `"cannot create proxy directory …"` when the parent
/// cannot be created. The captured `-progress pipe:1` stdout is
/// discarded (no progress reporting yet). Blocking: call from a
/// worker thread, never the UI thread (see the section note).
/// Concurrent runs of the same job are not safe (shared `.part`
/// path); the queue pump's single-flight claim prevents them.
pub fn run_proxy_generation(
    ffmpeg: &Path,
    job: &ProxyJob,
    opts: &ProxyOptions,
) -> Result<PathBuf, String> {
    let part_path = proxy_part_path(&job.proxy_path);
    if let Some(parent) = job.proxy_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "cannot create proxy directory {}: {error}",
                    parent.display()
                )
            })?;
        }
    }
    let mut attempt = run_proxy_attempt(ffmpeg, job, &part_path, opts);
    if attempt.is_err() && opts.hwaccel {
        // Software retry (ingest.rs 2445-2451): the failed attempt
        // already removed its `.part`; run once more with hwaccel off
        // (hardware decode can fail on odd streams).
        let mut software_opts = opts.clone();
        software_opts.hwaccel = false;
        attempt = run_proxy_attempt(ffmpeg, job, &part_path, &software_opts);
    }
    attempt.map(|()| job.proxy_path.clone())
}

/// One spawn attempt of [`run_proxy_generation`]: spawn ffmpeg
/// writing `part_path`, and rename `part_path` over
/// `job.proxy_path` on exit 0. Every failure path removes
/// `part_path` best-effort first. See [`run_proxy_generation`] for
/// the error strings and the retry policy that wraps this.
fn run_proxy_attempt(
    ffmpeg: &Path,
    job: &ProxyJob,
    part_path: &Path,
    opts: &ProxyOptions,
) -> Result<(), String> {
    // `build_proxy_args` always emits the program as element 0 (the
    // `ffmpeg` argument); split it off for `Command::new` exactly as
    // the spawn shape in the T2215 note prescribes.
    let argv = build_proxy_args(ffmpeg, &job.source_path, part_path, opts);
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "proxy ffmpeg argv is empty".to_string())?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like the whisper sidecar spawn
        // (whisper_sidecar.rs 1394-1401): a console-less GUI process
        // must not flash a terminal.
        command.creation_flags(0x0800_0000);
    }
    // `output()` collects both pipes while waiting (the
    // `-progress pipe:1` stdout lands in `output.stdout` and is
    // discarded -- no progress parsing yet, see the section note).
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            let _ = std::fs::remove_file(part_path);
            return Err(format!(
                "could not run ffmpeg {}: {error}",
                ffmpeg.display()
            ));
        }
    };
    if !output.status.success() {
        let _ = std::fs::remove_file(part_path);
        let code = output
            .status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let stderr = String::from_utf8_lossy(&output.stderr);
        let trimmed = stderr.trim();
        let tail: String = {
            let count = trimmed.chars().count();
            if count > 500 {
                trimmed.chars().skip(count - 500).collect()
            } else {
                trimmed.to_string()
            }
        };
        return Err(if tail.is_empty() {
            format!("ffmpeg exited with code {code}")
        } else {
            format!("ffmpeg exited with code {code}: {tail}")
        });
    }
    // Windows-safe rename-overwrite (ingest.rs 1698-1701): `rename`
    // does not reliably overwrite on Windows, so remove the
    // destination first (result ignored: usually it does not exist).
    let _ = std::fs::remove_file(&job.proxy_path);
    std::fs::rename(part_path, &job.proxy_path).map_err(|error| {
        let _ = std::fs::remove_file(part_path);
        format!(
            "cannot move {} into place at {}: {error}",
            part_path.display(),
            job.proxy_path.display()
        )
    })
}

// ---------------------------------------------------------------------------
// Media thumbnail sidecar (T903)
// ---------------------------------------------------------------------------
//
// Field survey (read before extending): the pool [`MediaItem`] has
// exactly one thumbnail-ish field, `thumb: Option<egui::TextureHandle>`
// (always `None` today; the panel only labels the slot), plus the
// unrelated `proxy_path`. The serialized `crate::model::MediaItem` is a
// different type and *does* carry `thumbnail_url: Option<Value>` (an
// opaque web value, defaulted on deserialize): the pool type has no
// such field, and this sidecar convention neither reads nor writes it --
// mapping a sidecar onto `thumbnail_url` is a project-conversion
// decision for whoever writes that conversion.
//
// Encoder verdict (T903): `apps/native-editor/Cargo.toml` direct
// dependencies are `rfd`, `serde`, `serde_json`, `egui`, `eframe`,
// `wgpu`, and `editor-core` -- there is no direct `image`/`png` crate
// (a transitive dep of egui/eframe would not be nameable from this
// crate anyway), and adding one is out of scope for this change. So
// [`generate_thumbnail_sidecar`] cannot encode a real PNG yet: it
// writes a headerless raw RGBA sidecar at the canonical path below,
// and [`load_thumbnail_rgba`] is its only reader. When a PNG encoder
// dependency lands, the writer, this format note, and the loader must
// change together (the path itself need not change).

/// Suffix appended to a media path to form its thumbnail sidecar: the
/// full media file name plus this suffix, in the same directory
/// (`clip.mp4` -> `clip.mp4.thumb.png`). This intentionally mirrors
/// `crate::welcome::THUMB_SUFFIX` exactly (same welcome-screen
/// convention for project thumbnails); the two constants must stay
/// equal -- a test asserts both the value and that
/// [`thumbnail_cache_path_for_media`] agrees with
/// `crate::welcome::thumb_cache_path` path-for-path.
pub const MEDIA_THUMB_SUFFIX: &str = ".thumb.png";

/// Canonical thumbnail sidecar path for `media_path` (the one pool
/// thumbnail-path entry point; there is deliberately no second
/// `thumbnail_sidecar_path` alias, since cache-path and sidecar-path
/// are the same concept here).
///
/// Convention, followed exactly from `crate::welcome::thumb_cache_path`:
/// the full media path with [`MEDIA_THUMB_SUFFIX`] appended to the
/// whole file name -- sibling to the media, never a cache directory,
/// and the extension is *appended*, not replaced, so the mapping is
/// collision-free for any file name, with or without an extension
/// (`a.b.C.MP4` -> `a.b.C.MP4.thumb.png`, `clip` -> `clip.thumb.png`).
/// The algorithm is duplicated inline rather than delegated because
/// `welcome.rs` is not editable in this change; keep the two in sync
/// (see [`MEDIA_THUMB_SUFFIX`]).
///
/// WARNING (format mismatch, encoder verdict above): despite the
/// `.png` suffix inherited from the welcome convention, a sidecar
/// written by [`generate_thumbnail_sidecar`] today contains
/// *headerless raw RGBA8 pixels*, not a PNG. Do not feed it to a PNG
/// decoder; read it only via [`load_thumbnail_rgba`] with the exact
/// dimensions used at generation time.
pub fn thumbnail_cache_path_for_media(media_path: &Path) -> PathBuf {
    let mut path = media_path.as_os_str().to_os_string();
    path.push(MEDIA_THUMB_SUFFIX);
    PathBuf::from(path)
}

/// Height paired with `width` for a generated thumbnail: a 16:9 frame,
/// `floor(width * 9 / 16)`, clamped to at least 1 (so `320 -> 180`,
/// matching `crate::welcome::THUMB_WIDTH` x `THUMB_HEIGHT`). Pure.
///
/// [`generate_thumbnail_sidecar`] takes only a width, and the preview
/// grab scales to the exact widthxheight it is given, so non-16:9
/// sources are *distorted* to 16:9 rather than letterboxed. Readers
/// must pair the generation width with this height (or the exact
/// height generation used) to load a sidecar back.
pub fn thumbnail_height_for_width(width: u32) -> u32 {
    // `width * 9` fits in `u64` for every `u32` width, and the result
    // (`<= (u32::MAX * 9) / 16`) always fits back in `u32`; the
    // `try_from` fallback is defensive only.
    let height = u64::from(width) * 9 / 16;
    u32::try_from(height).unwrap_or(u32::MAX).max(1)
}

/// Whether a thumbnail sidecar file exists for `media_path` (see
/// [`thumbnail_cache_path_for_media`]): the sidecar path exists as a
/// regular file. A directory (or anything else non-file) at the
/// sidecar path counts as absent. Like the welcome check this is
/// existence only -- it says nothing about the sidecar's contents or
/// dimensions; validate those via [`load_thumbnail_rgba`].
pub fn has_thumbnail_sidecar(media_path: &Path) -> bool {
    std::fs::metadata(thumbnail_cache_path_for_media(media_path))
        .is_ok_and(|metadata| metadata.is_file())
}

/// Load a thumbnail sidecar written by [`generate_thumbnail_sidecar`]:
/// the headerless raw RGBA8 file at `sidecar_path` (pass
/// [`thumbnail_cache_path_for_media`] of the media), row-major,
/// top-to-bottom, no padding -- exactly what the preview grab
/// returns. The file stores no dimensions, so `width`/`height` must
/// be the exact pair used at generation time (e.g. the generation
/// width plus [`thumbnail_height_for_width`]).
///
/// Returns the pixel bytes only when the file reads successfully and
/// is exactly `width * height * 4` bytes; a missing/unreadable file,
/// a zero or overflowing dimension pair, or any size mismatch
/// (truncated, stale, or generated at other dimensions) yields `None`.
///
/// The expected size is checked against `metadata` *before* the file
/// is read (R1/R8 of `JSON-LIMITS-AUDIT.md`), so a missing,
/// non-file (e.g. directory), or wrong-size sidecar — including an
/// oversize planted one — is rejected without materializing it. The
/// post-read length check is kept as a guard against the file
/// changing between the `metadata` check and the read.
pub fn load_thumbnail_rgba(sidecar_path: &Path, width: u32, height: u32) -> Option<Vec<u8>> {
    let expected = width.checked_mul(height)?.checked_mul(4)?;
    if expected == 0 {
        return None;
    }
    let metadata = std::fs::metadata(sidecar_path).ok()?;
    if !metadata.is_file() || metadata.len() != u64::from(expected) {
        return None;
    }
    let bytes = std::fs::read(sidecar_path).ok()?;
    (bytes.len() == expected as usize).then_some(bytes)
}

/// Grab one frame of `media_path` at `at_sec` and write it as a raw
/// RGBA thumbnail sidecar (see the format warning on
/// [`thumbnail_cache_path_for_media`]: headerless RGBA8 despite the
/// `.png` suffix, because this crate has no direct PNG-encoder
/// dependency). Returns the sidecar path written.
///
/// Frame size: `max_w` wide and [`thumbnail_height_for_width`]`(max_w)`
/// tall (16:9, matching the welcome screen's recommended 320x180), so
/// sources of another aspect ratio are distorted to 16:9 by the
/// grab's exact scale. Blocking (one ffmpeg spawn via
/// `crate::preview::grab_frame_rgba_with` at
/// `crate::preview::ffmpeg_path()`, with that grab's own timeout):
/// call from a worker thread, never the UI thread. For a request
/// captured before a pool switch, prefer
/// [`generate_thumbnail_sidecar_with_generation`] (fail-fast stale
/// check). Does not touch any
/// [`MediaItem`]: filling `MediaItem::thumb` needs an
/// `egui::Context` texture upload, which the app shell owns (it can
/// gate on [`has_thumbnail_sidecar`] and read via
/// [`load_thumbnail_rgba`]).
///
/// Errors (all before any spawn, except where noted): empty media
/// path; URL-like media path (see [`is_url_like_path`], T850/F1 --
/// defense in depth alongside the grab's protocol whitelist);
/// `max_w == 0`; `at_sec` negative or non-finite; dimensions whose
/// RGBA size overflows. Failures from ffmpeg itself (missing binary,
/// missing/undecodable media, a media file with no video stream)
/// propagate as `Err`, as do sidecar write failures. An existing
/// sidecar is overwritten in place (not atomically): failures before
/// the write leave it untouched, but a write that itself fails may
/// leave it truncated -- [`load_thumbnail_rgba`]'s exact-size check
/// is what keeps a truncated sidecar from being used.
pub fn generate_thumbnail_sidecar(
    media_path: &Path,
    at_sec: f64,
    max_w: u32,
) -> Result<PathBuf, String> {
    if media_path.as_os_str().is_empty() {
        return Err("thumbnail media path must not be empty".to_string());
    }
    if is_url_like_path(&media_path.to_string_lossy()) {
        return Err(format!(
            "refusing to grab a thumbnail from URL-like media path {}",
            media_path.display()
        ));
    }
    if max_w == 0 {
        return Err("thumbnail width must be > 0".to_string());
    }
    if !at_sec.is_finite() || at_sec < 0.0 {
        return Err(format!(
            "thumbnail time must be finite and >= 0, got {at_sec}"
        ));
    }
    let max_h = thumbnail_height_for_width(max_w);
    let expected = max_w
        .checked_mul(max_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            format!("thumbnail dimensions {max_w}x{max_h} overflow the RGBA size")
        })?;
    let ffmpeg = crate::preview::ffmpeg_path();
    let rgba =
        crate::preview::grab_frame_rgba_with(&ffmpeg, media_path, at_sec, max_w, max_h)?;
    // The grab already guarantees exactly `expected` bytes or an
    // `Err`; re-check so a future grab change cannot silently write a
    // sidecar [`load_thumbnail_rgba`] would reject as truncated.
    if rgba.len() != expected as usize {
        return Err(format!(
            "ffmpeg produced {} bytes for a {max_w}x{max_h} RGBA thumbnail, \
             expected {expected}",
            rgba.len()
        ));
    }
    let out_path = thumbnail_cache_path_for_media(media_path);
    std::fs::write(&out_path, &rgba).map_err(|error| {
        format!(
            "writing thumbnail sidecar {} failed: {error}",
            out_path.display()
        )
    })?;
    Ok(out_path)
}

/// [`generate_thumbnail_sidecar`] gated on a captured
/// [`GenerationToken`]: if `generation` does not match
/// `current_generation` (typically [`MediaPool::generation_token`]
/// captured at request time versus [`MediaPool::work_generation`]
/// re-read when the request is about to run), returns `Err` naming
/// the mismatch *before* any argument validation or ffmpeg spawn,
/// so a request
/// superseded by a welcome/media switch ([`MediaPool::advance_generation`]
/// / [`MediaPool::clear`]) costs nothing. A matching generation runs
/// the plain synchronous generate unchanged.
///
/// Honest scope: this is a fail-fast check at request time only.
/// The grab is blocking, so the generation may still advance *while
/// it runs*; the caller that applies the result (texture upload in
/// the app shell -- this file has no async thumbnail poll; the pool
/// panel's `thumb` slot stays `None`) must re-check
/// `generation.matches(pool.work_generation())` /
/// [`MediaPool::is_generation_current`] before using the sidecar,
/// exactly as [`MediaPool::poll_probe_results`] drops stale probes.
pub fn generate_thumbnail_sidecar_with_generation(
    media_path: &Path,
    at_sec: f64,
    max_w: u32,
    generation: GenerationToken,
    current_generation: u64,
) -> Result<PathBuf, String> {
    if !generation.matches(current_generation) {
        return Err(format!(
            "stale thumbnail generation {} (current {current_generation}); \
             refusing to generate a thumbnail superseded by a pool switch",
            generation.value()
        ));
    }
    generate_thumbnail_sidecar(media_path, at_sec, max_w)
}

// ---------------------------------------------------------------------------
// Thumbnail cache backend (MIGRATION 3.7.2, pure backend)
// ---------------------------------------------------------------------------
//
// Audit (T1741, read-only survey of the pre-existing support):
// - This file already had the T903 sibling sidecar convention above
//   (`thumbnail_cache_path_for_media`, `<media>.thumb.png` next to the
//   media, headerless raw RGBA8 despite the suffix) and its generator
//   (`generate_thumbnail_sidecar`, via `crate::preview`'s frame grab).
//   `MediaItem::thumb` is an `egui::TextureHandle` slot that stays
//   `None` (no producer fills it): at audit time the panel only printed
//   a `"[thumb]"` label when it was `Some`; since T1975 it paints the
//   texture instead (see `render_thumb_placeholder` /
//   `render_grid_thumb_box`), but it is still always `None` in practice.
// - `crate::preview` *does* have egui-texture-from-RGBA machinery --
//   `rgba_to_color_image` (-> `egui::ColorImage::from_rgba_unmultiplied`),
//   `grab_frame`/`grab_frame_rgba_with`, and `PreviewPane`'s upload
//   (`Context::load_texture` / `TextureHandle::set`) -- but it is wired
//   to the preview pane's own frame pump only. There is no frame grab
//   for pool items and nothing uploads a pool thumbnail into
//   `MediaItem::thumb`; that texture upload is an app-shell follow-up
//   and deliberately NOT done here (this section is pure backend:
//   paths, presets, and freshness only, no egui texture upload, no
//   spawn, no async).
// - `editor-core`'s `decode_args` has no thumbnail-specific builder;
//   the closest frame-extract builder is the one-shot raw-frame
//   `editor_core::decode_args::build_decode_args` (see the follow-up
//   spawn snippet on [`thumbnail_cache_path`]). It emits raw RGBA to
//   stdout, not a PNG file, and this crate still has no direct PNG
//   encoder dependency (the T903 verdict above), so generation into
//   the `.png` cache path remains a follow-up that must encode first.
//
// The cache below is a *separate* convention from the T903 sibling
// sidecar: a caller-supplied cache directory holding one file per
// (media, width), named by [`MediaId`] rather than by media file
// name, so renamed/moved sources keep a stable cache identity and
// several widths can coexist without collisions. Choosing/creating
// `cache_dir` is the caller's (app follow-up); nothing here creates
// directories or files.

/// Thumbnail widths (pixels) the cache is generated at, ascending:
/// a small list-row size, the default/welcome size, and a larger
/// preview size. Callers snap a display target to one of these with
/// [`nearest_thumbnail_width`] instead of generating arbitrary
/// widths, so the cache stays bounded to three files per medium.
pub const THUMBNAIL_WIDTHS: [u32; 3] = [160, 320, 640];

/// Width [`MediaPool::pool_thumbnail_requests`] asks for: the middle
/// preset (320), matching `crate::welcome::THUMB_WIDTH` and the
/// 320x180 size [`thumbnail_height_for_width`]/the sidecar generator
/// document. Kept as a named constant so the request width is
/// discoverable (and changeable in one place) rather than a literal
/// buried in the pool method.
pub const DEFAULT_THUMBNAIL_WIDTH: u32 = 320;

/// Snap a target display width to a [`THUMBNAIL_WIDTHS`] preset: the
/// smallest preset that is `>= target` (so a 200px slot never gets
/// the undersized 160px preset and upscales it), clamped to the
/// largest preset above the top end -- and to the smallest preset
/// for `target == 0` (there is no 0-width thumbnail). Pure and
/// total: every `u32` target maps to a preset, e.g. `0..=160 -> 160`,
/// `161..=320 -> 320`, `321.. -> 640`.
pub fn nearest_thumbnail_width(target: u32) -> u32 {
    THUMBNAIL_WIDTHS
        .iter()
        .copied()
        .find(|preset| *preset >= target)
        .unwrap_or(THUMBNAIL_WIDTHS[THUMBNAIL_WIDTHS.len() - 1])
}

/// Deterministic cache path of `media_id`'s thumbnail at `width`:
/// `cache_dir/thumb-{media_id:016x}-{width}.png` -- the id as 16
/// lowercase zero-padded hex digits (the same rendering as
/// [`MediaId`]'s `Display`), then the width as given. Pure: joins
/// the caller-supplied `cache_dir` (which this fn neither creates
/// nor checks) with that file name; the same inputs always produce
/// the same path on every platform.
///
/// `width` is recorded *verbatim*, not snapped: pass a
/// [`THUMBNAIL_WIDTHS`] preset (usually via
/// [`nearest_thumbnail_width`], as [`MediaPool::thumbnail_path_for`]
/// does), or the path faithfully names a non-preset width such as
/// `0`. Distinct `(media_id, width)` pairs never collide, and the
/// same media at several presets coexists in one cache directory.
///
/// Format note: the `.png` suffix is the intended on-disk format of
/// the follow-up generator, but no file is written by this backend.
/// Generation is a follow-up (worker-thread ffmpeg spawn, then a
/// PNG encode -- this crate has no PNG encoder dependency yet, see
/// the T903 verdict above); do NOT write the headerless raw RGBA
/// the frame grab produces straight into this `.png` path without
/// updating this note and the eventual loader together (the same
/// warning as [`thumbnail_cache_path_for_media`]'s sidecar).
/// Exact follow-up spawn shape, using the frame-extract builder
/// that exists in `editor-core` (`decode_args::build_decode_args`,
/// one-shot raw frame; there is no thumbnail-specific builder):
///
/// ```ignore
/// // Worker thread only (blocking spawn) -- follow-up, not done here:
/// let width = nearest_thumbnail_width(target_width);
/// let src = source.to_string_lossy(); // builder takes `src_path: &str`
/// let ffmpeg = crate::preview::ffmpeg_path();
/// let spec = editor_core::decode_args::DecodeSpec {
///     src_path: &src,
///     start_frame: 0,          // first frame; no -ss seek emitted
///     frame_rate: 1.0,         // unused while start_frame == 0
///     width: u64::from(width),
///     height: u64::from(thumbnail_height_for_width(width)),
///     rotation: 0,
///     quality: "preview",      // != "full": fast_bilinear scale
///     bit_depth: 8,            // -> `-pix_fmt rgba`
///     matrix: "bt709",
/// };
/// let argv = editor_core::decode_args::build_decode_args(&spec);
/// let output = std::process::Command::new(ffmpeg)
///     .args(&argv)
///     .stdin(std::process::Stdio::null())
///     .output()?; // .stdout: exactly width * height * 4 raw RGBA8
/// // Follow-up: PNG-encode `output.stdout`, write it to
/// // thumbnail_cache_path(cache_dir, &media_id, width) (create
/// // cache_dir first), gated on [`needs_thumbnail`] and, in the
/// // app shell, on the pool generation still being current.
/// ```
pub fn thumbnail_cache_path(cache_dir: &Path, media_id: &MediaId, width: u32) -> PathBuf {
    cache_dir.join(format!("thumb-{:016x}-{width}.png", media_id.0))
}

/// Whether the thumbnail candidate at `path` is fresh relative to
/// its source media at `source`: `path` exists as a regular file
/// and its modification time is `>=` the source's (an equal mtime
/// counts as fresh -- a thumbnail generated in the same coarse
/// timestamp tick as the source it was grabbed from is not stale).
/// Synchronous metadata checks only (`std::fs::metadata` +
/// `Metadata::modified` on both files); the contents are never
/// read, so a fresh-but-corrupt or wrong-size file still counts as
/// fresh here -- validating contents is the loader's job, as with
/// [`has_thumbnail_sidecar`].
///
/// Every failure is `false` (not fresh), in particular: a missing
/// thumbnail; a non-file (e.g. a directory) at `path`; a *missing
/// source* (freshness is meaningless without a source to compare
/// against, and a caller asking "can this be shown/regenerated?"
/// must not treat an orphan thumbnail as usable); and a metadata
/// error or an unavailable mtime on either side. Pure apart from
/// those two `stat`-equivalent lookups.
pub fn thumbnail_is_fresh(path: &Path, source: &Path) -> bool {
    let Ok(thumbnail_metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !thumbnail_metadata.is_file() {
        return false;
    }
    let Ok(source_metadata) = std::fs::metadata(source) else {
        return false;
    };
    match (thumbnail_metadata.modified(), source_metadata.modified()) {
        (Ok(thumbnail_modified), Ok(source_modified)) => {
            thumbnail_modified >= source_modified
        }
        _ => false,
    }
}

/// Whether the thumbnail at `path` needs (re)generation from
/// `source`: the exact negation of [`thumbnail_is_fresh`] -- the
/// thumbnail is missing, is a non-file, is older than the source,
/// or freshness cannot be established (missing source, metadata
/// error, unavailable mtime). Alias semantics are deliberate: this
/// is the name for the generation call site
/// (`if needs_thumbnail(&thumb, &source) { /* generate */ }`),
/// while `thumbnail_is_fresh` is the name for the display call site
/// (`if thumbnail_is_fresh(&thumb, &source) { /* show */ }`); the
/// two can never drift apart because one is defined as `!` the
/// other. Synchronous; see [`thumbnail_is_fresh`] for the rules.
pub fn needs_thumbnail(path: &Path, source: &Path) -> bool {
    !thumbnail_is_fresh(path, source)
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
/// Pure. (The rest of the probe-to-item mapping -- dimensions and
/// stream flags -- lives in [`apply_media_probe`].)
pub fn duration_from_probe(probe: &MediaProbe) -> Option<f64> {
    probe
        .duration
        .filter(|duration| duration.is_finite() && *duration >= 0.0)
}

/// Sanitize one probed dimension (`editor-core` reports `u64`) for
/// [`MediaItem`]'s `u32` fields: missing, zero, or too-large-for-`u32`
/// values become `None`. Pure.
fn sanitized_dimension(dimension: Option<u64>) -> Option<u32> {
    dimension
        .filter(|dimension| *dimension > 0)
        .and_then(|dimension| u32::try_from(dimension).ok())
}

/// Apply an `editor-core` [`MediaProbe`] to `item`. Duration keeps its
/// earlier behavior: a usable probed duration (see
/// [`duration_from_probe`]) replaces `item.duration_sec`; an
/// absent/unusable one leaves it untouched (keeps its earlier value).
/// Every other probed field is set from the probe on every apply --
/// overwrite semantics, including overwriting with `None` when the
/// probe lacks the value (no stale retention across re-probes):
/// `width`/`height` take the sanitized probe dimension (missing, zero,
/// or overflowing `u32` becomes `None`),
/// `has_video`/`has_audio` become
/// `Some(probe.has_video)` / `Some(probe.has_audio)`, and the carried
/// fields `pixel_aspect_ratio`, `sample_aspect_ratio`, `frame_rate`,
/// `video_codec`, `color_primaries`, `color_transfer`, `color_space`,
/// and `loudness` become the probe's values verbatim (the probe's
/// upstream gating -- frame-rate range, PAR not square, colour
/// `"unknown"`/`"unspecified"` dropped -- is trusted, not re-checked;
/// `Option<String>`s are cloned, the `f64`s and the `Copy`
/// `LoudnormStats` are copied). Non-probe fields (`path`, `name`,
/// `kind`, `tags`, `peaks`, `thumb`, `proxy_path`) are untouched.
/// `loudness` is carried through verbatim: this fn does not
/// measure it, but the background import probe attaches a measured
/// value to successful probes before sending them (see
/// [`attach_loudness`], T1970), so an applied import probe may
/// carry `Some(..)`; a probe from a parser-only or blocking path
/// carries `None`, and the app shell may still measure loudness
/// itself and re-apply such a probe. Applying a probe is a successful probe, so it also clears any
/// earlier [`MediaItem::probe_error`]. Pure and never panics.
pub fn apply_media_probe(item: &mut MediaItem, probe: &MediaProbe) {
    item.probe_error = None;
    if let Some(duration_sec) = duration_from_probe(probe) {
        item.duration_sec = Some(duration_sec);
    }
    item.width = sanitized_dimension(probe.width);
    item.height = sanitized_dimension(probe.height);
    item.has_video = Some(probe.has_video);
    item.has_audio = Some(probe.has_audio);
    item.pixel_aspect_ratio = probe.pixel_aspect_ratio;
    item.sample_aspect_ratio = probe.sample_aspect_ratio.clone();
    item.frame_rate = probe.frame_rate;
    item.video_codec = probe.video_codec.clone();
    item.color_primaries = probe.color_primaries.clone();
    item.color_transfer = probe.color_transfer.clone();
    item.color_space = probe.color_space.clone();
    item.loudness = probe.loudness;
}

/// Parse the whole probe out of `ffprobe`/`ffmpeg -i` stderr via
/// `editor-core` (`editor_core::probe::parse_ffmpeg_probe`, pure text
/// in/out -- running the stderr-leg program stays in
/// [`probe_with_program`]; the background thread's ffprobe JSON leg
/// instead spawns via editor-core's `run_ffprobe_json_with_timeout`).
/// Falls back to the pre-wiring local [`parse_duration_secs`] for the
/// duration only when editor-core yields no usable duration (the
/// fallback value is written into the returned probe), so duration
/// behavior on unparseable stderr is unchanged. Unparseable stderr
/// yields the default probe (no duration/dimensions/streams).
pub fn probe_from_stderr(stderr: &str) -> MediaProbe {
    let mut probe = editor_core::probe::parse_ffmpeg_probe(stderr);
    if duration_from_probe(&probe).is_none() {
        if let Some(duration) = parse_duration_secs(stderr) {
            probe.duration = Some(duration);
        }
    }
    probe
}

/// Parse a probe duration out of `ffprobe`/`ffmpeg -i` stderr via
/// `editor-core` (see [`probe_from_stderr`], which retains the whole
/// probe; this keeps the duration-only view). Falls back to the
/// pre-wiring local [`parse_duration_secs`] when editor-core yields
/// no usable duration, so behavior on unparseable stderr is unchanged
/// (`None`).
pub fn probe_duration_from_stderr(stderr: &str) -> Option<f64> {
    duration_from_probe(&probe_from_stderr(stderr))
}

/// Probe program candidates, in order: `OPENREEL_FFPROBE`,
/// `OPENREEL_FFPROBE_PATH`, `OPENREEL_FFMPEG`, `OPENREEL_FFMPEG_PATH`,
/// `OPENEDITOR_FFMPEG_PATH` (when set and non-empty), then bare
/// `"ffprobe"` and `"ffmpeg"` on `PATH`. This list is the stderr-leg
/// order verbatim; the background thread additionally derives an
/// ffprobe JSON candidate per entry (see
/// `ffprobe_candidate_for_program`) without changing this list.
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

/// argv for one probe of `path`: `-hide_banner` plus
/// `-protocol_whitelist file,pipe` before `-i <path>` (T850/F1), so
/// ffprobe/ffmpeg can only open local-file/pipe inputs, never a
/// network URL from a crafted project path. Shared by
/// [`probe_with_program`] (and therefore [`probe_duration_with_program`]
/// and the [`spawn_probe_thread`] background probes, which both go
/// through it) and directly by [`probe_with_program_timed`].
fn build_probe_args(path: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-hide_banner"),
        OsString::from("-protocol_whitelist"),
        OsString::from("file,pipe"),
        OsString::from("-i"),
        path.as_os_str().to_os_string(),
    ]
}

/// Why one probe-program attempt yielded no usable [`MediaProbe`],
/// distinguished so a background probe can surface a reason (see
/// [`ProbeResult::error`]) instead of collapsing both to `None`: the
/// program could not be spawned at all (`"could not run {program}: …"`),
/// or it ran but its output carried no usable signal (`"no probe data
/// from {program}"`; the exit status is ignored, as `ffmpeg -i` with
/// no output file means an error exit by design). A timed-out stderr
/// attempt ([`probe_with_program_timed`]) is likewise `NoSignal`
/// (`"probe timed out after …: {path}"`, naming the input path: the
/// program spawned and ran, so a timeout is never `SpawnFailed`).
/// `SkipLeg` is the
/// ffprobe-JSON-leg equivalent of "not attempted": the JSON runner
/// refuses a non-UTF-8 input before spawning (the stderr leg handles
/// such paths natively via `OsString`), so the leg is skipped
/// silently and never becomes the final probe error.
#[derive(Debug)]
enum ProbeAttemptFailure {
    SpawnFailed(String),
    NoSignal(String),
    SkipLeg,
}

/// Whether `probe` carries any usable signal: a usable duration, a
/// sanitized dimension, or a video/audio stream flag. Shared by both
/// background-probe legs (ffprobe JSON and stderr) so leg-switching
/// cannot change what counts as success (MEDIAPOOL-FFPROBE-SPEC
/// §2.4: e.g. a JSON `Ok` probe with only a duration passes, exactly
/// as the same probe parsed from stderr would).
fn probe_is_usable(probe: &MediaProbe) -> bool {
    duration_from_probe(probe).is_some()
        || sanitized_dimension(probe.width).is_some()
        || sanitized_dimension(probe.height).is_some()
        || probe.has_video
        || probe.has_audio
}

/// One [`probe_with_program`] attempt, retaining the failure reason
/// (see [`ProbeAttemptFailure`]) instead of collapsing it to `None`.
/// Unbounded (`Command::output`) and retained for the synchronous
/// blocking helpers ([`probe_with_program`], and through it
/// [`probe_blocking`]); the production background thread instead
/// uses the timed [`probe_with_program_timed`] (via
/// `probe_with_program_timed_production`) with
/// [`STDERR_PROBE_TIMEOUT`].
fn probe_with_program_attempt(
    program: &str,
    path: &Path,
) -> Result<MediaProbe, ProbeAttemptFailure> {
    let output = Command::new(program)
        .args(build_probe_args(path))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| {
            ProbeAttemptFailure::SpawnFailed(format!("could not run {program}: {error}"))
        })?;
    let probe = probe_from_stderr(&String::from_utf8_lossy(&output.stderr));
    if probe_is_usable(&probe) {
        Ok(probe)
    } else {
        Err(ProbeAttemptFailure::NoSignal(format!(
            "no probe data from {program}"
        )))
    }
}

/// Timeout enforced on the production stderr leg (background probe
/// thread) by [`probe_with_program_timed`] via the production
/// adapter: on expiry the runner kills the child and returns
/// `NoSignal` carrying `"probe timed out after …: {path}"` (the
/// program ran), so `probe_one_with` records it like any other
/// no-signal stderr failure and falls through to the next program.
///
/// Naming/value provenance: parity with [`FFPROBE_TIMEOUT`] -- the
/// same documented 30-second choice (T1536 for the JSON leg; this
/// stderr-leg constant is T1544). 30 s is generous for a `-i`
/// header probe while still bounding a hung/pathological
/// ffmpeg/ffprobe child on the worker thread. Only the production
/// background thread leg is bounded: the synchronous blocking
/// helpers (through `probe_with_program_attempt` /
/// [`probe_with_program`]) remain unbounded and stderr-only.
pub const STDERR_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Create a new temp file exclusively (`create_new` -- never
/// following a planted symlink/hardlink, never truncating stale
/// residue), retrying with the next candidate path from `path_fn`
/// on `AlreadyExists`, up to 16 attempts
/// (TIMED-TEMP-CLEANUP-AUDIT P-1/L-2). `path_fn` is called once per
/// attempt, so a caller's counter `fetch_add` inside it keeps
/// incrementing across retries. On ultimate failure the last
/// attempted path and its io error are returned so callers format
/// their existing temp-create error string unchanged. Local copy of
/// editor-core's `crate::ffmpeg::create_unique_temp` (this crate
/// cannot use that `pub(crate)` helper).
fn create_unique_temp<F>(
    mut path_fn: F,
) -> Result<(PathBuf, std::fs::File), (PathBuf, std::io::Error)>
where
    F: FnMut() -> PathBuf,
{
    let mut last_collision: Option<(PathBuf, std::io::Error)> = None;
    for _ in 0..16 {
        let path = path_fn();
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some((path, e));
            }
            Err(e) => return Err((path, e)),
        }
    }
    // Unreachable in practice (the loop's last iteration either
    // returns or records a collision); the fallback only satisfies
    // the return type without panicking.
    Err(last_collision.unwrap_or_else(|| {
        (
            path_fn(),
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "timed temp file: name space exhausted",
            ),
        )
    }))
}

/// Run one probe program against `path` with a timeout (T1544):
/// the timed counterpart of `probe_with_program_attempt` for the
/// production background thread. Same argv (`build_probe_args`),
/// same success gate (`probe_is_usable` over
/// [`probe_from_stderr`] -- `editor_core::probe::parse_ffmpeg_probe`
/// plus its local duration fallback, exactly as the unbounded
/// attempt parses), and same failure strings: a spawn failure is
/// `SpawnFailed("could not run {program}: {error}")` and a
/// ran-but-unusable probe is
/// `NoSignal("no probe data from {program}")` (exit status ignored,
/// as in the attempt). A timeout is
/// `NoSignal("probe timed out after {timeout:?}: {path}")` naming
/// the input -- the program spawned and ran, so never
/// `SpawnFailed` (mirroring the JSON leg's timeout classification,
/// but produced directly as an enum here; no classify step applies
/// to this leg). The program is named via `to_string_lossy()` so
/// those strings match the attempt's verbatim spelling exactly
/// (the attempt formatted its `&str` program directly; `display()`
/// would rewrite separators, e.g. forward slashes, on Windows).
///
/// Validation/spawn order (deliberately unlike editor-core's JSON
/// timed runner, following the existing attempt here): there is
/// NO `exists()` pre-check. The attempt had none -- existence is
/// determined by the spawn itself -- and bare program names
/// (`"ffmpeg"`/`"ffprobe"` from [`duration_probe_programs`]) must
/// resolve via `PATH`, which an `exists()` check on the bare path
/// (relative to the cwd) would wrongly reject. So:
///
/// 1. zero `timeout` -- immediate `NoSignal` before any spawn (and
///    before the temp file is created), rendering as
///    `"probe timed out after 0ns: {path}"`; this therefore takes
///    precedence over a spawn failure (missing program + zero
///    timeout is the timeout, not `SpawnFailed`);
/// 2. spawn -- stdin/stdout nulled (stdout unused: `ffmpeg -i`
///    writes probe info to stderr), stderr redirected to a
///    temporary file (below); a spawn/`try_wait` failure is
///    `SpawnFailed` with the attempt's `"could not run …"` shape.
///
/// The parent polls `try_wait` every 10 ms until
/// `Instant::now() + timeout` (`checked_add`, so a huge timeout
/// that would overflow `Instant` simply never expires). On expiry
/// the child is killed (plus a best-effort `wait`) and the
/// `NoSignal` timeout above is returned.
///
/// Pipe-deadlock mitigation: polling `try_wait` without draining
/// a piped stderr deadlocks once the child fills the OS pipe
/// buffer, and here stderr is the data channel (unlike the JSON
/// leg, where stdout is redirected). Stderr is therefore
/// redirected to a temporary file (`std::env::temp_dir()` joined
/// with `probe-stderr-t1544-{pid}-{counter}.txt`, counter from a
/// process-wide atomic inside this fn), which the child can fill
/// while the parent polls; stdout stays null. The temporary file
/// is deleted on every path after its creation (spawn failure,
/// `try_wait` failure, timeout kill, read failure, and success --
/// it is removed before parsing, so a no-signal parse leaves
/// nothing behind). Temporary-file create/read failures
/// (runner-local, before/without a usable signal) map to
/// `SpawnFailed` with the `"could not run {program}: …"` prefix.
/// Blocking; call only from a worker thread. No path panics.
pub fn probe_with_program_timed(
    program: &Path,
    path: &Path,
    timeout: Duration,
) -> Result<MediaProbe, ProbeAttemptFailure> {
    if timeout.is_zero() {
        return Err(ProbeAttemptFailure::NoSignal(format!(
            "probe timed out after {timeout:?}: {}",
            path.display()
        )));
    }

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    // Exclusive create with counter retry (TIMED-TEMP-CLEANUP-AUDIT
    // P-1/L-2): the closure's `fetch_add` runs once per attempt.
    let (temp_path, stderr_file) = create_unique_temp(|| {
        std::env::temp_dir().join(format!(
            "probe-stderr-t1544-{}-{}.txt",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    })
    .map_err(|(path, error)| {
        ProbeAttemptFailure::SpawnFailed(format!(
            "could not run {}: failed to create temporary probe stderr file {}: {error}",
            program.to_string_lossy(),
            path.display()
        ))
    })?;

    let mut child = match Command::new(program)
        .args(build_probe_args(path))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file))
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(ProbeAttemptFailure::SpawnFailed(format!(
                "could not run {}: {error}",
                program.to_string_lossy()
            )));
        }
    };

    let deadline = Instant::now().checked_add(timeout);
    let _status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                match deadline {
                    Some(deadline) if now >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_file(&temp_path);
                        return Err(ProbeAttemptFailure::NoSignal(format!(
                            "probe timed out after {timeout:?}: {}",
                            path.display()
                        )));
                    }
                    Some(deadline) => {
                        std::thread::sleep(Duration::from_millis(10).min(deadline - now));
                    }
                    None => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&temp_path);
                return Err(ProbeAttemptFailure::SpawnFailed(format!(
                    "could not run {}: {error}",
                    program.to_string_lossy()
                )));
            }
        }
    };

    let stderr_bytes = match std::fs::read(&temp_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(ProbeAttemptFailure::SpawnFailed(format!(
                "could not run {}: failed to read temporary probe stderr file {}: {error}",
                program.to_string_lossy(),
                temp_path.display()
            )));
        }
    };
    let _ = std::fs::remove_file(&temp_path);
    let probe = probe_from_stderr(&String::from_utf8_lossy(&stderr_bytes));
    if probe_is_usable(&probe) {
        Ok(probe)
    } else {
        Err(ProbeAttemptFailure::NoSignal(format!(
            "no probe data from {}",
            program.to_string_lossy()
        )))
    }
}

/// Production stderr-leg adapter for `probe_one_with`'s `ffmpeg_try`
/// seam ([`spawn_probe_thread`]): [`probe_with_program_timed`] with
/// [`STDERR_PROBE_TIMEOUT`], adapting the seam's `&str` program to
/// the timed runner's `&Path` (bare names resolve via `PATH` at
/// spawn, exactly as `probe_with_program_attempt` did). The
/// blocking helpers keep the unbounded attempt (see
/// [`probe_with_program`]).
fn probe_with_program_timed_production(
    program: &str,
    path: &Path,
) -> Result<MediaProbe, ProbeAttemptFailure> {
    probe_with_program_timed(Path::new(program), path, STDERR_PROBE_TIMEOUT)
}

/// Run one probe program against `path` (when `path` is a local file),
/// parse its stderr via `editor-core` (see [`probe_from_stderr`];
/// spawning the stderr leg stays here), and retain the whole
/// [`MediaProbe`]. Blocking; call only from a worker thread. The
/// exit status is ignored (`ffmpeg -i` with no output means an error
/// exit by design). Returns `None` for a missing program or when the
/// output carries no usable signal at all (no usable duration, no
/// sanitized dimension, and no video/audio stream), so callers
/// trying several programs in order move on to the next candidate
/// instead of settling for a garbage parse -- the same fallback role
/// the duration-only probe's `None` played. This blocking helper is
/// deliberately stderr-only (MEDIAPOOL-FFPROBE-SPEC §6.4) and
/// unbounded: the background thread instead goes through
/// `probe_one_with`, which tries the ffprobe JSON leg first and
/// the timed stderr attempt ([`probe_with_program_timed`] with
/// [`STDERR_PROBE_TIMEOUT`]) as its fallback leg, retaining *why*
/// each attempt failed. This helper (and the blocking helpers
/// through it) keeps the unbounded attempt above.
pub fn probe_with_program(program: &str, path: &Path) -> Option<MediaProbe> {
    probe_with_program_attempt(program, path).ok()
}

/// Run one probe program against `path` and keep only its duration
/// (see [`probe_with_program`]; behavior unchanged: a missing program
/// or an unparseable/absent Duration line yields `None`).
pub fn probe_duration_with_program(program: &str, path: &Path) -> Option<f64> {
    probe_with_program(program, path).and_then(|probe| duration_from_probe(&probe))
}

/// Blocking whole-probe probe trying [`duration_probe_programs`] in
/// order (see [`probe_with_program`]).
pub fn probe_blocking(path: &Path) -> Option<MediaProbe> {
    duration_probe_programs()
        .iter()
        .find_map(|program| probe_with_program(program, path))
}

/// Blocking duration probe trying [`duration_probe_programs`] in order.
pub fn probe_duration_blocking(path: &Path) -> Option<f64> {
    duration_probe_programs()
        .iter()
        .find_map(|program| probe_duration_with_program(program, path))
}

/// Map one `run_ffprobe_json_with_timeout` error string (the
/// production JSON runner; its not-found/spawn/nonzero/parse shapes
/// are shared with `run_ffprobe_json` in editor-core) onto the pool's
/// failure taxonomy (MEDIAPOOL-FFPROBE-SPEC §4.2): the runner's
/// not-found and spawn-failure shapes become `SpawnFailed` wrapped in
/// the pool's `"could not run {path}: …"` convention; a non-UTF-8 input
/// becomes `SkipLeg` (skipped silently -- the stderr leg handles such
/// paths); the timeout shape (`"ffprobe timed out after …: …"`, T1514)
/// becomes `NoSignal` carrying the runner's string -- explicitly, and
/// never `SpawnFailed`, because a timeout means the program spawned,
/// ran, and was killed at the deadline; every other runner error
/// (nonzero exit, invalid JSON, no streams) likewise becomes
/// `NoSignal` carrying the runner's string. Pure.
fn classify_ffprobe_json_error(ffprobe: &Path, error: &str) -> ProbeAttemptFailure {
    if error.starts_with("input path is not valid UTF-8") {
        ProbeAttemptFailure::SkipLeg
    } else if error.starts_with("ffprobe timed out after") {
        // Explicit timeout arm (T1514 shape): the string would also
        // fall through to the `NoSignal` default below, but pinning
        // it here keeps a timeout from ever being reclassified as
        // `SpawnFailed` -- the program ran.
        ProbeAttemptFailure::NoSignal(error.to_string())
    } else if error.starts_with("ffprobe not found")
        || error.starts_with("failed to run ffprobe")
    {
        ProbeAttemptFailure::SpawnFailed(format!(
            "could not run {}: {error}",
            ffprobe.display()
        ))
    } else {
        ProbeAttemptFailure::NoSignal(error.to_string())
    }
}

/// The ffprobe JSON candidate for one stderr-leg program, if any:
/// a ffprobe-named program (file stem `ffprobe`, e.g. from
/// `OPENREEL_FFPROBE`) nominates itself directly; an ffmpeg-like
/// program (file stem `ffmpeg`) nominates its sibling via
/// `editor_core::probe::sibling_ffprobe_path`. Both require a
/// non-empty directory component: a bare `"ffmpeg"`/`"ffprobe"`
/// would resolve the sibling relative to the current directory
/// rather than via `PATH`, which `run_ffprobe_json_with_timeout`'s
/// existence check cannot honor (spec §6.1), so bare names nominate
/// nothing and keep today's PATH-only stderr leg. Any other program name
/// nominates nothing. Pure path arithmetic; the candidate's
/// existence as a file is gated by the JSON runner attempt itself
/// (see `probe_ffprobe_json_real`). Matching on the file stem is
/// ASCII case-insensitive (`FFMPEG.EXE` counts), and the sibling's
/// extension is preserved verbatim by `sibling_ffprobe_path`.
fn ffprobe_candidate_for_program(program: &str) -> Option<PathBuf> {
    let program_path = Path::new(program);
    let stem = program_path.file_stem()?.to_str()?;
    let is_ffprobe = stem.eq_ignore_ascii_case("ffprobe");
    let is_ffmpeg = stem.eq_ignore_ascii_case("ffmpeg");
    if !is_ffprobe && !is_ffmpeg {
        return None;
    }
    let parent = program_path.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    if is_ffprobe {
        Some(program_path.to_path_buf())
    } else {
        Some(editor_core::probe::sibling_ffprobe_path(program_path))
    }
}

/// Timeout enforced on the production ffprobe JSON leg by
/// `editor_core::probe::run_ffprobe_json_with_timeout` (T1514),
/// via `probe_ffprobe_json_real`: on expiry the runner kills the
/// child and returns `"ffprobe timed out after …: …"`, which
/// `classify_ffprobe_json_error` maps to `NoSignal` (the program
/// ran), so `probe_one_with` falls through to the stderr leg.
///
/// Naming/value provenance: the MEDIAPOOL-FFPROBE-SPEC §3/§7
/// timeout follow-up names no constant or value, so this pool-side
/// name (`FFPROBE_TIMEOUT`) and 30-second value are the documented
/// choice here (T1536). 30 s is generous for a `-i` header probe
/// while still bounding a hung/pathological ffprobe child. The
/// production stderr leg is bounded separately by
/// [`STDERR_PROBE_TIMEOUT`] (same value, T1544); only the
/// synchronous blocking helpers remain unbounded -- see the module
/// doc.
pub const FFPROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Production ffprobe JSON attempt: gate on `ffprobe` being a file
/// (so a missing sibling costs no spawn and surfaces the runner's
/// not-found shape, which `probe_one_with` then falls through from),
/// then delegate to editor-core's timed
/// `run_ffprobe_json_with_timeout(ffprobe, path, FFPROBE_TIMEOUT)`
/// (T1514 runner; the spec §3/§7 timeout follow-up). The stderr
/// fallback leg is bounded by [`STDERR_PROBE_TIMEOUT`] via
/// `probe_with_program_timed_production` (see [`FFPROBE_TIMEOUT`]);
/// only the blocking helpers stay unbounded.
fn probe_ffprobe_json_real(ffprobe: &Path, path: &Path) -> Result<MediaProbe, String> {
    if !ffprobe.is_file() {
        return Err(format!("ffprobe not found: {}", ffprobe.display()));
    }
    editor_core::probe::run_ffprobe_json_with_timeout(ffprobe, path, FFPROBE_TIMEOUT)
}

/// Probe `path` by trying `programs` (the [`duration_probe_programs`]
/// list) in order, per program: first the ffprobe JSON leg when
/// `ffprobe_candidate_for_program` nominates a candidate (via
/// `ffprobe_try`), then -- on any JSON-leg failure -- the existing
/// stderr leg with the same program (`ffmpeg_try`, in production
/// `probe_with_program_timed_production` -- the timed attempt with
/// [`STDERR_PROBE_TIMEOUT`]). A usable JSON probe (see
/// `probe_is_usable`) short-circuits: `ffmpeg_try` is not called for
/// that program or any later one. A JSON `Ok` failing the usable
/// gate, and every JSON `Err` (classified by
/// `classify_ffprobe_json_error`; `SkipLeg` for non-UTF-8 inputs is
/// dropped silently), fall through to the same program's stderr leg.
///
/// The two `Fn` seams are the production runners by default
/// (`spawn_probe_thread` passes `probe_ffprobe_json_real` and
/// `probe_with_program_timed_production`); tests inject fakes, which replace
/// the real attempt wholesale -- including its `is_file` gate -- so
/// ordering/gating/fallback are pinned without a host ffprobe.
/// This fn itself does not measure loudness (injected fakes
/// therefore never spawn ffmpeg for it); [`spawn_probe_thread`]
/// attaches loudness to a successful probe afterwards (see
/// [`attach_loudness`], T1970).
///
/// Returns `(probe, error)`: `error` is `None` iff `probe` is
/// `Some`. On total failure the error text is exactly today's: the
/// preferred stderr-leg string (last no-signal over last spawn
/// failure, else `"no probe programs configured"`), because a
/// stderr attempt ran for every program whenever `programs` is
/// non-empty. Classified JSON-leg strings are recorded the same way
/// and surface only if no stderr failure was recorded at all. A
/// timed-out production stderr attempt arrives already as
/// `NoSignal` with its `"probe timed out after …: …"` string (no
/// classify step on this leg) and is recorded/preferred the same
/// way, so the timeout text can be the final error.
fn probe_one_with<Ffprobe, Ffmpeg>(
    programs: &[String],
    path: &Path,
    ffprobe_try: Ffprobe,
    ffmpeg_try: Ffmpeg,
) -> (Option<MediaProbe>, Option<String>)
where
    Ffprobe: Fn(&Path, &Path) -> Result<MediaProbe, String>,
    Ffmpeg: Fn(&str, &Path) -> Result<MediaProbe, ProbeAttemptFailure>,
{
    let mut probe: Option<MediaProbe> = None;
    let mut spawn_error: Option<String> = None;
    let mut no_signal_error: Option<String> = None;
    let mut json_spawn_error: Option<String> = None;
    let mut json_no_signal_error: Option<String> = None;
    for program in programs {
        if let Some(candidate) = ffprobe_candidate_for_program(program) {
            match ffprobe_try(&candidate, path) {
                Ok(found) if probe_is_usable(&found) => {
                    probe = Some(found);
                    break;
                }
                Ok(_) => {
                    json_no_signal_error = Some(format!(
                        "no probe data from {}",
                        candidate.display()
                    ));
                }
                Err(error) => match classify_ffprobe_json_error(&candidate, &error) {
                    ProbeAttemptFailure::SpawnFailed(classified) => {
                        json_spawn_error = Some(classified);
                    }
                    ProbeAttemptFailure::NoSignal(classified) => {
                        json_no_signal_error = Some(classified);
                    }
                    ProbeAttemptFailure::SkipLeg => {}
                },
            }
        }
        match ffmpeg_try(program, path) {
            Ok(found) => {
                probe = Some(found);
                break;
            }
            Err(ProbeAttemptFailure::SpawnFailed(error)) => {
                spawn_error = Some(error);
            }
            Err(ProbeAttemptFailure::NoSignal(error)) => {
                no_signal_error = Some(error);
            }
            // SkipLeg (MEDIAPOOL-FFPROBE-SPEC §4.2): silently skip
            // this leg/program -- record no error and let the loop
            // fall through to the next program, exactly like the
            // JSON leg above. The production stderr attempt never
            // yields it (spawn/no-signal only); an injected fake
            // returning it is likewise dropped.
            Err(ProbeAttemptFailure::SkipLeg) => {}
        }
    }
    let error = if probe.is_some() {
        None
    } else if let Some(error) = no_signal_error {
        Some(error)
    } else if let Some(error) = spawn_error {
        Some(error)
    } else if let Some(error) = json_no_signal_error {
        Some(error)
    } else if let Some(error) = json_spawn_error {
        Some(error)
    } else {
        Some("no probe programs configured".to_string())
    };
    (probe, error)
}

/// Result of one background probe (`probe: None` = probe failed).
/// Carries the whole editor-core [`MediaProbe`] (duration,
/// dimensions, and stream flags) instead of a pre-extracted duration,
/// so [`MediaPool::poll_probe_results`] can map it onto the item via
/// [`apply_media_probe`]. `error` carries *why* the probe failed
/// (`"could not run {program}: …"` for a spawn failure, `"no probe
/// data from {program}"` for a program that ran but yielded no usable
/// signal, `"could not start probe thread: …"` when the worker thread
/// itself could not be spawned); it is `None` on success. Poll applies
/// it to [`MediaItem::probe_error`] only when `probe` is `None`.
/// No `PartialEq`: `MediaProbe` has none.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub id: MediaId,
    pub path: PathBuf,
    pub probe: Option<MediaProbe>,
    pub error: Option<String>,
}

/// Channel envelope pairing one [`ProbeResult`] with the
/// [`GenerationToken`] captured when its probe was requested (see
/// [`MediaPool::request_probes_with`]). Deliberately private: the
/// probe channel fields are private, so this wrapper is invisible
/// outside the pool, and [`ProbeResult`]'s public shape stays
/// unchanged (no new field for external literal constructors to
/// supply). [`MediaPool::poll_probe_results`] drops envelopes whose
/// generation no longer matches the pool's current one.
#[derive(Debug, Clone)]
struct ProbeEnvelope {
    generation: GenerationToken,
    result: ProbeResult,
}

/// Measure loudness onto an already-parsed probe (T1970 carry-
/// through of T1964's `MediaProbe::loudness` / [`MediaItem::loudness`]
/// field): run editor-core's timed loudnorm pass
/// (`editor_core::audio_probe::measure_loudnorm_timed`) on
/// `program`/`path` and store the result in `probe.loudness`.
///
/// This crate keeps the probe it already spawned and parsed (the
/// ffprobe-JSON leg / its own timed stderr leg via
/// [`probe_one_with`]) rather than calling
/// `editor_core::probe::probe_with_loudness`, which would spawn a
/// second `ffmpeg -i` and replace this probe with its own re-parse;
/// only the loudnorm pass is added here, mirroring that runner's
/// plain (non-strict) variant.
///
/// Budget: computed only after the probe has parsed, from
/// `probe.duration` (unknown before probing), exactly as
/// editor-core's `probe_with_loudness_inner` does -- those
/// `editor_core::ffmpeg` helpers/constants are `pub`, so the
/// mirror is verbatim: `effective_timeout(scaled_timeout(
/// LOUDNORM_BASE_TIMEOUT, LOUDNORM_PER_MEDIA_MINUTE, probe.duration,
/// LOUDNORM_TIMEOUT_CAP), runner_timeout_override())` (30 s +
/// 6 s/media-minute clamped to the 1800 s cap; a `None` /
/// non-finite / `<= 0` duration yields the cap; the
/// `OPENREEL_RUNNER_TIMEOUT_SECS` override replaces the computed
/// budget when set).
///
/// Plain semantics (deliberate, as in `probe_with_loudness`): any
/// loudnorm failure -- `program` failing the runner's `exists()`
/// pre-check (a missing program, or a bare `"ffmpeg"` that only
/// `PATH` could find; callers pass a resolved path, see
/// [`loudness_ffmpeg_program`]), a non-UTF-8 `path`, a spawn
/// failure, a timeout at the scaled budget, a nonzero exit, or no
/// parseable summary (e.g. media with no audio stream) -- leaves
/// `probe.loudness` untouched (`None` for a fresh parser probe)
/// and never fails or discards the probe, so an import probe
/// cannot fail on the loudness leg. Never panics. Blocking; call
/// only from the probe worker thread ([`spawn_probe_thread`]) --
/// the synchronous blocking helpers deliberately keep no loudness
/// leg.
pub(crate) fn attach_loudness(probe: &mut MediaProbe, program: &Path, path: &Path) {
    let timeout = editor_core::ffmpeg::effective_timeout(
        editor_core::ffmpeg::scaled_timeout(
            editor_core::ffmpeg::LOUDNORM_BASE_TIMEOUT,
            editor_core::ffmpeg::LOUDNORM_PER_MEDIA_MINUTE,
            probe.duration,
            editor_core::ffmpeg::LOUDNORM_TIMEOUT_CAP,
        ),
        editor_core::ffmpeg::runner_timeout_override(),
    );
    if let Ok(stats) =
        editor_core::audio_probe::measure_loudnorm_timed(program, path, timeout)
    {
        probe.loudness = Some(stats);
    }
}

/// The ffmpeg sibling of an ffprobe path, mirroring
/// `editor_core::probe::sibling_ffprobe_path` reciprocally: the
/// file name is replaced with `ffmpeg` plus the input's last
/// extension verbatim (`foo/ffprobe.EXE` yields `foo/ffmpeg.EXE`,
/// `foo/ffprobe.tar.gz` yields `foo/ffmpeg.gz`), else the platform
/// executable suffix (`.exe` on Windows, nothing elsewhere, so
/// `foo/ffprobe` yields `foo/ffmpeg.exe` on Windows and
/// `foo/ffmpeg` elsewhere). Pure path arithmetic; no existence
/// check (the caller gates on `is_file`).
fn sibling_ffmpeg_path(ffprobe: &Path) -> PathBuf {
    let mut file_name = OsString::from("ffmpeg");
    match ffprobe.extension() {
        Some(extension) => {
            file_name.push(".");
            file_name.push(extension);
        }
        None if cfg!(windows) => file_name.push(".exe"),
        None => {}
    }
    ffprobe.with_file_name(&file_name)
}

/// Resolve the ffmpeg program to measure loudness with for one
/// background probe over `programs` (the [`duration_probe_programs`]
/// list), or `None` when no ffmpeg can be resolved (the caller
/// then skips the loudness leg and the probe keeps
/// `loudness: None`):
///
/// - Scanning `programs` in order: an ffmpeg-stem program
///   (ASCII-case-insensitive, so `FFMPEG.EXE` counts) that is an
///   existing file wins directly; an ffprobe-stem program with a
///   non-empty directory component nominates its sibling ffmpeg
///   ([`sibling_ffmpeg_path`]) when that sibling is a file (the
///   usual pairing behind a successful ffprobe-JSON probe). Bare
///   names nominate nothing in this scan -- a bare `"ffprobe"`
///   would resolve its sibling relative to the current directory
///   rather than via `PATH` (the same parent rule as
///   [`ffprobe_candidate_for_program`]), and a bare `"ffmpeg"` is
///   not an existing file relative to the current directory --
///   so both fall through to the resolver below. Any other stem
///   nominates nothing.
/// - Fallback: `editor_core::audio_probe::resolve_ffmpeg_program(None)`
///   -- the ffmpeg env chain (`OPENREEL_FFMPEG`,
///   `OPENREEL_FFMPEG_PATH`, `OPENEDITOR_FFMPEG_PATH`, held to the
///   existing-file rule), then a `PATH` search for `ffmpeg`.
///   Configured-but-missing env values are an `Err` inside the
///   resolver (no fall-through), mapped here to `None`.
///
/// Pure path arithmetic plus filesystem/resolver existence checks;
/// never panics.
fn loudness_ffmpeg_program(programs: &[String]) -> Option<PathBuf> {
    for program in programs {
        let program_path = Path::new(program);
        let stem = match program_path.file_stem().and_then(|stem| stem.to_str()) {
            Some(stem) => stem,
            None => continue,
        };
        if stem.eq_ignore_ascii_case("ffmpeg") && program_path.is_file() {
            return Some(program_path.to_path_buf());
        }
        if stem.eq_ignore_ascii_case("ffprobe") {
            let has_parent = match program_path.parent() {
                Some(parent) => !parent.as_os_str().is_empty(),
                None => false,
            };
            if has_parent {
                let sibling = sibling_ffmpeg_path(program_path);
                if sibling.is_file() {
                    return Some(sibling);
                }
            }
        }
    }
    editor_core::audio_probe::resolve_ffmpeg_program(None).ok()
}

/// Spawn a named background thread that probes `programs` in order for
/// `id`/`path` and reports exactly one [`ProbeResult`] on `tx`. The
/// worker is `probe_one_with` over the production runners: per
/// program it tries the ffprobe JSON leg first when a candidate
/// exists (ffprobe-named program directly, or the sibling ffprobe
/// beside an ffmpeg-like program, file-gated inside
/// `probe_ffprobe_json_real`; both production legs are bounded --
/// JSON by [`FFPROBE_TIMEOUT`], stderr by [`STDERR_PROBE_TIMEOUT`]
/// via `probe_with_program_timed_production` -- see the module
/// doc), falling
/// through to the existing stderr leg with the same program on any
/// JSON-leg failure. On success (T1970) the worker then attaches
/// loudness to the probe before sending it: the ffmpeg program is
/// resolved by [`loudness_ffmpeg_program`] from the same
/// `programs` list and [`attach_loudness`] runs the plain
/// duration-scaled `measure_loudnorm_timed` pass on it -- a
/// loudness failure (or no resolvable ffmpeg) leaves
/// `loudness: None` and the probe is still reported as success;
/// the envelope is simply delayed by that one bounded pass.
/// On failure the result carries a reason in
/// [`ProbeResult::error`] instead of a bare `probe: None`: a program
/// that ran but produced no usable data (`"no probe data from
/// {program}"`) is reported in preference to a spawn failure
/// (`"could not run {program}: …"`) -- it is the more informative
/// reason (the program exists; the file yielded nothing) -- and only
/// when no program ran at all does the spawn failure surface; these
/// stderr-leg strings remain the total-failure text exactly as
/// before the JSON leg existed, save that a timed-out stderr
/// attempt now surfaces its `"probe timed out after …: …"`
/// `NoSignal` string instead of blocking the worker. Success
/// reports `error: None`. A
/// thread-spawn failure reports `probe: None` with a
/// `"could not start probe thread: …"` reason instead (a send on a
/// disconnected channel is simply dropped, as before). Every report
/// is wrapped in a [`ProbeEnvelope`] tagged with `generation` (the
/// pool generation captured at request time), so the poll can drop
/// it if the generation has since advanced; both probe legs (and,
/// on success, the loudness attach) run inside this one worker
/// before the single send, so exactly one envelope is reported
/// per item.
fn spawn_probe_thread(
    tx: Sender<ProbeEnvelope>,
    generation: GenerationToken,
    id: MediaId,
    path: PathBuf,
    programs: Vec<String>,
) {
    let thread_path = path.clone();
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("media-pool-probe".to_string())
        .spawn(move || {
            let (mut probe, error) = probe_one_with(
                &programs,
                &thread_path,
                probe_ffprobe_json_real,
                probe_with_program_timed_production,
            );
            // T1970 loudness leg (plain semantics, see
            // `attach_loudness`): measure onto the successful probe
            // here, at the spawn site, before the envelope is sent,
            // so `apply_media_probe` carries the value through
            // (T1964). No resolvable ffmpeg, or any measure failure,
            // leaves `loudness` as `None` and the success intact.
            if let Some(probe) = probe.as_mut() {
                if let Some(program) = loudness_ffmpeg_program(&programs) {
                    attach_loudness(probe, &program, &thread_path);
                }
            }
            let _ = thread_tx.send(ProbeEnvelope {
                generation,
                result: ProbeResult {
                    id,
                    path: thread_path,
                    probe,
                    error,
                },
            });
        });
    if let Err(error) = spawned {
        let _ = tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id,
                path,
                probe: None,
                error: Some(format!("could not start probe thread: {error}")),
            },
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

/// Compact `m:ss.t` duration chip for one pooled item (T2298,
/// parity item 7): minutes unpadded, seconds zero-padded to two
/// digits, one decimal place. Returns `None` for `None`,
/// non-finite, or `<= 0.0` input -- an unknown duration renders
/// nothing, never a faked `0:00.0` placeholder. Pure; distinct
/// from [`format_duration`] (`MM:SS.cc` / `H:MM:SS.cc`, `--:--`
/// for invalid input), which the probe-status label still uses.
///
/// Rounding is pinned: the duration is first rounded to the
/// nearest tenth of a second (half away from zero, via
/// `f64::round`) and only then decomposed into minutes/seconds
/// and rendered with `format!("{}:{:04.1}", mins, secs)`, so a
/// rounding carry propagates instead of producing `0:60.0`:
/// `59.95 -> "1:00.0"` and `9.96 -> "0:10.0"`. A positive
/// duration below half a tenth (`0.04`) therefore formats as
/// `Some("0:00.0")`. Hours are deliberately not special-cased:
/// `3600.0 -> "60:00.0"` (minutes keep counting past 59). A
/// finite duration so large that its tenth-count overflows
/// `u64` also yields `None` rather than a saturating cast.
pub fn format_media_duration(duration_sec: Option<f64>) -> Option<String> {
    let duration_sec = duration_sec.filter(|d| d.is_finite() && *d > 0.0)?;
    let total_tenths = (duration_sec * 10.0).round();
    if !total_tenths.is_finite() || total_tenths > u64::MAX as f64 {
        return None;
    }
    let total_tenths = total_tenths as u64;
    let mins = total_tenths / 600;
    let secs = (total_tenths % 600) as f64 / 10.0;
    Some(format!("{mins}:{secs:04.1}"))
}

/// Short probe-status label for one pooled item, for the panel row.
/// Pure. A known duration wins and is shown in the existing
/// [`format_duration`] style (the style the panel already used, so
/// known durations look unchanged); otherwise a recorded
/// [`MediaItem::probe_error`] shows the short `"probe failed"` (the
/// full reason stays in `probe_error` for detail/tooltips); otherwise
/// `"unknown duration"`. The in-flight state cannot be decided from
/// the item alone -- see [`probe_status_label_for`].
pub fn probe_status_label(item: &MediaItem) -> String {
    if let Some(duration_sec) = item.duration_sec {
        return format_duration(duration_sec);
    }
    if item.probe_error.is_some() {
        return "probe failed".to_string();
    }
    "unknown duration".to_string()
}

/// [`probe_status_label`] for a pooled item, additionally aware of the
/// pool's in-flight probes: an item with no known duration whose id is
/// in the pool's pending set shows `"probing…"`. A known duration
/// still wins (as in the panel's previous inline match), and a
/// recorded [`MediaItem::probe_error`] shows once the probe is no
/// longer pending. Pure.
pub fn probe_status_label_for(pool: &MediaPool, item: &MediaItem) -> String {
    if item.duration_sec.is_none() && pool.probe_pending.contains(&item.id) {
        return "probing…".to_string();
    }
    probe_status_label(item)
}

// ---------------------------------------------------------------------------
// Panel affordance text (pure, T2231; audit T2206 findings 1, 4, 6, 9)
// ---------------------------------------------------------------------------

/// Guidance for the empty pool (T2231, audit finding 1): names the
/// two real import affordances -- the panel's "Import media" button
/// and OS drag-and-drop, which the app shell handles window-wide in
/// the editor (`app.rs` `handle_dropped_files` polling
/// `RawInput::dropped_files` into [`MediaPool::add_dropped_files`];
/// verified read-only for T2231, which is why this says "drop ...
/// here" rather than naming an unimplemented panel drop target).
/// Pure.
fn empty_pool_guidance() -> &'static str {
    "No media imported yet — click Import media or drag and drop files here."
}

/// Guidance for a non-empty pool whose search/bin filters hide every
/// item (T2231, audit finding 1). The panel pairs it with a "Clear"
/// button when the search query is non-blank (see
/// [`MediaPool::show_panel`]). Pure.
fn filtered_empty_guidance() -> &'static str {
    "No media matches filter."
}

/// Hover text identifying one pooled item (T2231, audit finding 9
/// partial): the display [`MediaItem::name`] plus the full
/// [`MediaItem::path`] display, so same-named files from different
/// folders are distinguishable. Used on the thumbnail slot and the
/// name label in both list rows and grid cells. Pure.
fn media_item_hover_text(item: &MediaItem) -> String {
    format!("{}\n{}", item.name, item.path.display())
}

/// Hover text for an item's "Add to timeline" button (T2231, audit
/// finding 4). The wording matches the verified app-side handler
/// (`app.rs` `add_pool_item`, read-only for T2231): the clip is
/// appended at the end of the timeline (not at the playhead), using
/// the probed duration when it is finite and positive and a 5-second
/// clip otherwise (unprobed, failed, or non-positive/non-finite
/// duration -- the same fallback
/// [`DEFAULT_MEDIA_CLIP_DURATION_SEC`] documents for
/// [`media_item_to_timeline_clip`]). Pure.
fn add_to_timeline_hover_text(item: &MediaItem) -> String {
    match item.duration_sec.filter(|d| d.is_finite() && *d > 0.0) {
        Some(duration) => format!(
            "Add this file to the timeline at the end (probed duration {duration:.2}s)"
        ),
        None => {
            "Add this file to the timeline at the end (duration unknown — adds a 5s clip)"
                .to_string()
        }
    }
}

/// Status text for one "New bin" creation attempt (T2231, audit
/// finding 6): `created` is whether
/// [`MediaPool::create_bin_from_new_bin_name`] returned `Some`.
/// Creation can only fail for a blank-after-trim name or a
/// case-insensitive duplicate (see [`MediaPool::create_bin`]), so a
/// non-blank rejection is reported as a duplicate. Pure; the panel
/// stores the result in [`MediaPool::bin_status`] instead of
/// discarding the outcome silently.
fn new_bin_status_text(attempted_name: &str, created: bool) -> String {
    let name = attempted_name.trim();
    if created {
        format!("Created bin \"{name}\"")
    } else if name.is_empty() {
        "Bin name required".to_string()
    } else {
        format!("Bin \"{name}\" already exists")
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

// ---------------------------------------------------------------------------
// Per-item context menu (T2290, audit T2206): pure gating + plumbing note
// ---------------------------------------------------------------------------
//
// Action plumbing (verified read-only for T2290): [`MediaPool::show_panel`]
// returns `Vec<MediaPoolAction>`; the app shell stores it and dispatches
// only `AddToTimeline` (`app.rs`, the `pool_actions` loop calling
// `add_pool_item`). The row/cell "Add to timeline" button and the context
// menu therefore share that same returned-actions path (see
// [`MediaPool::render_item_context_menu`]). Remove-from-pool and reveal
// are deliberately *not* new `MediaPoolAction` variants: both backends
// live in this file ([`MediaPool::remove`] / [`reveal_media_path`]), so
// the panel collects them in pending vecs inside the scroll closure and
// applies them after it returns -- the exact deferred pattern the list
// rows already use for bin assignments (`pending_bin_assignments` ->
// [`MediaPool::assign_to_bin`] after the scroll area) -- rather than
// mutating the pool while `visible` borrows its items during render, and
// rather than emitting actions the app's `if let AddToTimeline` loop
// would silently drop. No confirmation step: removing a pool entry only
// drops pool/probe/bin bookkeeping (the file on disk is untouched, the
// same no-confirmation precedent as the bins row's "x" delete), and no
// backend refuses it (see [`context_menu_actions_for`]).

/// Which entries the per-item context menu
/// ([`MediaPool::render_item_context_menu`]) shows for one item; see
/// [`context_menu_actions_for`]. Pure value type: no egui, no I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaItemContextMenuActions {
    /// "Add to timeline" -- always shown (mirrors the always-rendered
    /// per-item button in both layouts).
    pub add_to_timeline: bool,
    /// "Remove from pool" -- always shown (the backend never refuses;
    /// see [`context_menu_actions_for`]).
    pub remove_from_pool: bool,
    /// "Reveal in file explorer" -- shown only for a plausible local
    /// file path; see [`context_menu_actions_for`].
    pub reveal_in_explorer: bool,
}

/// Which context-menu entries to show for `item` (T2290). Pure: reads
/// only `item`'s fields.
///
/// - Add to timeline: always. Both layouts always render the button
///   for every kind/duration state, so the menu entry never gates.
/// - Remove from pool: always. The backend [`MediaPool::remove`] only
///   retains other items and prunes the removed id's probe/bin
///   bookkeeping; it never refuses -- in particular it cannot refuse
///   an item a timeline clip still uses, because the pool has no
///   timeline knowledge and a clip made by the app's `add_pool_item`
///   copies the item's path/name/duration at add time. Removing the
///   pool entry therefore leaves existing clips (and the file on
///   disk) intact, so there is no referenced-item gate to mirror.
/// - Reveal in file explorer: only when `item.path` is a non-empty,
///   non-URL-like local path (see [`is_url_like_path`]). The opener
///   helper itself exists crate-wide (`pub fn reveal_media_path` in
///   this file, delegating to `crate::render_cache_panel`), so the
///   entry is offered and any runtime failure (missing file,
///   unsupported platform/Android) is applied after the scroll area
///   and surfaced verbatim in [`MediaPool::item_action_status`], the
///   same status pattern as [`MediaPool::bin_status`].
pub fn context_menu_actions_for(item: &MediaItem) -> MediaItemContextMenuActions {
    MediaItemContextMenuActions {
        add_to_timeline: true,
        remove_from_pool: true,
        reveal_in_explorer: !item.path.as_os_str().is_empty()
            && !is_url_like_path(&item.path.to_string_lossy()),
    }
}

/// Placeholder picker for the panel: imports nothing. Use it as the
/// body of the dialog closure until a real multi-select picker is
/// wired in.
pub fn pick_files_stub() -> Vec<PathBuf> {
    Vec::new()
}

/// One flat media bin/folder in the pool (MIGRATION 3.7.1 partial):
/// runtime [`MediaPool`] organization only -- unlike
/// `crate::model::MediaBin` (the serialized project type) this
/// pool-local type carries just the stable `id` and display `name`:
/// no parent/nesting and no project-JSON persistence (the pool itself
/// is not serializable; mapping bins onto the project model is a
/// later integrator step). `id` is generated by
/// [`MediaPool::create_bin`] (deterministic `"bin-{n}"`) and is never
/// reused within a pool for a different bin; `name` is stored trimmed
/// and is unique among the pool's bins case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaBin {
    pub id: String,
    pub name: String,
}

/// Case-insensitive bin-name equality (both sides lowercased, as for
/// the pool's name ordering; covers ASCII names too). Pure.
fn bin_names_equal(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

/// Panel view mode for [`MediaPool::show_panel`] (T1768,
/// AUDIT-MEDIA-37 §3.7.1; the web `AssetsPanel` large/small/list
/// views): the one-row-per-item list, or a grid of thumbnail cells at
/// a large or small size (see [`cell_size`] / [`grid_columns`]).
///
/// Plain runtime UI state like the rest of the panel state: the pool
/// itself is not serializable (it owns an mpsc receiver; see
/// [`MediaPool`]), so this enum deliberately carries no serde derive
/// and nothing persists it to project JSON. [`Self::default`] is
/// [`Self::List`], preserving the pre-existing row rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MediaPoolViewMode {
    /// One horizontal row per item (the original panel rendering).
    #[default]
    List,
    /// Grid of large cells, [`GRID_LARGE_CELL_SIZE`] wide.
    GridLarge,
    /// Grid of small cells, [`GRID_SMALL_CELL_SIZE`] wide.
    GridSmall,
}

/// Cell width (points) of a [`MediaPoolViewMode::GridLarge`] cell:
/// the thumbnail placeholder box and cell content are laid out this
/// wide in large-grid mode.
pub const GRID_LARGE_CELL_SIZE: f32 = 160.0;

/// Cell width (points) of a [`MediaPoolViewMode::GridSmall`] cell;
/// see [`GRID_LARGE_CELL_SIZE`].
pub const GRID_SMALL_CELL_SIZE: f32 = 96.0;

/// Spacing (points) between grid cells in [`MediaPool::show_panel`]'s
/// egui grid, on both axes (T2354, T2206 finding 3): the single
/// source for the `.spacing([GRID_SPACING, GRID_SPACING])` layout
/// below and for the spacing term in [`grid_columns_for_width`], so
/// the column count can never drift from the gap the grid actually
/// lays out. N columns need `N * cell + (N - 1) * GRID_SPACING`
/// points of width.
pub const GRID_SPACING: f32 = 8.0;

impl MediaPoolViewMode {
    /// Every [`MediaPoolViewMode`] variant, in declaration order, for
    /// building a view selector (the panel's toggle iterates the
    /// modes with [`Self::label`]).
    pub const ALL: [Self; 3] = [Self::List, Self::GridLarge, Self::GridSmall];

    /// Label for this mode's entry in the panel's view toggle:
    /// `"List"` / `"Large grid"` / `"Grid"` (the small grid is the
    /// plain "Grid"; the toggle order is List, Grid, Large grid).
    pub fn label(self) -> &'static str {
        match self {
            Self::List => "List",
            Self::GridLarge => "Large grid",
            Self::GridSmall => "Grid",
        }
    }

    /// Whether this mode renders items as grid cells (either size)
    /// rather than list rows. Pure.
    pub fn is_grid(self) -> bool {
        matches!(self, Self::GridLarge | Self::GridSmall)
    }
}

/// Cell width in points for `mode`'s grid rendering
/// ([`GRID_LARGE_CELL_SIZE`] / [`GRID_SMALL_CELL_SIZE`]). List mode
/// has no grid cells and yields `0.0` -- callers must not divide by
/// the result without checking [`MediaPoolViewMode::is_grid`] (or
/// use [`grid_columns`], which handles list mode). Pure and total.
pub fn cell_size(mode: MediaPoolViewMode) -> f32 {
    match mode {
        MediaPoolViewMode::List => 0.0,
        MediaPoolViewMode::GridLarge => GRID_LARGE_CELL_SIZE,
        MediaPoolViewMode::GridSmall => GRID_SMALL_CELL_SIZE,
    }
}

/// Number of columns of `cell_width`-point cells (separated by
/// `spacing`-point gaps, as in the egui grid's
/// `.spacing([GRID_SPACING, GRID_SPACING])`) that fit in
/// `available_width` points: `max(1, floor((available_width +
/// spacing) / (cell_width + spacing)))` (T2354, T2206 finding 3).
/// N such columns occupy `N * cell_width + (N - 1) * spacing`
/// points, so this is exactly the largest N that fits; the
/// `+ spacing` on both sides is the usual "trailing gap does not
/// count after the last column" accounting, not a phantom column.
///
/// Pure and total, clamped to a minimum of 1 so a narrow panel
/// still shows one column. Degenerate inputs all yield 1: a
/// non-finite or non-positive `available_width`, a non-finite or
/// non-positive `cell_width` (the explicit zero-cell guard), and a
/// non-finite or negative `spacing`.
///
/// `available_width < cell_width` also yields 1 (the `max(1, …)`
/// clamp): a single fixed-width cell is then wider than the
/// panel, so that one column unavoidably overflows/clips at the
/// panel edge -- cell sizes are fixed (see [`cell_size`]), and
/// there is no sub-cell column count to fall back to.
pub fn grid_columns_for_width(
    available_width: f32,
    cell_width: f32,
    spacing: f32,
) -> usize {
    if !available_width.is_finite()
        || available_width <= 0.0
        || !cell_width.is_finite()
        || cell_width <= 0.0
        || !spacing.is_finite()
        || spacing < 0.0
    {
        return 1;
    }
    (((available_width + spacing) / (cell_width + spacing)).floor() as usize).max(1)
}

/// Number of grid columns that fit in `view_width` points at
/// `mode`'s [`cell_size`], accounting for the egui grid's
/// [`GRID_SPACING`] gaps via [`grid_columns_for_width`]: the
/// largest N with `N * cell_size + (N - 1) * GRID_SPACING <=
/// view_width`, clamped to a minimum of 1. Pure and total: list
/// mode (whose [`cell_size`] is `0.0`, caught by that fn's
/// zero-cell guard) and non-finite/non-positive widths all yield
/// the minimum of 1. Thin wrapper kept for existing callers/tests;
/// `show_panel` calls [`grid_columns_for_width`] directly.
pub fn grid_columns(view_width: f32, mode: MediaPoolViewMode) -> usize {
    grid_columns_for_width(view_width, cell_size(mode), GRID_SPACING)
}

/// Panel bin filter for [`MediaPool::show_panel`] (T1816, wiring the
/// T1664 bins backend into the panel): which items the panel shows --
/// every visible item, only the items of one bin, or only the
/// unassigned (root) items. One enum rather than two overlapping
/// states (`Option<String>` plus a separate show-unassigned flag):
/// the three cases are mutually exclusive by construction.
///
/// Plain runtime UI state like the rest of the panel state: the pool
/// itself is not serializable (it owns an mpsc receiver; see
/// [`MediaPool`]), so this enum deliberately carries no serde derive
/// and nothing persists it to project JSON. [`Self::default`] is
/// [`Self::All`], preserving the pre-existing panel behavior (every
/// [`MediaPool::visible_items`] entry is shown). [`Self::Bin`] carries
/// a bin *id* (as returned by [`MediaPool::create_bin`]), never a
/// display name, so renames do not disturb the filter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum MediaPoolBinFilter {
    /// Show every visible item ("All media").
    #[default]
    All,
    /// Show only the items assigned to the bin with this id.
    Bin(String),
    /// Show only unassigned items (the root / "no bin" view).
    Unassigned,
}

impl MediaPoolBinFilter {
    /// The bin id this filter restricts to, or `None` for
    /// [`Self::All`] / [`Self::Unassigned`]. Pure.
    pub fn bin_id(&self) -> Option<&str> {
        match self {
            Self::Bin(id) => Some(id.as_str()),
            Self::All | Self::Unassigned => None,
        }
    }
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
    probe_tx: Option<Sender<ProbeEnvelope>>,
    probe_rx: Option<Receiver<ProbeEnvelope>>,
    probe_pending: HashSet<MediaId>,
    /// Ids whose probe has reported back (successfully or not), so a
    /// failed probe is not retried every frame.
    probe_done: HashSet<MediaId>,
    /// Current async-work generation (see [`GenerationToken`]):
    /// captured by every probe/thumbnail request and compared at poll
    /// time, so results issued before a welcome/media switch
    /// ([`Self::advance_generation`] / [`Self::clear`]) are dropped
    /// as stale instead of landing on a replacement item. Starts at
    /// `0` (`GenerationToken::default()`'s value); only ever moves
    /// via [`next_generation`]. Private like every other field here:
    /// pools are built via [`Self::new`] / `Default` (the app shell
    /// uses `MediaPool::new()`), so adding this field breaks no
    /// struct literal anywhere.
    work_generation: u64,
    /// Panel list organization (T1360): the [`MediaSort`] the panel's
    /// sort selector writes and [`Self::visible_items`] applies.
    /// Defaults to [`MediaSort::NameAsc`] via `Default` (like
    /// `work_generation`, private: pools are built via [`Self::new`] /
    /// `Default`, so adding this field breaks no struct literal).
    /// Changing it never reorders [`Self::items`]; it only changes
    /// the order [`Self::visible_items`] (and thus the panel) shows.
    sort: MediaSort,
    /// Panel search text (T1360): the query the panel's search box
    /// edits and [`Self::visible_items`] filters by (see
    /// [`filter_media_items`]). Blank (empty or whitespace-only)
    /// shows every item. Defaults to empty via `Default`.
    filter_query: String,
    /// Flat media bins (MIGRATION 3.7.1 partial): the pool's bins in
    /// creation order (see [`MediaBin`], [`Self::bins`],
    /// [`Self::create_bin`]). Private like every other field here:
    /// pools are built via [`Self::new`] / `Default` (no
    /// `MediaPool { .. }` literal exists in this file or the crate),
    /// so this field defaults to empty and breaks no construction.
    /// Dropped, with `item_bin`, by [`Self::clear`] (a
    /// project/media switch); see that method.
    bins: Vec<MediaBin>,
    /// Media-id -> bin-id assignment for pooled items (see
    /// [`Self::assign_to_bin`]): an entry exists only for an item
    /// currently in the pool sitting in a currently existing bin --
    /// [`Self::remove`] / [`Self::remove_items`] prune the item's
    /// entry, [`Self::delete_bin`] unassigns its items, and
    /// [`Self::clear`] drops every entry, so a re-added same-path
    /// item (same [`MediaId`]) never resurrects a stale assignment.
    /// Absence means unassigned (the root/"no bin" view). Defaults
    /// to empty via `Default`.
    item_bin: HashMap<MediaId, String>,
    /// Bin-id counter behind [`Self::create_bin`]'s
    /// deterministic `"bin-{n}"` ids: incremented (`wrapping_add`,
    /// skipping `0` and any id still in use) on each successful
    /// creation, never on a rejected one, and never reset -- not by
    /// [`Self::delete_bin`] (a deleted bin's id is not recycled for a
    /// different bin) and not by [`Self::clear`]. Starts at `0` via
    /// `Default`, so the first bin of a fresh pool is `"bin-1"`.
    bins_counter: u64,
    /// Panel view mode (T1768): the [`MediaPoolViewMode`] the panel's
    /// view toggle writes and [`Self::show_panel`] renders (list rows
    /// or large/small grid cells; see [`grid_columns`]). Defaults to
    /// [`MediaPoolViewMode::List`] via `Default`, like `sort` above.
    /// Unlike the neighboring private fields this one is `pub` (the
    /// panel state is read/written directly by callers by field; see
    /// also [`Self::media_view_mode`] / [`Self::set_view_mode`]):
    /// pools are built via [`Self::new`] / `Default` (no exhaustive
    /// `MediaPool { .. }` literal exists in this file or the crate --
    /// the app shell constructs `MediaPool::new()`), so adding the
    /// field breaks no construction. [`Self::clear`] leaves it
    /// untouched, like `sort`/`filter_query`.
    pub view_mode: MediaPoolViewMode,
    /// Panel bin filter (T1816): the [`MediaPoolBinFilter`] the
    /// panel's bin selector writes and [`Self::visible_items_for_filter`]
    /// applies on top of search/sort. Defaults to
    /// [`MediaPoolBinFilter::All`] via `Default`, like `view_mode`
    /// above. Pub for the same reason (panel state is read/written
    /// directly by callers by field; see also
    /// [`Self::media_bin_filter`] / [`Self::set_bin_filter`]): pools
    /// are built via [`Self::new`] / `Default` (no exhaustive
    /// `MediaPool { .. }` literal exists in this file or the crate --
    /// re-verified for T1816), so adding the field breaks no
    /// construction. [`Self::clear`] resets a `Bin(..)` filter to
    /// `All` (the bins it named are gone; see that method) and
    /// leaves `All`/`Unassigned` untouched; [`Self::remove_bin`]
    /// resets it to `All` when the filtered bin is deleted.
    pub bin_filter: MediaPoolBinFilter,
    /// Draft text for the panel's "New bin" box (T1816): the text
    /// edit in the bins row bound to this field, consumed by
    /// [`Self::create_bin_from_new_bin_name`] on "New bin" click
    /// (which clears it only after a successful creation). Defaults
    /// to empty via `Default`; pub like `view_mode`/`bin_filter`
    /// above (same no-literal construction argument).
    /// [`Self::clear`] leaves it untouched, like `filter_query`.
    pub new_bin_name: String,
    /// Transient panel feedback for the last "New bin" creation
    /// attempt (T2231): written by [`Self::show_panel`] (via
    /// `new_bin_status_text`) when an attempt is rejected
    /// (blank-after-trim or duplicate name) or succeeds, and shown
    /// under the bins row while non-empty, so those outcomes are no
    /// longer silent no-ops (the button's `Option` result used to be
    /// discarded). Empty on a fresh pool via `Default`; pub like
    /// `new_bin_name` above (same no-exhaustive-`MediaPool`-literal
    /// construction argument). Editing the draft name clears it in
    /// the panel; [`Self::clear`] resets it together with the bins
    /// it describes.
    pub bin_status: String,
    /// Transient panel feedback for the last per-item context-menu
    /// remove/reveal (T2290): written by [`Self::show_panel`] when a
    /// pending context-menu removal (via [`Self::remove`]) or reveal
    /// (via [`reveal_media_path`], its error stored verbatim) is
    /// applied after the scroll area, and shown under the bins row
    /// while non-empty, mirroring [`Self::bin_status`]. Empty on a
    /// fresh pool via `Default`; pub like `bin_status` above (same
    /// no-exhaustive-`MediaPool`-literal construction argument);
    /// [`Self::clear`] resets it.
    pub item_action_status: String,
    /// Proxy generation queue (T2193; MIGRATION 3.17.2 groundwork):
    /// pure runtime state for pending/running proxy generations (see
    /// [`ProxyQueue`]); the ffmpeg spawn and panel UI that would
    /// claim jobs from it and attach results to
    /// [`MediaItem::proxy_path`] are follow-ups (see the proxy-queue
    /// section note above). Pub like `view_mode`/`bin_filter` above
    /// (pool-level state callers read/write directly): pools are
    /// built via [`Self::new`] / `Default` (T1836 verified no
    /// exhaustive `MediaPool { .. }` literal exists in this file or
    /// the crate; that grep still finds only this struct definition
    /// and its `impl` blocks), and `MediaPool` has *no* manual
    /// `Clone`/`Debug`/`PartialEq` impls to update for the new field
    /// (it is `#[derive(Default)]` only, and deliberately not
    /// `Clone`/`Debug` -- it owns the probe receiver), so the derive
    /// defaults this to an empty queue via `ProxyQueue`'s manual
    /// `Default` impl. Unlike the panel-state fields above,
    /// [`Self::clear`] resets it (with the items/bins it keys
    /// against): jobs left over from before a pool switch would be
    /// stale, and a stale `Running` job would block
    /// [`ProxyQueue::claim_next`]'s single-flight claim forever.
    pub proxy_queue: ProxyQueue,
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

// ---------------------------------------------------------------------------
// Media list organization (sort/filter helpers for the pool UI)
// ---------------------------------------------------------------------------
//
// Free-function counterparts to [`PoolSort`] / [`MediaPool::sorted_items`]
// for callers holding a plain `Vec<MediaItem>`: [`sort_media_items`]
// sorts in place and [`filter_media_items`] borrows matching items.
// Unlike [`PoolSort`] (whose `Duration` puts `None` last and breaks
// ties by name/`MediaId`), every [`MediaSort`] order below is a *stable*
// sort with no secondary id tie-break: items whose keys compare equal
// keep their relative insertion order. Name keys are case-insensitive
// lexicographic on [`MediaItem::name`] (lowercased, matching
// [`MediaPool::sorted_items`]); duration keys normalize `None` and any
// non-finite value (`NaN`, `+/-inf`) to `0.0` (see `sort_duration_sec`).

/// Sort order for [`sort_media_items`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MediaSort {
    /// [`MediaItem::name`], case-insensitive lexicographic ascending.
    #[default]
    NameAsc,
    /// [`MediaItem::name`], case-insensitive lexicographic descending.
    /// Equal names keep their insertion order (the sort is stable; it
    /// is not an ascending sort followed by a reversal).
    NameDesc,
    /// Probed duration ([`MediaItem::duration_sec`]) ascending, with
    /// `None`/non-finite durations treated as `0.0`.
    DurationAsc,
    /// Probed duration descending; `None`/non-finite durations (treated
    /// as `0.0`) sort after every positive duration.
    DurationDesc,
    /// Kind first ([`media_kind_rank`]: Video, then Audio, then Image,
    /// then Unknown), then [`MediaItem::name`] case-insensitive
    /// ascending within each kind.
    KindThenName,
}

/// Rank of a [`MediaKind`] for [`MediaSort::KindThenName`]: `Video` (0)
/// before `Audio` (1) before `Image` (2) before `Unknown` (3), i.e. the
/// enum's declaration order. [`MediaKind`] derives no `Ord`, so this
/// match is the single documented kind ordering for list organization;
/// lower ranks sort first. Pure.
pub fn media_kind_rank(kind: MediaKind) -> u8 {
    match kind {
        MediaKind::Video => 0,
        MediaKind::Audio => 1,
        MediaKind::Image => 2,
        MediaKind::Unknown => 3,
    }
}

/// Case-insensitive lexicographic comparison of two display names
/// (both lowercased, as in [`MediaPool::sorted_items`]). Pure.
fn compare_media_name_case_insensitive(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

/// Duration sort key for one item: its finite
/// [`MediaItem::duration_sec`], or `0.0` when unprobed (`None`) or
/// non-finite (`NaN`/`+/-inf`) -- so an unprobed or garbage duration
/// sorts exactly like a zero-length item instead of poisoning the
/// comparison (`partial_cmp` on `NaN` would yield `None`). Finite
/// negative values (not producible by probing) are kept as-is. Pure.
fn sort_duration_sec(item: &MediaItem) -> f64 {
    item.duration_sec.filter(|duration| duration.is_finite()).unwrap_or(0.0)
}

/// Sort `items` in place by `sort` (see [`MediaSort`]). The sort is
/// stable (`Vec::sort_by`): items whose keys compare equal -- duplicate
/// or case-variant-equal names, identically-normalized durations, or
/// same-kind/same-name pairs -- keep their relative input order.
pub fn sort_media_items(items: &mut Vec<MediaItem>, sort: MediaSort) {
    items.sort_by(|left, right| match sort {
        MediaSort::NameAsc => {
            compare_media_name_case_insensitive(&left.name, &right.name)
        }
        MediaSort::NameDesc => {
            compare_media_name_case_insensitive(&right.name, &left.name)
        }
        MediaSort::DurationAsc => sort_duration_sec(left)
            .partial_cmp(&sort_duration_sec(right))
            .unwrap_or(std::cmp::Ordering::Equal),
        MediaSort::DurationDesc => sort_duration_sec(right)
            .partial_cmp(&sort_duration_sec(left))
            .unwrap_or(std::cmp::Ordering::Equal),
        MediaSort::KindThenName => media_kind_rank(left.kind)
            .cmp(&media_kind_rank(right.kind))
            .then_with(|| compare_media_name_case_insensitive(&left.name, &right.name)),
    });
}

/// Keep the items whose display name ([`MediaItem::name`]) or path file
/// name (`path.file_name()`, so a renamed item is still found by its
/// original file name, and directory components never match) contains
/// `query`, matched case-insensitively as a substring after trimming
/// and lowercasing `query`. A blank query (empty or whitespace-only
/// after trimming) matches everything. Input order is preserved in
/// the returned references; the input slice is not modified. Pure.
pub fn filter_media_items<'a>(items: &'a [MediaItem], query: &str) -> Vec<&'a MediaItem> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return items.iter().collect();
    }
    items
        .iter()
        .filter(|item| {
            if item.name.to_lowercase().contains(&needle) {
                return true;
            }
            item.path
                .file_name()
                .map(|file_name| file_name.to_string_lossy().to_lowercase().contains(&needle))
                .unwrap_or(false)
        })
        .collect()
}

impl MediaSort {
    /// Every [`MediaSort`] variant, in declaration order, for building
    /// a sort selector (the panel's combo box iterates this list).
    pub const ALL: [Self; 5] = [
        Self::NameAsc,
        Self::NameDesc,
        Self::DurationAsc,
        Self::DurationDesc,
        Self::KindThenName,
    ];

    /// Human-readable label for a sort selector entry.
    pub fn label(self) -> &'static str {
        match self {
            Self::NameAsc => "Name A-Z",
            Self::NameDesc => "Name Z-A",
            Self::DurationAsc => "Duration ascending",
            Self::DurationDesc => "Duration descending",
            Self::KindThenName => "Kind, then name",
        }
    }
}

impl MediaPool {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current async-work generation: the value a new probe/thumbnail
    /// request would capture (see [`GenerationToken`]). `0` on a
    /// fresh pool; changes only via [`Self::advance_generation`] /
    /// [`Self::clear`].
    pub fn work_generation(&self) -> u64 {
        self.work_generation
    }

    /// Capture the current generation for one async request (a probe
    /// spawned by [`Self::request_probes`], or a thumbnail grab the
    /// app shell issues): hand the token to the worker and, when its
    /// result lands, apply it only if it still matches -- probes do
    /// this inside [`Self::poll_probe_results`]; thumbnail texture
    /// application (app-shell side, see
    /// [`generate_thumbnail_sidecar`]) must likewise check it before
    /// applying, e.g. via [`Self::is_generation_current`].
    pub fn generation_token(&self) -> GenerationToken {
        GenerationToken::new(self.work_generation)
    }

    /// Whether `token` was captured at the pool's *current*
    /// generation (see [`GenerationToken::matches`]); `false` for
    /// work requested before the last [`Self::advance_generation`] /
    /// [`Self::clear`]. The app shell's thumbnail-apply gate.
    pub fn is_generation_current(&self, token: GenerationToken) -> bool {
        token.matches(self.work_generation)
    }

    /// Advance the work generation ([`next_generation`]), cancelling
    /// every in-flight probe: `probe_pending`/`probe_done` are
    /// cleared and any result still on its way back carries the old
    /// generation, so [`Self::poll_probe_results`] drops it as stale
    /// (unapplied, and not marked done -- the item becomes
    /// re-probeable at the new generation). Pooled items and their
    /// already-probed fields are kept. Call on a welcome/media
    /// switch (project load, media-pool replacement -- anything that
    /// conceptually supersedes the context results were requested
    /// for) that does not go through [`Self::clear`]; `clear`
    /// advances implicitly. Returns
    /// the new generation's token.
    ///
    /// Cancelling is cooperative, not a thread kill: an in-flight
    /// probe thread runs to completion and its report is simply
    /// discarded on arrival (the same drop a removed item's late
    /// result already got, now keyed on generation instead of mere
    /// id presence -- which matters when a same-path item, hence the
    /// same [`MediaId`], is re-added after the switch).
    pub fn advance_generation(&mut self) -> GenerationToken {
        self.work_generation = next_generation(self.work_generation);
        self.probe_pending.clear();
        self.probe_done.clear();
        self.generation_token()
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

    /// First pooled item whose [`MediaItem::path`] equals `path`
    /// (T2055), mirroring [`Self::get`] for path-keyed callers. When
    /// several items share the path (the public adders dedupe by
    /// [`MediaId`], so this can only arise from a hand-built pool),
    /// the first in pool insertion order is returned.
    ///
    /// Matching is exact [`Path`] equality only
    /// (`item.path.as_path() == path`): no canonicalization, no
    /// filesystem access, and no [`media_id_for_path`] normalization
    /// (separator rewriting, trailing-separator stripping, Windows
    /// lowercasing) is layered on top -- a path that would merely
    /// hash to a pooled item's [`MediaId`] but is not `Path`-equal
    /// to its stored path does not match. `None` on an empty pool
    /// or when no item matches. Pure.
    pub fn get_by_path(&self, path: &Path) -> Option<&MediaItem> {
        self.items.iter().find(|item| item.path.as_path() == path)
    }

    /// Index (in pool insertion order, i.e. [`Self::items`] order)
    /// of the first pooled item whose [`MediaItem::path`] equals
    /// `path` (T2055): the position of the item [`Self::get_by_path`]
    /// returns, so `pool.items()[pool.index_by_path(path)?]` is that
    /// item. Same exact [`Path`] equality as [`Self::get_by_path`];
    /// `None` on an empty pool or when no item matches. Pure.
    pub fn index_by_path(&self, path: &Path) -> Option<usize> {
        self.items.iter().position(|item| item.path.as_path() == path)
    }

    /// Run one queued proxy generation synchronously (T2254):
    /// claim the first queued job via [`ProxyQueue::claim_next`]
    /// (single-flight), clone its fields via [`ProxyQueue::job_for`],
    /// run [`run_proxy_generation`] with `ffmpeg`/`opts`, write the
    /// outcome back via [`ProxyQueue::finish`], and on success attach
    /// the result by setting the pooled item's
    /// [`MediaItem::proxy_path`] to the job's `proxy_path`.
    ///
    /// Returns `None` when nothing was pumped: no job queued, or a
    /// job already `Running` (the single-flight claim refuses and no
    /// state changes). Otherwise `Some(Ok(media_id))` on success
    /// (job `Done`, item attached when the item exists) or
    /// `Some(Err(message))` on failure (job
    /// [`ProxyJobState::Failed`] with the same message, the item's
    /// `proxy_path` untouched). The hwaccel software retry lives
    /// inside [`run_proxy_generation`].
    ///
    /// If the job's item has vanished from the pool (the queue keys
    /// any [`MediaId`], so a job can exist for a never-pooled or
    /// removed item -- synchronously it cannot vanish *during* the
    /// run, since `&mut self` is held throughout), the `finish`
    /// write-back is still recorded and only the attach is skipped:
    /// a successful generation of an unknown id still returns
    /// `Some(Ok(media_id))` with the job `Done`.
    ///
    /// Blocking: this runs the whole encode before returning (see
    /// the worker section note above) -- call from a worker thread
    /// that owns the pool, or accept the UI stall for short proxies
    /// for now; the app poll calling it per frame on the UI thread
    /// would freeze the UI for each encode. `ffmpeg` is
    /// caller-supplied (see the section note for how the crate
    /// resolves it); generation tokens are not consulted because the
    /// synchronous `&mut self` pump cannot interleave a pool switch.
    pub fn pump_proxy_queue(
        &mut self,
        ffmpeg: &Path,
        opts: &ProxyOptions,
    ) -> Option<Result<MediaId, String>> {
        let media_id = self.proxy_queue.claim_next()?;
        // `claim_next` only returns ids present in this same vec, so
        // the claimed job is necessarily found here (under the
        // `&mut self` this cannot race).
        let job = self.proxy_queue.job_for(media_id)?.clone();
        let outcome = run_proxy_generation(ffmpeg, &job, opts);
        // Record before attaching (its `bool` is discarded: the job
        // was flipped `Running` by our own claim above and nothing
        // else can touch the queue while `&mut self` is held, so
        // `finish` necessarily transitions it).
        self.proxy_queue
            .finish(media_id, outcome.clone().map(|_| ()));
        match outcome {
            Ok(_) => {
                if let Some(item) =
                    self.items.iter_mut().find(|item| item.id == media_id)
                {
                    item.proxy_path = Some(job.proxy_path.clone());
                }
                Some(Ok(media_id))
            }
            Err(error) => Some(Err(error)),
        }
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

    /// Current panel sort order (T1360; see [`Self::visible_items`]).
    /// [`MediaSort::NameAsc`] on a fresh pool.
    pub fn media_sort(&self) -> MediaSort {
        self.sort
    }

    /// Set the panel sort order applied by [`Self::visible_items`]
    /// (the panel's sort selector writes this). Does not reorder
    /// [`Self::items`].
    pub fn set_media_sort(&mut self, sort: MediaSort) {
        self.sort = sort;
    }

    /// Current panel search query (T1360; see [`Self::visible_items`]).
    /// Empty on a fresh pool.
    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    /// Set the panel search query applied by [`Self::visible_items`]
    /// (the panel's search box edits this). Stored verbatim;
    /// blank/whitespace-only queries match every item (see
    /// [`filter_media_items`]).
    pub fn set_filter_query(&mut self, query: impl Into<String>) {
        self.filter_query = query.into();
    }

    /// Current panel view mode (T1768; see [`MediaPoolViewMode`]).
    /// [`MediaPoolViewMode::List`] on a fresh pool. The field itself
    /// is also directly accessible as `pool.view_mode`.
    pub fn media_view_mode(&self) -> MediaPoolViewMode {
        self.view_mode
    }

    /// Set the panel view mode rendered by [`Self::show_panel`]
    /// (the panel's view toggle writes the same field). Only changes
    /// how visible items are laid out; items, sort, and filter state
    /// are untouched.
    pub fn set_view_mode(&mut self, mode: MediaPoolViewMode) {
        self.view_mode = mode;
    }

    /// Current panel bin filter (T1816; see [`MediaPoolBinFilter`]).
    /// [`MediaPoolBinFilter::All`] on a fresh pool. The field itself
    /// is also directly accessible as `pool.bin_filter`.
    pub fn media_bin_filter(&self) -> &MediaPoolBinFilter {
        &self.bin_filter
    }

    /// Set the panel bin filter applied by
    /// [`Self::visible_items_for_filter`] (the panel's bin selector
    /// writes the same field). Only changes which visible items the
    /// panel shows; items, bins, assignments, sort, and search state
    /// are untouched. A `Bin(id)` naming an unknown/deleted bin
    /// shows nothing until the filter changes (see
    /// [`Self::visible_items_for_filter`]); prefer
    /// [`Self::remove_bin`] over [`Self::delete_bin`] from panel code
    /// so an active filter is reset instead of left dangling.
    pub fn set_bin_filter(&mut self, filter: MediaPoolBinFilter) {
        self.bin_filter = filter;
    }

    /// Borrowed view of the pooled items the panel should show
    /// (T1360): the pool's items filtered by the `filter_query`
    /// state (see [`filter_media_items`]) and ordered by the `sort`
    /// without mutating the pool's own insertion order.
    ///
    /// Legacy-default rule (integrates the pre-existing
    /// [`PoolSort`]/[`Self::sorted_items`] semantics, which stay
    /// distinct from [`MediaSort`]'s -- see the sort/filter helper
    /// notes above): with a blank query and
    /// [`MediaSort::NameAsc`] (the fresh-pool defaults) this returns
    /// exactly `sorted_items(PoolSort::Name)` -- same
    /// case-insensitive name order, same [`MediaId`] tie-break. In
    /// every other case the filtered refs are ordered by running
    /// [`sort_media_items`] on a clone, so the order is exactly
    /// [`MediaSort`]'s (stable, no id tie-break, `None`/non-finite
    /// durations as `0.0`) and the pool order is untouched.
    pub fn visible_items(&self) -> Vec<&MediaItem> {
        if self.filter_query.trim().is_empty() && self.sort == MediaSort::NameAsc {
            return self.sorted_items(PoolSort::Name);
        }
        let filtered = filter_media_items(&self.items, &self.filter_query);
        // `sort_media_items` sorts owned items in place, so sort a
        // clone to learn the [`MediaSort`] order, then hand back the
        // pool's own refs in that order (ids are unique in the pool:
        // `add_path`/`add_paths` dedupe by id).
        let mut cloned: Vec<MediaItem> =
            filtered.iter().map(|item| (*item).clone()).collect();
        sort_media_items(&mut cloned, self.sort);
        let by_id: std::collections::HashMap<MediaId, &MediaItem> =
            filtered.into_iter().map(|item| (item.id, item)).collect();
        cloned
            .iter()
            .filter_map(|item| by_id.get(&item.id).copied())
            .collect()
    }

    /// Resolve a bin reference to its bin id: an exact bin `id`
    /// match wins first (the canonical reference -- ids are what
    /// [`Self::create_bin`] returns, [`Self::bins`] exposes, and
    /// [`Self::bin_of`] reports); failing that, a bin `name` matched
    /// case-insensitively (names are unique case-insensitively, so
    /// this is unambiguous -- but a name that spells another bin's id,
    /// e.g. a bin literally named `"bin-1"`, loses to that id).
    /// `None` when neither matches. Private: the public entry points
    /// are [`Self::assign_to_bin`], [`Self::items_in_bin`] and
    /// [`Self::visible_items_in_bin`].
    fn bin_id_for_ref(&self, bin_ref: &str) -> Option<String> {
        if let Some(bin) = self.bins.iter().find(|bin| bin.id == bin_ref) {
            return Some(bin.id.clone());
        }
        self.bins
            .iter()
            .find(|bin| bin_names_equal(&bin.name, bin_ref))
            .map(|bin| bin.id.clone())
    }

    /// Create a bin named `name`, returning its id (`"bin-{n}"`, see
    /// the `bins_counter` field doc). The name is trimmed before
    /// storing; an empty-after-trim name, or one duplicating an
    /// existing bin's name case-insensitively, is rejected (`None`,
    /// nothing changes and no id number is consumed). A deleted
    /// bin's name may be reused by a later bin (with a fresh id).
    pub fn create_bin(&mut self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if self.bins.iter().any(|bin| bin_names_equal(&bin.name, name)) {
            return None;
        }
        loop {
            self.bins_counter = self.bins_counter.wrapping_add(1);
            if self.bins_counter == 0 {
                continue;
            }
            let id = format!("bin-{}", self.bins_counter);
            if self.bins.iter().any(|bin| bin.id == id) {
                continue;
            }
            self.bins.push(MediaBin {
                id: id.clone(),
                name: name.to_string(),
            });
            return Some(id);
        }
    }

    /// Create a bin from the panel's draft name
    /// ([`Self::new_bin_name`], T1816): the "New bin" button's
    /// action. On success ([`Self::create_bin`] returned an id, so
    /// `new_bin_name` was non-blank and not a duplicate) the draft
    /// is cleared and the new bin's id returned; on rejection the
    /// draft is kept verbatim (so the user can fix it) and `None`
    /// is returned. The bin is *not* made the active
    /// [`Self::bin_filter`]: creation leaves the current filter
    /// exactly as it was.
    pub fn create_bin_from_new_bin_name(&mut self) -> Option<String> {
        let id = self.create_bin(&self.new_bin_name.clone())?;
        self.new_bin_name.clear();
        Some(id)
    }

    /// Rename bin `id` to `name` (trimmed before storing). Returns
    /// `false` -- changing nothing -- for an unknown `id`, an
    /// empty-after-trim name, or a name duplicating *another* bin's
    /// name case-insensitively. Renaming a bin to its own name (in
    /// any casing) succeeds and updates the stored casing. Bin ids
    /// and item assignments are unaffected.
    pub fn rename_bin(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(position) = self.bins.iter().position(|bin| bin.id == id) else {
            return false;
        };
        if self
            .bins
            .iter()
            .enumerate()
            .any(|(index, bin)| index != position && bin_names_equal(&bin.name, name))
        {
            return false;
        }
        self.bins[position].name = name.to_string();
        true
    }

    /// Delete bin `id`: every item assigned to it becomes unassigned
    /// (the root/"no bin" view), the bin's name is freed for reuse,
    /// and its id is never recycled for a different bin (see
    /// `bins_counter`). Returns whether the bin existed.
    pub fn delete_bin(&mut self, id: &str) -> bool {
        let Some(position) = self.bins.iter().position(|bin| bin.id == id) else {
            return false;
        };
        self.bins.remove(position);
        self.item_bin.retain(|_, bin| bin != id);
        true
    }

    /// Delete bin `id` for panel use (T1816): [`Self::delete_bin`]
    /// plus the filter reset the panel's per-bin "×" button needs --
    /// when the deleted bin was the active [`Self::bin_filter`]
    /// (`Bin(id)`), the filter resets to [`MediaPoolBinFilter::All`]
    /// instead of naming a bin that no longer exists (which would
    /// show an empty panel until the user re-selects "All media").
    /// A filter naming a different bin, `All`, or `Unassigned` is
    /// untouched. Returns whether the bin existed (an unknown `id`
    /// changes nothing, filter included).
    pub fn remove_bin(&mut self, id: &str) -> bool {
        if !self.delete_bin(id) {
            return false;
        }
        if self.bin_filter.bin_id() == Some(id) {
            self.bin_filter = MediaPoolBinFilter::All;
        }
        true
    }

    /// Assign pooled item `media_id` to a bin, or unassign it.
    ///
    /// - `bin: Some(bin_ref)`: `bin_ref` is a bin id (as returned by
    ///   [`Self::create_bin`]) or, for convenience, a bin name matched
    ///   case-insensitively (id wins on a collision; see
    ///   `bin_id_for_ref`). An unknown bin returns `false` and leaves
    ///   any existing assignment unchanged. A known bin records the
    ///   assignment and returns `true` -- including when the item was
    ///   already in that bin (assignment as a setter, not a toggle).
    /// - `bin: None`: unassigns the item, returning `true` if the
    ///   item was assigned (and is now unassigned) and `false` if it
    ///   was not assigned.
    ///
    /// An unknown `media_id` (not currently pooled) returns `false`
    /// for both forms and records nothing, so no stale entry can
    /// later attach to a re-added same-path item.
    pub fn assign_to_bin(&mut self, media_id: &MediaId, bin: Option<&str>) -> bool {
        if !self.items.iter().any(|item| item.id == *media_id) {
            return false;
        }
        match bin {
            None => self.item_bin.remove(media_id).is_some(),
            Some(bin_ref) => {
                let Some(bin_id) = self.bin_id_for_ref(bin_ref) else {
                    return false;
                };
                self.item_bin.insert(*media_id, bin_id);
                true
            }
        }
    }

    /// The id of the bin pooled item `media_id` is assigned to, or
    /// `None` when the item is unassigned (root) -- or unknown (a
    /// removed item's assignment is pruned with it; see
    /// [`Self::remove`]).
    pub fn bin_of(&self, media_id: &MediaId) -> Option<&str> {
        self.item_bin.get(media_id).map(|bin| bin.as_str())
    }

    /// The pool's bins in creation order. Renames update the entry in
    /// place; deletions remove it. Empty on a fresh pool.
    pub fn bins(&self) -> &[MediaBin] {
        &self.bins
    }

    /// Borrowed view of the pooled items in bin `bin`, in pool
    /// insertion order (the order [`Self::items`] shows, *not* the
    /// panel [`Self::visible_items`] order -- see
    /// [`Self::visible_items_in_bin`] for that view). `bin` is a bin
    /// id or name as in [`Self::assign_to_bin`]; `None` means the
    /// root: every unassigned item. An unknown bin yields an empty
    /// vec.
    pub fn items_in_bin(&self, bin: Option<&str>) -> Vec<&MediaItem> {
        match bin {
            None => self
                .items
                .iter()
                .filter(|item| !self.item_bin.contains_key(&item.id))
                .collect(),
            Some(bin_ref) => {
                let Some(bin_id) = self.bin_id_for_ref(bin_ref) else {
                    return Vec::new();
                };
                self.items
                    .iter()
                    .filter(|item| self.item_bin.get(&item.id) == Some(&bin_id))
                    .collect()
            }
        }
    }

    /// [`Self::visible_items`] restricted to bin `bin` (MIGRATION
    /// 3.7.1 partial): the panel's sort/filter ([`MediaSort`] +
    /// `filter_query`, see [`Self::visible_items`]) is applied first,
    /// then items outside the bin are dropped, so the result keeps
    /// the visible order. `bin` is a bin id or name as in
    /// [`Self::assign_to_bin`]; `None` keeps only unassigned (root)
    /// items; an unknown bin yields an empty vec.
    pub fn visible_items_in_bin(&self, bin: Option<&str>) -> Vec<&MediaItem> {
        let visible = self.visible_items();
        match bin {
            None => visible
                .into_iter()
                .filter(|item| !self.item_bin.contains_key(&item.id))
                .collect(),
            Some(bin_ref) => {
                let Some(bin_id) = self.bin_id_for_ref(bin_ref) else {
                    return Vec::new();
                };
                visible
                    .into_iter()
                    .filter(|item| self.item_bin.get(&item.id) == Some(&bin_id))
                    .collect()
            }
        }
    }

    /// [`Self::visible_items`] restricted by the panel's current
    /// [`Self::bin_filter`] (T1816): the item source
    /// [`Self::show_panel`] renders. The mapping is exactly
    /// [`MediaPoolBinFilter::All`] -> [`Self::visible_items`],
    /// `Bin(id)` -> `visible_items_in_bin(Some(id))`, and
    /// `Unassigned` -> `visible_items_in_bin(None)` (the
    /// unassigned/root view), so search/sort compose identically
    /// in every case (see [`Self::visible_items_in_bin`]). A
    /// `Bin(id)` naming no existing bin (e.g. left behind by a
    /// direct [`Self::delete_bin`] call) yields an empty vec, like
    /// the backend's unknown-bin rule; panel deletion goes through
    /// [`Self::remove_bin`], which resets such a filter to `All`.
    pub fn visible_items_for_filter(&self) -> Vec<&MediaItem> {
        match &self.bin_filter {
            MediaPoolBinFilter::All => self.visible_items(),
            MediaPoolBinFilter::Bin(id) => self.visible_items_in_bin(Some(id.as_str())),
            MediaPoolBinFilter::Unassigned => self.visible_items_in_bin(None),
        }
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
    /// are skipped, as are URL-like paths (T850/F1; see
    /// [`is_url_like_path`] -- an OS picker cannot produce one, but an
    /// injected/project-supplied list could). Does not start probes —
    /// [`Self::show_panel`] and [`Self::import_via_dialog`] request them.
    /// ([`Self::add_path`] keeps its id-returning shape for project
    /// seeding: a URL-like path there classifies
    /// [`MediaKind::Unknown`], so it is never probed or decoded.)
    pub fn add_paths<I: IntoIterator<Item = PathBuf>>(&mut self, paths: I) -> Vec<MediaId> {
        let mut added = Vec::new();
        for path in paths {
            if is_url_like_path(&path.to_string_lossy()) {
                continue;
            }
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

    /// Remove an item (and its probe bookkeeping and bin assignment).
    /// Waveform peaks need no side-map pruning: they live on the item
    /// ([`MediaItem::peaks`]), so they die with it and a re-added
    /// same-path item starts with no peaks. A late probe result for
    /// the id is ignored. Returns whether the item was present.
    pub fn remove(&mut self, id: MediaId) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.probe_pending.remove(&id);
        self.probe_done.remove(&id);
        self.item_bin.remove(&id);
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
    /// cleared as well (as are bin assignments), so a late probe
    /// result for a removed item is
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
            self.item_bin.remove(id);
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

    /// Attach waveform peaks to pooled item `id` (AUDIT-MEDIA-37;
    /// see [`MediaItem::peaks`]), replacing any previously attached
    /// peaks. Samples are sanitized via `sanitize_peaks`: non-finite
    /// values become `0.0` and finite values are clamped to
    /// `0.0..=1.0`; an empty `peaks` vec stores `None` (it clears
    /// any previously attached peaks). Returns `false` for an
    /// unknown `id` (nothing is stored, so no stale peaks can later
    /// attach to a re-added same-path item), and `true` otherwise --
    /// including for an empty vec, whose stored form is `None`.
    pub fn attach_peaks(&mut self, id: &MediaId, peaks: Vec<f32>) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == *id) else {
            return false;
        };
        item.peaks = sanitize_peaks(peaks);
        true
    }

    /// The waveform peaks attached to pooled item `id` (see
    /// [`Self::attach_peaks`] / [`MediaItem::peaks`]), or `None` when
    /// the item is unknown or has no peaks attached.
    pub fn peaks_for(&self, id: &MediaId) -> Option<&[f32]> {
        self.get(*id)?.peaks.as_deref()
    }

    /// Clear the waveform peaks of pooled item `id` (see
    /// [`Self::attach_peaks`]). Returns `true` only when the item
    /// existed and had peaks to clear; `false` for an unknown `id`
    /// or an item that already has no peaks.
    pub fn clear_peaks(&mut self, id: &MediaId) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == *id) else {
            return false;
        };
        item.peaks.take().is_some()
    }

    /// Attach a thumbnail texture to pooled item `id` (see
    /// [`MediaItem::thumb`]), replacing any previously attached
    /// thumbnail. This is the entry point for the thumbnail
    /// generation/upload pump (T2015): the app shell uploads a
    /// generated thumbnail via `egui::Context::load_texture` and
    /// attaches the resulting handle here, after which the panel
    /// paints it (T1975). Returns `false` for an unknown `id`
    /// (nothing is stored, so no stale thumbnail can later attach
    /// to a re-added same-path item), and `true` otherwise.
    pub fn attach_thumb(&mut self, id: &MediaId, thumb: egui::TextureHandle) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == *id) else {
            return false;
        };
        item.thumb = Some(thumb);
        true
    }

    /// Whether pooled item `id` carries a thumbnail texture (see
    /// [`Self::attach_thumb`] / [`MediaItem::thumb`]). `false` for
    /// an unknown `id`, as well as for a known item with no
    /// thumbnail attached.
    pub fn has_thumb(&self, id: &MediaId) -> bool {
        self.get(*id).is_some_and(|item| item.thumb.is_some())
    }

    /// Clear the thumbnail of pooled item `id` (see
    /// [`Self::attach_thumb`]). Returns `true` only when the item
    /// existed and had a thumbnail to clear (`Some` -> `None`);
    /// `false` for an unknown `id` or an item that already has no
    /// thumbnail.
    pub fn clear_thumb(&mut self, id: &MediaId) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == *id) else {
            return false;
        };
        item.thumb.take().is_some()
    }

    /// Total usable probed duration across the pool (T1916), in
    /// seconds: the sum of every item's [`MediaItem::duration_sec`]
    /// that is `Some` and usable. Unprobed items (`None`) contribute
    /// nothing, and a `Some` value that is non-finite (`NaN`,
    /// `+/-inf`) or negative is *skipped* (contributes nothing
    /// rather than poisoning the sum) -- probing already sanitizes
    /// via [`duration_from_probe`], so a skipped value can only
    /// arise from a directly hand-set field. Pure.
    pub fn total_probed_duration_sec(&self) -> f64 {
        self.items
            .iter()
            .filter_map(|item| item.duration_sec)
            .filter(|duration| duration.is_finite() && *duration >= 0.0)
            .sum()
    }

    /// Number of pooled items carrying a probed duration (T1916):
    /// items whose [`MediaItem::duration_sec`] is `Some`, whether or
    /// not the value is usable by [`Self::total_probed_duration_sec`]
    /// (a hand-set non-finite/negative `Some` counts here but is
    /// skipped there; probing never produces one -- see
    /// [`duration_from_probe`]). Pure.
    pub fn probed_item_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.duration_sec.is_some())
            .count()
    }

    /// [`Self::total_probed_duration_sec`] formatted for display
    /// (T1916) via the file's existing [`format_duration`] helper
    /// (`MM:SS.cc`, or `H:MM:SS.cc` past an hour), so the pool total
    /// reads exactly like the per-item durations the panel already
    /// shows. An empty/unprobed pool therefore labels as
    /// `"00:00.00"`. Pure.
    pub fn total_probed_duration_label(&self) -> String {
        format_duration(self.total_probed_duration_sec())
    }

    /// Drop all items, bins and bin assignments, the proxy queue
    /// (T2193: its jobs key against the dropped items' [`MediaId`]s,
    /// and a stale `Running` job would block all future claims),
    /// and probe bookkeeping (a late probe result for a dropped id is ignored
    /// on arrival; a re-added same-path item starts unassigned). The
    /// bin-id counter is *not* reset, so a post-clear bin never
    /// reuses a pre-clear bin's id within this pool. Sort/filter/view-mode
    /// panel state is untouched, as before, with one bin-filter
    /// exception (T1816): a `Bin(..)` [`Self::bin_filter`] resets to
    /// [`MediaPoolBinFilter::All`] because the bin it named no
    /// longer exists (`All`/`Unassigned`, the `new_bin_name` draft,
    /// and the filter query are untouched; the transient
    /// [`Self::bin_status`] feedback describing the dropped bins and
    /// the [`Self::item_action_status`] context-menu feedback (T2290)
    /// are reset). Also advances the work
    /// generation ([`next_generation`], like
    /// [`Self::advance_generation`]): contents replaced after a clear
    /// -- the usual welcome/media-switch path -- must not inherit a
    /// pre-clear probe result just because a re-added item shares its
    /// path-derived [`MediaId`]; the stale result is dropped at poll
    /// time instead.
    pub fn clear(&mut self) {
        self.items.clear();
        self.probe_pending.clear();
        self.probe_done.clear();
        self.bins.clear();
        self.item_bin.clear();
        self.bin_status.clear();
        self.item_action_status.clear();
        self.proxy_queue = ProxyQueue::new();
        if matches!(self.bin_filter, MediaPoolBinFilter::Bin(_)) {
            self.bin_filter = MediaPoolBinFilter::All;
        }
        self.work_generation = next_generation(self.work_generation);
    }

    /// Number of duration probes currently in flight.
    pub fn probe_pending_count(&self) -> usize {
        self.probe_pending.len()
    }

    /// Spawn background probes (via [`duration_probe_programs`]) for
    /// pooled video/audio items whose duration is still unknown and
    /// whose probe has not already reported. Every probe spawned
    /// captures the pool's current [`GenerationToken`]; a result that
    /// arrives after the generation advanced is dropped by
    /// [`Self::poll_probe_results`]. Returns how many probes were
    /// started.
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
            let (tx, rx) = channel::<ProbeEnvelope>();
            self.probe_tx = Some(tx);
            self.probe_rx = Some(rx);
        }
        let Some(tx) = self.probe_tx.clone() else {
            return 0;
        };
        // Capture once per batch: every probe spawned here reports
        // back tagged with this generation, and the poll drops the
        // whole batch if the generation advances while it is in
        // flight (welcome/media switch, `clear`).
        let generation = self.generation_token();
        let programs = programs.to_vec();
        let mut started = 0;
        for (id, path) in needed {
            self.probe_pending.insert(id);
            spawn_probe_thread(tx.clone(), generation, id, path, programs.clone());
            started += 1;
        }
        started
    }

    /// Drain any completed probe results into the pooled items
    /// (non-blocking). Returns how many results were consumed from
    /// the channel: applied ones, plus results dropped without
    /// applying (unknown/removed id, as before, and
    /// stale-generation ones -- see below). A result whose captured
    /// [`GenerationToken`] no longer matches [`Self::work_generation`]
    /// (the pool advanced/cleared while its probe was in flight) is
    /// dropped: the item is left untouched, the id is *not* marked
    /// `probe_done` (so it can be re-probed at the new generation),
    /// and only its `probe_pending` entry is cleared, settling the
    /// in-flight state exactly as an applied result would.
    pub fn poll_probe_results(&mut self) -> usize {
        // Collect first: applying results needs `&mut self.items` while
        // the receiver is borrowed from `self`.
        let mut envelopes: Vec<ProbeEnvelope> = Vec::new();
        if let Some(rx) = &self.probe_rx {
            loop {
                match rx.try_recv() {
                    Ok(envelope) => envelopes.push(envelope),
                    Err(_) => break,
                }
            }
        }
        let drained = envelopes.len();
        for envelope in envelopes {
            let result = envelope.result;
            if !envelope.generation.matches(self.work_generation) {
                // Stale generation: a welcome/media switch (or
                // `clear`) superseded this probe while it was in
                // flight. Drop the result wholesale -- do not apply
                // it (not even its `probe_error`), and do not mark
                // the id done, or the replacement item (possibly the
                // same path/`MediaId`, re-added after the switch)
                // would be stuck unprobed-but-done. Clearing pending
                // settles the bookkeeping either way.
                self.probe_pending.remove(&result.id);
                continue;
            }
            self.probe_pending.remove(&result.id);
            self.probe_done.insert(result.id);
            if let Some(item) = self.items.iter_mut().find(|item| item.id == result.id) {
                match result.probe.as_ref() {
                    // Success: apply the probe (which itself clears
                    // `probe_error`); clear again here so the poll path
                    // does not depend on that internal detail.
                    Some(probe) => {
                        apply_media_probe(item, probe);
                        item.probe_error = None;
                    }
                    // Failure: keep every probed field as-is and record
                    // why -- the result's reason when it carries one,
                    // else a generic fallback so a failure never lands
                    // reason-less again.
                    None => {
                        item.probe_error = Some(
                            result
                                .error
                                .clone()
                                .filter(|error| !error.is_empty())
                                .unwrap_or_else(|| "probe failed".to_string()),
                        );
                    }
                }
            }
        }
        drained
    }

    /// List-mode thumbnail for one item (T1975): a small 32px-wide
    /// (16:9) image painted from [`MediaItem::thumb`] when the item
    /// carries a thumbnail texture. The 32x18 slot is now always
    /// allocated (T2231, audit finding 5): with no texture it paints
    /// a muted placeholder rect with a centered glyph instead of
    /// allocating nothing, so rows do not shift by 32x18 when a
    /// thumbnail lands. The allocated response carries the item's
    /// name/path hover text (`media_item_hover_text`, audit finding
    /// 9 partial). Painting mirrors the proven
    /// `painter.image(handle.id(), rect, full-UV, WHITE)` form used
    /// for textures elsewhere in this crate (`welcome`'s thumb slot,
    /// `preview`, `timeline` filmstrip; there is no `egui::Image`
    /// widget usage in `src` to mirror).
    /// Filling the slot remains the app follow-up: no producer sets
    /// `thumb` yet, so it stays `None` until the generation/upload
    /// pump lands (see [`MediaItem::thumb`]). Shared by the list row;
    /// the grid cell paints the same texture inside its
    /// [`Self::render_grid_thumb_box`].
    fn render_thumb_placeholder(ui: &mut egui::Ui, item: &MediaItem) {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(32.0, 18.0), egui::Sense::hover());
        response.on_hover_text(media_item_hover_text(item));
        let painter = ui.painter();
        if let Some(thumb) = &item.thumb {
            painter.image(
                thumb.id(),
                rect,
                // Full-texture UV rect (0..=1); Pos2 has no ONE const in 0.29.
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        } else {
            painter.rect_filled(rect, 2.0, egui::Color32::from_gray(36));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(160),
            );
        }
    }

    /// Grid-mode thumbnail box for one item: a filled `cell`-wide
    /// (16:9) rectangle -- the grid counterpart of
    /// [`Self::render_thumb_placeholder`]. When a thumbnail texture is
    /// present (T1975) it is painted fitted into (stretched over) the
    /// whole box via the crate's proven
    /// `painter.image(handle.id(), rect, full-UV, WHITE)` form (see
    /// [`Self::render_thumb_placeholder`]); when `thumb` is `None` the
    /// box paints a centered muted kind label instead of staying
    /// blank (T2231, audit finding 5), so loading/missing thumbnails
    /// are distinguishable from a missing cell. The allocated
    /// response carries the item's name/path hover text
    /// (`media_item_hover_text`, audit finding 9 partial) and is
    /// returned: it senses clicks and drags (`Sense::click_and_drag`,
    /// T2290 -- egui's `Response::context_menu` requires a
    /// click-sensing widget; T2439 adds drags for the
    /// pool->timeline drag payload) so
    /// the grid cell attaches its per-item context menu to this
    /// largest cell target (see [`Self::render_item_context_menu`];
    /// painting/hover behavior is unchanged). Purely
    /// presentational; filling the slot remains the app shell's
    /// texture-upload follow-up (see the T1741 thumbnail-cache
    /// backend above).
    fn render_grid_thumb_box(
        ui: &mut egui::Ui,
        item: &MediaItem,
        cell: f32,
    ) -> egui::Response {
        let size = egui::vec2(cell, cell * 9.0 / 16.0);
        let (rect, response) =
            ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        // `on_hover_text` consumes and returns the response (egui
        // 0.29), so rebind it before returning it below (T2290).
        let response = response.on_hover_text(media_item_hover_text(item));
        let painter = ui.painter();
        painter.rect_filled(rect, 4.0, egui::Color32::from_gray(36));
        if let Some(thumb) = &item.thumb {
            painter.image(
                thumb.id(),
                rect,
                // Full-texture UV rect (0..=1); Pos2 has no ONE const in 0.29.
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                item.kind.label(),
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(160),
            );
        }
        response
    }

    /// The per-item "Add to timeline" button shared by the list row
    /// and the grid cell: pushes [`MediaPoolAction::AddToTimeline`]
    /// for `item` onto `actions` when clicked (the integrator maps
    /// it via [`add_media_to_timeline`]). The hover text
    /// (`add_to_timeline_hover_text`, T2231) states the verified
    /// app-side semantics -- append at the timeline end, probed
    /// duration or a 5-second fallback clip (see there).
    fn render_add_to_timeline_button(
        ui: &mut egui::Ui,
        item: &MediaItem,
        actions: &mut Vec<MediaPoolAction>,
    ) {
        if ui
            .button("Add to timeline")
            .on_hover_text(add_to_timeline_hover_text(item))
            .clicked()
        {
            actions.push(MediaPoolAction::AddToTimeline(item.id));
        }
    }

    /// Per-item context menu (T2290) shared by the list row and the
    /// grid cell: attaches `response.context_menu` showing the
    /// entries [`context_menu_actions_for`] admits for `item` --
    ///
    /// - "Add to timeline": pushes [`MediaPoolAction::AddToTimeline`]
    ///   onto the same `actions` vec the row/cell button uses (the
    ///   app shell dispatches it to `add_pool_item`), so menu and
    ///   button are the identical action path.
    /// - "Remove from pool": pushes `item.id` onto `pending_removals`
    ///   (applied by [`Self::show_panel`] via [`Self::remove`] after
    ///   the scroll closure returns -- never a direct mutation while
    ///   `visible` borrows the items, mirroring the pending
    ///   bin-assignment pattern; see the plumbing note above
    ///   [`context_menu_actions_for`]).
    /// - "Reveal in file explorer": pushes `item.id` onto
    ///   `pending_reveals` (applied the same deferred way via
    ///   [`reveal_media_path`]; its outcome lands in
    ///   [`Self::item_action_status`]).
    ///
    /// `response` must sense clicks (egui's `context_menu`
    /// requirement): list rows pass the name label's response
    /// (`Sense::click`), grid cells the thumb-box response from
    /// [`Self::render_grid_thumb_box`] -- each layout's largest
    /// always-present target, one menu registration per row/cell.
    /// A chosen entry closes the menu explicitly
    /// (`menu_ui.close_menu()`, the crate's timeline context-menu
    /// pattern; egui also closes on outside click/Escape). Must be
    /// called every frame for a row/cell while its menu is open
    /// (egui keeps the popup alive only then).
    fn render_item_context_menu(
        response: &egui::Response,
        item: &MediaItem,
        actions: &mut Vec<MediaPoolAction>,
        pending_removals: &mut Vec<MediaId>,
        pending_reveals: &mut Vec<MediaId>,
    ) {
        let flags = context_menu_actions_for(item);
        response.context_menu(|menu_ui| {
            if flags.add_to_timeline
                && menu_ui.button("Add to timeline").clicked()
            {
                actions.push(MediaPoolAction::AddToTimeline(item.id));
                menu_ui.close_menu();
            }
            if flags.remove_from_pool
                && menu_ui.button("Remove from pool").clicked()
            {
                pending_removals.push(item.id);
                menu_ui.close_menu();
            }
            if flags.reveal_in_explorer
                && menu_ui.button("Reveal in file explorer").clicked()
            {
                pending_reveals.push(item.id);
                menu_ui.close_menu();
            }
        });
    }

    /// Render the media pool panel into `ui`: an "Import media" button
    /// (backed by the injected `pick_files` dialog closure), a search
    /// box, a sort selector, and a view-mode toggle (List / Grid /
    /// Large grid; T1768) bound to the pool's `filter_query` /
    /// `sort` / `view_mode` state (T1360), a bin filter selector
    /// ("All media" / each bin / "Unassigned") and bins row (new-bin
    /// name box + "New bin", per-bin selectable name and "×" delete)
    /// bound to `bin_filter` / `new_bin_name` / `bin_status` (T1816;
    /// T2231: the name box submits on Enter as well as on the
    /// "New bin" button, and the attempt's outcome -- created,
    /// blank-name, or duplicate -- is shown from `bin_status`
    /// instead of being discarded silently; bin rename has
    /// no panel UI in this minimal wiring -- [`Self::rename_bin`]
    /// remains the backend entry point), then one row (list mode) or
    /// grid cell (grid modes) per *visible* item (see
    /// [`Self::visible_items_for_filter`]: [`Self::visible_items`]
    /// filtered by the query, ordered by the sort, legacy
    /// [`PoolSort::Name`] order at the defaults, then restricted to
    /// the active bin) -- in either layout: kind, name, a compact
    /// weak duration chip when a finite positive duration is known
    /// ([`format_media_duration`], T2298), "Proxy" badge only when
    /// `proxy_path` is present, duration/probing state,
    /// thumbnail (painted from `thumb` when `Some`, T1975; a
    /// fixed-size placeholder when `None`, T2231) -- with an
    /// "Add to timeline" button (the same shared button in list
    /// rows and grid cells, hover text from
    /// `add_to_timeline_hover_text`). List rows are two lines
    /// (T2231, audit finding 2): line 1 carries thumbnail + kind +
    /// name + duration chip (T2298, when known) + proxy/status,
    /// line 2 the per-item bin assignment
    /// combo box ("Unassigned" / each bin, applied via
    /// [`Self::assign_to_bin`] after the scroll area) and the
    /// add button, so the primary action no longer clips in the
    /// 260pt panel; grid cells deliberately skip assignment UI.
    /// Thumb/name hover shows the item's name + path (T2231). An
    /// empty pool shows import/drop guidance instead of a bare
    /// label, and a search-filtered-empty pool offers a "Clear"
    /// button for `filter_query` (T2231). Every row/cell also carries
    /// a right-click context menu (T2290, see
    /// [`Self::render_item_context_menu`] / [`context_menu_actions_for`]):
    /// "Add to timeline" (same returned-action path as the button),
    /// "Remove from pool" and "Reveal in file explorer" (pending ids
    /// applied after the scroll area via [`Self::remove`] /
    /// [`reveal_media_path`], outcomes in [`Self::item_action_status`],
    /// shown under the bins row). Requests probes for
    /// unprobed items and polls results before drawing. Returns the
    /// actions clicked this frame
    /// (usually empty or one [`MediaPoolAction::AddToTimeline`]).
    pub fn show_panel(
        &mut self,
        ui: &mut egui::Ui,
        pick_files: &mut dyn FnMut() -> Vec<PathBuf>,
    ) -> Vec<MediaPoolAction> {
        self.request_probes();
        self.poll_probe_results();

        let mut actions = Vec::new();
        ui.heading("Media Pool");
        #[cfg(not(target_os = "android"))]
        {
            if ui.button("Import media").clicked() {
                self.import_via_dialog(pick_files);
            }
        }
        // T2265 (T2251 follow-up #1): rfd has no Android backend,
        // so on Android render the button disabled with the reason
        // instead of an enabled button whose injected `pick_files`
        // closure is a stub returning empty (T2190/T2251 pattern in
        // app.rs). Desktop branch above is unchanged.
        #[cfg(target_os = "android")]
        {
            ui.add_enabled(false, egui::Button::new("Import media"))
                .on_hover_text("File picker not available on Android yet");
        }
        // T1360 list organization controls, bound directly to the
        // pool's `sort`/`filter_query` state (see [`Self::visible_items`]).
        ui.horizontal(|ui| {
            ui.label("Search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter_query)
                    .hint_text("Filter by name"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Sort");
            egui::ComboBox::from_id_salt("Sort")
                .selected_text(self.sort.label())
                .show_ui(ui, |ui| {
                    for sort in MediaSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, sort.label());
                    }
                });
        });
        // T1768 view-mode toggle, bound directly to the pool's
        // `view_mode` state (see [`MediaPoolViewMode`]); toggle order
        // is List, Grid (small), Large grid, with [`MediaPoolViewMode::label`]
        // labels. Rendered in the header area above the empty-pool
        // early return, so the mode is selectable before any import.
        ui.horizontal(|ui| {
            ui.label("View:");
            for mode in [
                MediaPoolViewMode::List,
                MediaPoolViewMode::GridSmall,
                MediaPoolViewMode::GridLarge,
            ] {
                ui.selectable_value(&mut self.view_mode, mode, mode.label());
            }
        });
        // T1816 bin controls, bound directly to the pool's
        // `bin_filter` / `new_bin_name` state (see
        // [`MediaPoolBinFilter`], [`Self::visible_items_for_filter`]).
        // Snapshot the bins (id + name) once for both rows: the
        // create/delete actions below mutate `self.bins` during this
        // same frame, and iterating the live slice while doing so
        // would not compile; the snapshot refreshes next frame (a
        // just-created bin appears in the selector next frame).
        let header_bins: Vec<(String, String)> = self
            .bins
            .iter()
            .map(|bin| (bin.id.clone(), bin.name.clone()))
            .collect();
        ui.horizontal(|ui| {
            ui.label("Bin:");
            ui.selectable_value(&mut self.bin_filter, MediaPoolBinFilter::All, "All media");
            for (bin_id, bin_name) in &header_bins {
                ui.selectable_value(
                    &mut self.bin_filter,
                    MediaPoolBinFilter::Bin(bin_id.clone()),
                    bin_name.as_str(),
                );
            }
            ui.selectable_value(
                &mut self.bin_filter,
                MediaPoolBinFilter::Unassigned,
                "Unassigned",
            );
        });
        ui.horizontal(|ui| {
            ui.label("Bins:");
            let name_response = ui.add(
                egui::TextEdit::singleline(&mut self.new_bin_name)
                    .hint_text("New bin name")
                    .desired_width(140.0),
            );
            if name_response.changed() {
                // The previous attempt's feedback no longer
                // describes the draft being edited (T2231).
                self.bin_status.clear();
            }
            // Enter in the name field submits, mirroring the
            // `lost_focus` + Enter pattern used by the crate's
            // other single-line submit fields (`ai_chat` prompt,
            // `export_dialog` output path).
            let enter_pressed = name_response.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let new_bin_clicked = ui
                .button("New bin")
                .on_hover_text("Create a bin from the name typed above")
                .clicked();
            if enter_pressed || new_bin_clicked {
                // Clears `new_bin_name` only on success (see
                // [`Self::create_bin_from_new_bin_name`]); the
                // outcome is no longer discarded -- surface it in
                // `bin_status` (T2231: blank/duplicate names used
                // to be silent no-ops).
                let attempted_name = self.new_bin_name.clone();
                let created = self.create_bin_from_new_bin_name().is_some();
                self.bin_status = new_bin_status_text(&attempted_name, created);
            }
        });
        if !self.bin_status.is_empty() {
            ui.label(&self.bin_status);
        }
        // T2290: outcome of the last context-menu remove/reveal
        // (applied after the scroll area below, shown next frame),
        // mirroring the `bin_status` label above; placed before the
        // empty-pool early return so removing the last item still
        // confirms.
        if !self.item_action_status.is_empty() {
            ui.label(&self.item_action_status);
        }
        for (bin_id, bin_name) in &header_bins {
            ui.horizontal(|ui| {
                let is_active_filter = self.bin_filter.bin_id() == Some(bin_id.as_str());
                if ui
                    .selectable_label(is_active_filter, bin_name.as_str())
                    .clicked()
                {
                    self.bin_filter = MediaPoolBinFilter::Bin(bin_id.clone());
                }
                if ui.button("×").clicked() {
                    // `remove_bin` (not `delete_bin`) so deleting
                    // the actively filtered bin resets the filter
                    // to `All` instead of leaving it dangling.
                    self.remove_bin(bin_id);
                }
            });
        }
        ui.separator();
        if self.items.is_empty() {
            // T2231 (audit finding 1): name the real import
            // affordances (button above + app-side drag-and-drop)
            // instead of a bare dead-end label; wrapped so the
            // guidance fits the narrow panel.
            ui.add(egui::Label::new(empty_pool_guidance()).wrap());
            return actions;
        }

        // T1816: the rendered source is the bin-filtered visible
        // set (search + sort + active bin; see
        // [`Self::visible_items_for_filter`]), not bare
        // [`Self::visible_items`] -- identical while the filter is
        // `All` (the default).
        let visible = self.visible_items_for_filter();
        if visible.is_empty() {
            // The pool is non-empty (checked above), so the query
            // and/or the bin filter filtered everything out.
            ui.add(egui::Label::new(filtered_empty_guidance()).wrap());
            if !self.filter_query.trim().is_empty() {
                // T2231: a non-blank search query gets a way out --
                // "Clear" resets the panel's `filter_query` field
                // (the search box above is bound to it).
                if ui.button("Clear").clicked() {
                    self.filter_query.clear();
                }
            }
            return actions;
        }

        // T1816 list-row assignment combos (see the List arm below):
        // snapshot the bins and each visible item's current bin
        // before the scroll area, so the rows render from owned
        // data (no `self` borrow inside the scroll closure) and
        // combo clicks are collected and applied afterwards.
        let bin_options: Vec<(String, String)> = self
            .bins
            .iter()
            .map(|bin| (bin.id.clone(), bin.name.clone()))
            .collect();
        let current_bin_by_id: HashMap<MediaId, Option<String>> = visible
            .iter()
            .map(|item| {
                (
                    item.id,
                    self.bin_of(&item.id).map(|bin_id| bin_id.to_string()),
                )
            })
            .collect();

        // Precompute rows' probe-status labels (duration / probing… /
        // probe failed / unknown duration) before borrowing items for
        // the scroll area; see [`probe_status_label_for`].
        let status_labels: Vec<String> = visible
            .iter()
            .map(|item| probe_status_label_for(self, item))
            .collect();
        // T1768: lay the same visible items out as list rows or as
        // grid cells per `view_mode`. Both layouts show the same
        // per-item information and the same "Add to timeline"
        // button + hover text (grid cells via the shared
        // [`Self::render_add_to_timeline_button`], list rows inline
        // with `add_to_timeline_hover_text`; T2231) (and the thumbnail
        // pattern, T1975/T2231: a small painted image or fixed-size
        // placeholder in list rows and the texture or centered kind
        // label painted into the thumb box in grid cells; the
        // `visible_items_for_filter` ordering/filtering is
        // identical either way.
        let mode = self.view_mode;
        let cell = cell_size(mode);
        // T2354 (T2206 finding 3): spacing-aware column count --
        // both grid modes share this one computation (and the one
        // `egui::Grid` below), so the last column is no longer
        // laid slightly past the edge. The width source is
        // unchanged: `ui.available_width()` here, before the
        // scroll area (the inner width minus any scrollbar is a
        // separate refinement, not this fix).
        let columns = grid_columns_for_width(ui.available_width(), cell, GRID_SPACING);
        let grid_id = match mode {
            MediaPoolViewMode::GridLarge => "media_pool_grid_large",
            _ => "media_pool_grid_small",
        };
        // The scroll closure returns this frame's pending bin
        // assignments (list rows only; grid cells skip assignment
        // UI) so they can be applied via [`Self::assign_to_bin`]
        // after the borrowed `visible` refs are released -- the
        // same return-value pattern the grid arm uses for its
        // clicks. Each entry is `(item, target bin id)` where
        // `None` means unassign. T2290: the same deferred pattern
        // carries the context-menu pending removals/reveals (item
        // ids, both layouts) out of the closure, applied below via
        // [`Self::remove`] / [`reveal_media_path`].
        let (
            pending_bin_assignments,
            pending_item_removals,
            pending_item_reveals,
            pending_list_actions,
        ): (
            Vec<(MediaId, Option<String>)>,
            Vec<MediaId>,
            Vec<MediaId>,
            Vec<MediaPoolAction>,
        ) =
            egui::ScrollArea::vertical()
                .show(ui, |ui| {
                    match mode {
                        MediaPoolViewMode::List => {
                            let mut pending_bin_assignments: Vec<
                                (MediaId, Option<String>),
                            > = Vec::new();
                            // T2290 context-menu pendings (see the
                            // outer destructure above): collected
                            // here, applied after the scroll area.
                            let mut pending_removals: Vec<MediaId> = Vec::new();
                            let mut pending_reveals: Vec<MediaId> = Vec::new();
                            // List-local actions (context-menu Add +
                            // row Add button): the outer `actions`
                            // arrives in this closure as `&mut [..]`,
                            // so collect here and extend after the
                            // scroll area (grid-arm pattern).
                            let mut list_actions: Vec<MediaPoolAction> = Vec::new();
                            for (item, status_label) in
                                visible.iter().zip(&status_labels)
                            {
                                let item_id = item.id;
                                let mut selected_bin: Option<String> =
                                    current_bin_by_id
                                        .get(&item_id)
                                        .cloned()
                                        .unwrap_or_default();
                                let selected_text = match &selected_bin {
                                    None => "Unassigned".to_string(),
                                    Some(bin_id) => bin_options
                                        .iter()
                                        .find(|(option_id, _)| option_id == bin_id)
                                        .map(|(_, bin_name)| bin_name.clone())
                                        .unwrap_or_else(|| bin_id.clone()),
                                };
                                let mut add_clicked = false;
                                // T2290: the name label's response
                                // (captured out of the row layout
                                // like `add_clicked`) carries this
                                // row's context menu; the label senses
                                // clicks for it (egui requires that).
                                // T2439 (R5): it also senses drags
                                // (`click_and_drag` still reports
                                // secondary clicks, as the timeline
                                // clip widgets rely on) so
                                // `dnd_set_drag_payload` below can
                                // start a pool->timeline drag.
                                let mut name_response: Option<egui::Response> = None;
                                // T2231 (audit finding 2): two lines
                                // per row instead of one non-wrapping
                                // horizontal packing every widget --
                                // line 1 thumb + kind + name + proxy/
                                // status, line 2 bin combo + the
                                // primary Add button, so neither
                                // clips at the 260pt panel width.
                                // Handlers are unchanged (same combo
                                // assignments, same Add action below);
                                // only the layout grouping moved.
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        Self::render_thumb_placeholder(ui, *item);
                                        ui.label(format!("[{}]", item.kind.label()));
                                        name_response = Some(
                                            ui.add(
                                                egui::Label::new(&item.name)
                                                    .sense(egui::Sense::click_and_drag()),
                                            )
                                            .on_hover_text(media_item_hover_text(item)),
                                        );
                                        // T2298: compact duration chip
                                        // after the name, only when a
                                        // finite positive duration is
                                        // known (never faked).
                                        if let Some(duration) =
                                            format_media_duration(item.duration_sec)
                                        {
                                            ui.label(
                                                egui::RichText::new(duration)
                                                    .small()
                                                    .weak(),
                                            );
                                        }
                                        if item.proxy_path.is_some() {
                                            ui.label("Proxy");
                                        }
                                        ui.label(status_label.as_str());
                                    });
                                    ui.horizontal(|ui| {
                                        // T1816 per-item bin assignment
                                        // (list rows only): "Unassigned"
                                        // plus every bin, preselected to
                                        // the item's current bin. The
                                        // salt is the item id, stable per
                                        // item across frames/reordering.
                                        egui::ComboBox::from_id_salt(item_id)
                                            .selected_text(selected_text)
                                            .show_ui(ui, |ui| {
                                                if ui
                                                    .selectable_value(
                                                        &mut selected_bin,
                                                        None,
                                                        "Unassigned",
                                                    )
                                                    .clicked()
                                                {
                                                    pending_bin_assignments
                                                        .push((item_id, None));
                                                }
                                                for (bin_id, bin_name) in
                                                    &bin_options
                                                {
                                                    if ui
                                                        .selectable_value(
                                                            &mut selected_bin,
                                                            Some(bin_id.clone()),
                                                            bin_name.as_str(),
                                                        )
                                                        .clicked()
                                                    {
                                                        pending_bin_assignments.push((
                                                            item_id,
                                                            Some(bin_id.clone()),
                                                        ));
                                                    }
                                                }
                                            });
                                        add_clicked = ui
                                            .button("Add to timeline")
                                            .on_hover_text(
                                                add_to_timeline_hover_text(item),
                                            )
                                            .clicked();
                                    });
                                });
                                if add_clicked { list_actions.push(MediaPoolAction::AddToTimeline(item_id)); }
                                // T2290: right-click menu on this row
                                // (name-label response, above); Add
                                // pushes onto the list-local actions
                                // the button used, remove/reveal land
                                // in the pendings returned below.
                                if let Some(name_response) = &name_response {
                                    // T2439 (R5): arm the drag payload
                                    // (egui 0.29 `dnd_set_drag_payload`
                                    // stores it only on the
                                    // `drag_started` frame; it then
                                    // persists until release/Esc).
                                    name_response
                                        .dnd_set_drag_payload(PoolDragPayload::for_item(item));
                                    Self::render_item_context_menu(
                                        name_response,
                                        *item,
                                        &mut list_actions,
                                        &mut pending_removals,
                                        &mut pending_reveals,
                                    );
                                }
                            }
                            (
                                pending_bin_assignments,
                                pending_removals,
                                pending_reveals,
                                list_actions,
                            )
                        }
                        MediaPoolViewMode::GridLarge | MediaPoolViewMode::GridSmall => {
                            // Collect clicks into a grid-local vec (returned
                            // from the Grid closure) and extend `actions`
                            // after it returns, rather than capturing the
                            // outer `actions` in the nested Grid closure.
                            // Grid cells deliberately skip the per-item
                            // bin assignment combo (list rows only), so
                            // this arm returns no pending assignments.
                            let (grid_actions, grid_removals, grid_reveals) =
                                egui::Grid::new(grid_id)
                                    .num_columns(columns)
                                    .spacing([GRID_SPACING, GRID_SPACING])
                                    .show(ui, |ui| {
                                        let mut grid_actions: Vec<MediaPoolAction> =
                                            Vec::new();
                                        // T2290 context-menu pendings,
                                        // returned alongside
                                        // `grid_actions` below.
                                        let mut grid_removals: Vec<MediaId> = Vec::new();
                                        let mut grid_reveals: Vec<MediaId> = Vec::new();
                                        for (index, (item, status_label)) in visible
                                            .iter()
                                            .zip(&status_labels)
                                            .enumerate()
                                        {
                                            // T2290: the thumb-box
                                            // response (click-sensed,
                                            // see `render_grid_thumb_box`)
                                            // carries this cell's
                                            // context menu.
                                            let mut thumb_response: Option<
                                                egui::Response,
                                            > = None;
                                            ui.vertical(|ui| {
                                                ui.set_width(cell);
                                                thumb_response = Some(
                                                    Self::render_grid_thumb_box(
                                                        ui, *item, cell,
                                                    ),
                                                );
                                                ui.label(format!(
                                                    "[{}]",
                                                    item.kind.label()
                                                ));
                                                ui.label(&item.name)
                                                    .on_hover_text(media_item_hover_text(item));
                                                // T2298: same compact
                                                // duration chip as list
                                                // rows, under the name,
                                                // only when known.
                                                if let Some(duration) =
                                                    format_media_duration(item.duration_sec)
                                                {
                                                    ui.label(
                                                        egui::RichText::new(duration)
                                                            .small()
                                                            .weak(),
                                                    );
                                                }
                                                if item.proxy_path.is_some() {
                                                    ui.label("Proxy");
                                                }
                                                ui.label(status_label.as_str());
                                                Self::render_add_to_timeline_button(
                                                    ui,
                                                    *item,
                                                    &mut grid_actions,
                                                );
                                            });
                                            if let Some(thumb_response) = &thumb_response
                                            {
                                                // T2439 (R5): same drag
                                                // payload as list rows.
                                                thumb_response.dnd_set_drag_payload(
                                                    PoolDragPayload::for_item(item),
                                                );
                                                Self::render_item_context_menu(
                                                    thumb_response,
                                                    *item,
                                                    &mut grid_actions,
                                                    &mut grid_removals,
                                                    &mut grid_reveals,
                                                );
                                            }
                                            if (index + 1) % columns == 0 {
                                                ui.end_row();
                                            }
                                        }
                                        (grid_actions, grid_removals, grid_reveals)
                                    })
                                    .inner;
                            actions.extend(grid_actions);
                            (Vec::new(), grid_removals, grid_reveals, Vec::new())
                        }
                    }
                })
                .inner;
        actions.extend(pending_list_actions);
        // Apply list-row assignment clicks now that the scroll
        // closure (and its borrowed `visible` refs) has returned.
        // Unknown items/bins are rejected by `assign_to_bin`
        // itself, so a click racing a deletion this frame is a
        // no-op rather than a stale assignment.
        for (media_id, bin_id) in pending_bin_assignments {
            self.assign_to_bin(&media_id, bin_id.as_deref());
        }
        // T2290: apply this frame's context-menu pendings now that
        // the scroll closure (and its borrowed `visible` refs) has
        // returned -- the same deferred point as the bin assignments
        // above, never during render. Removal goes through the
        // backend [`Self::remove`] (pool entry + probe/bin
        // bookkeeping only; the file and any timeline clips made
        // from the item are untouched -- see
        // [`context_menu_actions_for`]); an unknown id (already gone
        // this frame) is a silent no-op, matching `assign_to_bin`.
        // Reveal spawns via [`reveal_media_path`] with the path
        // cloned out first (ending the `get` borrow), and its
        // outcome -- success text, or the backend error verbatim
        // (missing file, unsupported platform) -- replaces
        // `item_action_status`, shown under the bins row next frame
        // (the `bin_status` / render-cache `last_error` pattern).
        for media_id in pending_item_removals {
            let name = self.get(media_id).map(|item| item.name.clone());
            if self.remove(media_id) {
                if let Some(name) = name {
                    self.item_action_status =
                        format!("Removed \"{name}\" from the pool");
                }
            }
        }
        for media_id in pending_item_reveals {
            let path = self.get(media_id).map(|item| item.path.clone());
            self.item_action_status = match path {
                Some(path) => match reveal_media_path(&path) {
                    Ok(()) => {
                        format!("Revealed {} in the file explorer.", path.display())
                    }
                    Err(error) => error,
                },
                None => "Reveal failed: item is no longer in the pool".to_string(),
            };
        }
        actions
    }
}

// ---------------------------------------------------------------------------
// MediaPool thumbnail cache integration (MIGRATION 3.7.2, pure backend)
// ---------------------------------------------------------------------------
//
// A second `impl MediaPool` block, deliberately separate from the
// main one above (and from the bins region inside it): the cache
// lookups below are stateless path/freshness derivations over the
// pooled items, with no probe, panel, or bin state involved.

impl MediaPool {
    /// Cache path of pooled item `id`'s thumbnail for a display slot
    /// `target_width` pixels wide: [`thumbnail_cache_path`] of
    /// `cache_dir` (caller-supplied; choosing/creating it is the app
    /// follow-up) with `target_width` snapped by
    /// [`nearest_thumbnail_width`] to a [`THUMBNAIL_WIDTHS`] preset.
    /// `None` when `id` is not currently pooled (unknown or removed
    /// media) -- never a path for a non-pool id, so a stale caller
    /// cannot resurrect a removed item's thumbnail through here.
    /// Pure: whether the returned file exists or is fresh is a
    /// separate question (see [`thumbnail_is_fresh`] /
    /// [`needs_thumbnail`], against the item's `path`).
    pub fn thumbnail_path_for(
        &self,
        id: &MediaId,
        cache_dir: &Path,
        target_width: u32,
    ) -> Option<PathBuf> {
        self.get(*id)?;
        Some(thumbnail_cache_path(
            cache_dir,
            id,
            nearest_thumbnail_width(target_width),
        ))
    }

    /// Thumbnail generation requests for the whole pool at
    /// [`DEFAULT_THUMBNAIL_WIDTH`]: one `(id, path)` per pooled item
    /// whose cache thumbnail at that width is missing or stale
    /// ([`needs_thumbnail`] against the item's original `path` --
    /// not its proxy), in pool insertion order. Fresh thumbnails
    /// are excluded; an empty pool (or an all-fresh pool) yields an
    /// empty vec. Synchronous metadata checks only -- nothing is
    /// generated, spawned, or uploaded here: the app follow-up
    /// walks this list on a worker thread (see the spawn snippet on
    /// [`thumbnail_cache_path`]), gated on the pool generation
    /// still being current ([`Self::is_generation_current`]).
    ///
    /// Every pooled item is considered regardless of kind or probe
    /// state (a not-yet-probed or audio item with no fresh thumbnail
    /// is listed; the generation follow-up decides capturability --
    /// e.g. an audio-only file has no video frame to grab). An item
    /// whose source file is currently missing is listed too,
    /// because [`thumbnail_is_fresh`] is `false` without a source
    /// to compare against; generation for it will simply fail or
    /// be skipped by the caller.
    pub fn pool_thumbnail_requests(&self, cache_dir: &Path) -> Vec<(MediaId, PathBuf)> {
        self.items
            .iter()
            .filter_map(|item| {
                let path = thumbnail_cache_path(cache_dir, &item.id, DEFAULT_THUMBNAIL_WIDTH);
                needs_thumbnail(&path, &item.path).then_some((item.id, path))
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Media pool -> timeline conversion (glue)
// ---------------------------------------------------------------------------

/// Fallback clip duration (seconds) for a pooled item whose duration is
/// unknown (`duration_sec: None`, e.g. not yet probed or a still image).
pub const DEFAULT_MEDIA_CLIP_DURATION_SEC: f64 = 5.0;

/// Bucket count for the whole-clip peaks [`media_item_to_timeline_clip`]
/// looks up via [`crate::waveform::cached_peaks_for_media`] (T1496).
/// That lookup is exact-match -- a sidecar hits only when its stored
/// bucket count equals the requested count -- so this must be the count
/// peaks were decoded at. `waveform::decode_peaks_for_media` takes its
/// bucket count as a parameter and `waveform.rs` defines no
/// bucket-count constant; its sole production caller (the app's
/// waveform spawn) passes `128`, and a successful decode saves the
/// sidecar at exactly that count. Keep this in sync with that call
/// site: a mismatch is simply a cache miss (the clip paints solid,
/// `peaks: None`), never a decode on this path.
pub const TIMELINE_CLIP_PEAK_BUCKETS: usize = 128;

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
///
/// Peaks (T1496, per the T1433 finding that this conversion attached
/// none, so every clip/overview strip painted flat): when a valid
/// peaks sidecar already exists for `item.path` at
/// [`TIMELINE_CLIP_PEAK_BUCKETS`] buckets, its whole-clip peaks are
/// attached via [`timeline::TimelineClip::with_peaks`] -- the
/// resolution painting expects, as
/// [`timeline::peaks_for_clip_range`] stretches the stored peaks
/// across the clip rect unchanged. This is cache-only: no audio is
/// decoded here (this conversion never spawns a decode); decoding
/// happens in the pool probe/decode flow elsewhere (the
/// `waveform::decode_peaks_for_media` worker), which generates the
/// cache sidecar this lookup reads. A missing, stale, or
/// wrong-resolution cache -- or an empty one -- leaves `peaks` as
/// `None`, exactly as before. There is deliberately no
/// [`MediaKind`] guard: media that was never decoded has no sidecar
/// (a miss), and whatever valid cached peaks exist are attached.
pub fn media_item_to_timeline_clip(
    item: &MediaItem,
    track: usize,
    start_sec: f32,
) -> timeline::TimelineClip {
    let duration_sec = item.duration_sec.unwrap_or(DEFAULT_MEDIA_CLIP_DURATION_SEC) as f32;
    let clip = timeline::TimelineClip::new(
        track,
        start_sec,
        duration_sec,
        item.name.clone(),
        timeline_color_for_kind(item.kind),
    );
    match crate::waveform::cached_peaks_for_media(&item.path, TIMELINE_CLIP_PEAK_BUCKETS) {
        Some(peaks) if !peaks.is_empty() => clip.with_peaks(peaks),
        _ => clip,
    }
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

// ---------------------------------------------------------------------------
// Reveal a media file in the OS file explorer (T2017)
// ---------------------------------------------------------------------------

/// Non-spawning `(program, args)` builder for [`reveal_media_path`],
/// per platform: Windows `("explorer", ["/select,<path>"])`, macOS
/// `("open", ["-R", "<path>"])`, Linux `("xdg-open", ["<parent>"])`
/// for an existing file (`xdg-open` has no select-a-file mode, so
/// its containing folder is opened). This is a delegate to the
/// same-named builder in `crate::render_cache_panel`
/// (`pub fn reveal_command(path: &Path) -> Option<(String, Vec<String>)>`),
/// shared so the two panels can never drift apart; on a platform
/// with no builder arm (Android, other Unix/non-Unix) it returns
/// the empty sentinel `("", vec![])` and [`reveal_media_path`]
/// errors without ever spawning it. Pure: spawns nothing (the
/// underlying Linux arm does one read-only metadata stat).
pub fn reveal_command(path: &Path) -> (String, Vec<String>) {
    crate::render_cache_panel::reveal_command(path)
        .unwrap_or_else(|| (String::new(), Vec::new()))
}

/// Reveal `path` (select it, or open its folder) in the operating
/// system's file explorer, for a "show in folder"/reveal action on
/// a pooled media file.
///
/// Reuse, not a second spawn implementation: after the file guard
/// below this delegates to
/// `crate::render_cache_panel::reveal_in_file_explorer`
/// (`pub fn reveal_in_file_explorer(path: &Path) -> Result<(), String>`,
/// same crate), which builds the per-platform command via its
/// `reveal_command` (see [`reveal_command`] for the shapes) and
/// spawns it without waiting — on Windows
/// `Command::new("explorer")` with the single
/// `"/select,<path>"` argument, macOS `open -R`, Linux
/// `xdg-open` on the file's parent.
///
/// File guard, checked first (following links, so a broken symlink
/// counts as missing): `path` must be an existing regular file.
/// A missing/unreadable path is an `Err` naming `path`, and an
/// existing directory (or other non-file) is an `Err` naming
/// `path` and stating a file was expected — unlike the cache
/// panel, whose reveal target legitimately is a directory. On
/// Android there is no supported reveal, so an existing file
/// returns `Err("unsupported on android")`; other unsupported
/// platforms surface the delegate's `"unsupported platform"` error.
pub fn reveal_media_path(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(format!(
                "cannot reveal {} in file explorer: expected a file, \
                 but the path is not a file",
                path.display()
            ));
        }
        Err(error) => {
            return Err(format!(
                "cannot reveal {} in file explorer: path does not exist \
                 or cannot be accessed: {error}",
                path.display()
            ));
        }
    }
    if cfg!(target_os = "android") {
        return Err("unsupported on android".to_string());
    }
    crate::render_cache_panel::reveal_in_file_explorer(path)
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
    fn classify_rejects_url_like_paths_regardless_of_extension() {
        // T850/F1: a crafted project path must never classify as
        // importable media just because it ends in a media extension.
        for url in [
            "https://attacker.example/clip.mp4",
            "http://attacker.example/clip.mp4",
            "HTTP://attacker.example/clip.MP4",
            "HtTpS://attacker.example/song.mp3",
            "ftp://attacker.example/clip.mov",
            "ftps://attacker.example/clip.mov",
            "file:///tmp/clip.mp4",
            "FILE://host/clip.mp4",
            "rtmp://attacker.example/live.mp4",
            "rtmps://attacker.example/live.mp4",
            "data:video/mp4;base64,AAAA",
            "DATA:text/plain,hi",
            "//evil.example/clip.mp4",
            "  https://attacker.example/clip.mp4",
        ] {
            assert!(is_url_like_path(url), "{url}");
            assert_eq!(classify_path(Path::new(url)), MediaKind::Unknown, "{url}");
            assert!(!is_supported_media_path(Path::new(url)), "{url}");
        }
    }

    #[test]
    fn classify_keeps_normal_local_paths_unchanged() {
        // T850/F1 regression table: local paths (Windows drive,
        // relative, spaces, UNC) are not URL-like and classify as before.
        for (path, kind) in [
            (r"C:\media\clip.mp4", MediaKind::Video),
            ("C:/media/clip.mp4", MediaKind::Video),
            (r"media\my clip.mp4", MediaKind::Video),
            ("my clips/song one.mp3", MediaKind::Audio),
            ("./clip.mov", MediaKind::Video),
            ("/media/clip.mp4", MediaKind::Video),
            // UNC kept deliberately: OS-resolved local file (see
            // `is_url_like_path` docs), classifies by extension.
            (r"\\server\share\clip.mp4", MediaKind::Video),
            (r"\\server\share\song.mp3", MediaKind::Audio),
        ] {
            assert!(!is_url_like_path(path), "{path}");
            assert_eq!(classify_path(Path::new(path)), kind, "{path}");
            assert!(is_supported_media_path(Path::new(path)), "{path}");
        }
        // Non-URL lookalikes that stay local.
        assert!(!is_url_like_path("http-clip.mp4"));
        assert!(!is_url_like_path("data/clip.mp4"));
        assert!(!is_url_like_path(""));
    }

    #[test]
    fn probe_args_put_protocol_whitelist_before_input() {
        // T850/F1: exact probe argv; the whitelist pair precedes `-i`.
        // This builder backs probe_with_program /
        // probe_duration_with_program / spawn_probe_thread.
        let args = build_probe_args(Path::new("clip.mp4"));
        let expected: Vec<OsString> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "clip.mp4",
        ]
        .iter()
        .map(|s| OsString::from(*s))
        .collect();
        assert_eq!(args, expected);
        let wl = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("protocol whitelist present");
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert!(wl < i);
    }

    #[test]
    fn pool_add_paths_rejects_url_like_but_keeps_local() {
        let mut pool = MediaPool::new();
        let added = pool.add_paths([
            PathBuf::from("https://attacker.example/clip.mp4"),
            PathBuf::from("//evil.example/clip.mp4"),
            PathBuf::from("/media/clip.mp4"),
            PathBuf::from(r"C:\media\song.mp3"),
        ]);
        assert_eq!(added.len(), 2);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.items()[0].kind, MediaKind::Video);
        // A URL added via the id-returning add_path (project seeding)
        // classifies Unknown, so request_probes never probes it.
        for item in pool.items.iter_mut() {
            item.duration_sec = Some(1.0); // locals already probed
        }
        let id = pool.add_path("https://attacker.example/clip.mp4");
        assert_eq!(pool.get(id).map(|item| item.kind), Some(MediaKind::Unknown));
        assert_eq!(
            pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]),
            0
        );
        assert!(!pool.probe_pending.contains(&id));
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
        let probe = MediaProbe {
            duration: Some(12.5),
            width: Some(1920),
            height: Some(1080),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        assert_eq!(duration_from_probe(&probe), Some(12.5));

        let mut item = MediaItem::new("/media/clip.mp4");
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.duration_sec, Some(12.5));
        assert_eq!(item.width, Some(1920));
        assert_eq!(item.height, Some(1080));
        assert_eq!(item.has_video, Some(true));
        assert_eq!(item.has_audio, Some(true));
        let ratio = item.aspect_ratio().expect("1920x1080 has an aspect ratio");
        assert!((ratio - 1920.0 / 1080.0).abs() < 1e-6, "got {ratio}");
        assert!(!item.is_audio_only());
        // Every non-probe pooled field is untouched by probe mapping.
        assert_eq!(item.kind, MediaKind::Video);
        assert_eq!(item.name, "clip.mp4");
        assert_eq!(item.path, PathBuf::from("/media/clip.mp4"));
    }

    #[test]
    fn apply_media_probe_sanitizes_zero_and_overflow_dimensions() {
        // Zero dimensions sanitize to None, clearing any earlier value;
        // stream flags are set from the probe (audio-only here).
        let probe = MediaProbe {
            duration: Some(7.25),
            width: Some(0),
            height: Some(0),
            has_video: false,
            has_audio: true,
            ..Default::default()
        };
        let mut item = MediaItem::new("/media/song.mp3");
        item.width = Some(1920);
        item.height = Some(1080);
        item.has_video = Some(true);
        item.has_audio = Some(false);
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.duration_sec, Some(7.25));
        assert_eq!(item.width, None);
        assert_eq!(item.height, None);
        assert_eq!(item.has_video, Some(false));
        assert_eq!(item.has_audio, Some(true));
        assert_eq!(item.aspect_ratio(), None);
        assert!(item.is_audio_only());
        // Clone carries the probed fields and stays equal.
        assert_eq!(item.clone(), item);

        // Dimensions too large for u32 also sanitize to None.
        let probe = MediaProbe {
            width: Some(u64::from(u32::MAX) + 1),
            height: Some(1080),
            has_video: true,
            has_audio: false,
            ..Default::default()
        };
        let mut item = MediaItem::new("/media/clip.mp4");
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.width, None);
        assert_eq!(item.height, Some(1080));
        assert_eq!(item.has_video, Some(true));
        assert_eq!(item.has_audio, Some(false));
        assert!(!item.is_audio_only());

        // The new fields participate in equality.
        let mut other = MediaItem::new("/media/clip.mp4");
        other.height = Some(1080);
        assert_ne!(other, item);
    }

    #[test]
    fn apply_media_probe_carries_par_fps_codec_hdr_and_loudness() {
        // Synthetic probe mirroring `synthetic_usable_probe`, extended
        // with every carried field (PAR/SAR, fps, codec, HDR colour
        // tags, loudness): no filesystem, no host ffprobe.
        let loudness = LoudnormStats {
            input_i: -23.5,
            input_tp: -1.2,
            input_lra: 7.0,
            input_thresh: -34.0,
            target_offset: 0.4,
        };
        let probe = MediaProbe {
            duration: Some(12.5),
            width: Some(1440),
            height: Some(1080),
            frame_rate: Some(23.976),
            video_codec: Some("h264".to_string()),
            pixel_aspect_ratio: Some(4.0 / 3.0),
            sample_aspect_ratio: Some("4:3".to_string()),
            color_primaries: Some("bt2020".to_string()),
            color_transfer: Some("smpte2084".to_string()),
            color_space: Some("bt2020nc".to_string()),
            has_video: true,
            has_audio: true,
            loudness: Some(loudness),
            ..Default::default()
        };
        let mut item = MediaItem::new("/media/clip.mp4");
        // Non-probe fields must survive the apply untouched.
        item.peaks = Some(vec![0.25, 0.5]);
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.duration_sec, Some(12.5));
        assert_eq!(item.pixel_aspect_ratio, Some(4.0 / 3.0));
        assert_eq!(item.sample_aspect_ratio.as_deref(), Some("4:3"));
        assert_eq!(item.frame_rate, Some(23.976));
        assert_eq!(item.video_codec.as_deref(), Some("h264"));
        assert_eq!(item.color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(item.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(item.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(item.loudness, Some(loudness));
        assert_eq!(item.peaks, Some(vec![0.25, 0.5]));
        // Clone carries every carried field and stays equal; the
        // manual Debug names them.
        assert_eq!(item.clone(), item);
        let debug = format!("{item:?}");
        for field in [
            "pixel_aspect_ratio",
            "sample_aspect_ratio",
            "frame_rate",
            "video_codec",
            "color_primaries",
            "color_transfer",
            "color_space",
            "loudness",
        ] {
            assert!(debug.contains(field), "Debug missing {field}: {debug}");
        }
        // The carried fields participate in equality.
        let mut other = item.clone();
        other.frame_rate = Some(25.0);
        assert_ne!(other, item);
        let mut other = item.clone();
        other.loudness = Some(LoudnormStats {
            input_i: -20.0,
            ..loudness
        });
        assert_ne!(other, item);
    }

    #[test]
    fn apply_media_probe_absent_carried_fields_overwrite_to_none() {
        // Overwrite semantics (matching width/height): applying a
        // probe that lacks the carried fields clears any earlier
        // values -- no stale retention. Duration is the one
        // exception (absent/unusable keeps the earlier value), and
        // non-probe fields (peaks here) are untouched.
        let mut item = MediaItem::new("/media/clip.mp4");
        item.duration_sec = Some(3.0);
        item.peaks = Some(vec![0.75]);
        item.pixel_aspect_ratio = Some(4.0 / 3.0);
        item.sample_aspect_ratio = Some("4:3".to_string());
        item.frame_rate = Some(23.976);
        item.video_codec = Some("h264".to_string());
        item.color_primaries = Some("bt2020".to_string());
        item.color_transfer = Some("smpte2084".to_string());
        item.color_space = Some("bt2020nc".to_string());
        item.loudness = Some(LoudnormStats {
            input_i: -23.5,
            input_tp: -1.2,
            input_lra: 7.0,
            input_thresh: -34.0,
            target_offset: 0.4,
        });
        apply_media_probe(&mut item, &MediaProbe::default());
        assert_eq!(item.pixel_aspect_ratio, None);
        assert_eq!(item.sample_aspect_ratio, None);
        assert_eq!(item.frame_rate, None);
        assert_eq!(item.video_codec, None);
        assert_eq!(item.color_primaries, None);
        assert_eq!(item.color_transfer, None);
        assert_eq!(item.color_space, None);
        assert_eq!(item.loudness, None);
        // Duration (T1916 region) and peaks are preserved.
        assert_eq!(item.duration_sec, Some(3.0));
        assert_eq!(item.peaks, Some(vec![0.75]));
    }

    #[test]
    fn aspect_ratio_and_is_audio_only_cases() {
        let item = MediaItem::new("/media/clip.mp4");
        // Unprobed: no ratio, never audio-only.
        assert_eq!(item.aspect_ratio(), None);
        assert!(!item.is_audio_only());

        // One dimension alone (or a directly-set zero) yields no ratio.
        let mut item = MediaItem::new("/media/clip.mp4");
        item.width = Some(1920);
        assert_eq!(item.aspect_ratio(), None);
        item.width = Some(0);
        item.height = Some(1080);
        assert_eq!(item.aspect_ratio(), None);
        item.width = Some(1920);
        item.height = Some(0);
        assert_eq!(item.aspect_ratio(), None);

        item.height = Some(1080);
        let ratio = item.aspect_ratio().expect("1920x1080 ratio");
        assert!((ratio - 1920.0 / 1080.0).abs() < 1e-6, "got {ratio}");
        item.width = Some(1000);
        item.height = Some(1000);
        assert_eq!(item.aspect_ratio(), Some(1.0));
        item.width = Some(720);
        item.height = Some(480);
        assert_eq!(item.aspect_ratio(), Some(1.5));

        // is_audio_only: exactly has_video==Some(false) &&
        // has_audio==Some(true); unknown flags never count.
        for (has_video, has_audio, expected) in [
            (Some(false), Some(true), true),
            (Some(true), Some(true), false),
            (Some(false), Some(false), false),
            (Some(true), Some(false), false),
            (None, Some(true), false),
            (Some(false), None, false),
            (None, None, false),
        ] {
            let mut item = MediaItem::new("/media/clip.mp4");
            item.has_video = has_video;
            item.has_audio = has_audio;
            assert_eq!(
                item.is_audio_only(),
                expected,
                "has_video={has_video:?} has_audio={has_audio:?}"
            );
        }
    }

    #[test]
    fn editor_core_probe_without_usable_duration_leaves_duration_unchanged() {
        for duration in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let probe = MediaProbe {
                duration: duration,
                ..Default::default()
            };
            assert_eq!(duration_from_probe(&probe), None);
            let mut item = MediaItem::new("/media/clip.mp4");
            apply_media_probe(&mut item, &probe);
            assert_eq!(
                item.duration_sec, None,
                "duration {duration:?} must not map onto the item"
            );
        }
        // An existing duration is likewise preserved when the probe has
        // no usable duration (duration mapping never clears it; the
        // dimension/stream fields are set from the probe regardless --
        // see `apply_media_probe`).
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
        // The whole-probe program path likewise yields None there
        // (`MediaProbe` has no `PartialEq`, so no `assert_eq!` on it).
        assert!(
            probe_with_program(
                "definitely-missing-probe-xyz",
                Path::new("/nonexistent/clip.mp4"),
            )
            .is_none()
        );
    }

    #[test]
    fn probe_from_stderr_retains_whole_probe() {
        // Same 83.45s video sample as the duration test, plus an audio
        // stream: the whole probe (not just duration) is retained.
        let stderr = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':\n\
              Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s\n\
              Stream #0:0(und): Video: h264 (High), yuv420p(progressive), \
            1920x1080 [SAR 1:1 DAR 16:9], 25 fps\n\
              Stream #0:1(und): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s\n";
        let probe = probe_from_stderr(stderr);
        let duration = probe.duration.expect("duration retained");
        assert!((duration - 83.45).abs() < 1e-9, "got {duration}");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert!(probe.has_video);
        assert!(probe.has_audio);
        // And it maps onto an item in one apply.
        let mut item = MediaItem::new("/media/clip.mp4");
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.duration_sec, Some(duration));
        assert_eq!(item.width, Some(1920));
        assert_eq!(item.height, Some(1080));
        assert_eq!(item.has_video, Some(true));
        assert_eq!(item.has_audio, Some(true));

        // Audio-only stderr: no dimensions, audio flag only.
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:03:00.00, start: 0.025056, bitrate: 128 kb/s\n\
              Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s\n";
        let probe = probe_from_stderr(stderr);
        assert_eq!(probe.duration, Some(180.0));
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        let mut item = MediaItem::new("/media/song.mp3");
        apply_media_probe(&mut item, &probe);
        assert!(item.is_audio_only());
        assert_eq!(item.aspect_ratio(), None);

        // Garbage stderr yields the default probe (duration view: None).
        let probe = probe_from_stderr("");
        assert_eq!(probe.duration, None);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert!(!probe.has_video);
        assert!(!probe.has_audio);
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
    fn pool_drag_payload_uses_probed_duration_or_fallback() {
        // T2439 (R5): the drag payload carries the item identity plus
        // a sanitized ghost-width duration (probed, else the 5s
        // fallback `add_pool_item` would use). The egui payload
        // round-trip itself needs a live pointer drag and is not
        // exercised headlessly; this pins the pure constructor.
        let mut item = MediaItem::new("/media/clip.mp4");
        let unknown = PoolDragPayload::for_item(&item);
        assert_eq!(unknown.media_id, item.id);
        assert_eq!(unknown.duration_sec, DEFAULT_MEDIA_CLIP_DURATION_SEC as f32);
        item.duration_sec = Some(12.5);
        assert_eq!(PoolDragPayload::for_item(&item).duration_sec, 12.5);
        for bad in [Some(0.0), Some(-3.0), Some(f64::NAN), Some(f64::INFINITY), Some(f64::MAX)] {
            item.duration_sec = bad;
            assert_eq!(
                PoolDragPayload::for_item(&item).duration_sec,
                DEFAULT_MEDIA_CLIP_DURATION_SEC as f32,
                "bad duration {bad:?} must fall back"
            );
        }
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
        assert_eq!(item.probe_error, None);
        assert_eq!(item.width, None);
        assert_eq!(item.height, None);
        assert_eq!(item.has_video, None);
        assert_eq!(item.has_audio, None);
        assert_eq!(item.pixel_aspect_ratio, None);
        assert_eq!(item.sample_aspect_ratio, None);
        assert_eq!(item.frame_rate, None);
        assert_eq!(item.video_codec, None);
        assert_eq!(item.color_primaries, None);
        assert_eq!(item.color_transfer, None);
        assert_eq!(item.color_space, None);
        assert_eq!(item.loudness, None);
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
    fn proxy_queue_new_and_default_are_empty() {
        // T2193: `new()` and the manual `Default` agree, and every
        // operation on an empty queue is a harmless no-op.
        for queue in [ProxyQueue::new(), ProxyQueue::default()] {
            assert!(queue.is_empty());
            assert_eq!(queue.len(), 0);
            assert_eq!(queue.next_queued(), None);
            assert_eq!(queue.job_for(MediaId(101)), None);
        }
        let mut queue = ProxyQueue::new();
        assert_eq!(queue.claim_next(), None);
        assert!(!queue.finish(MediaId(101), Ok(())));
        assert!(!queue.finish(MediaId(101), Err("boom".to_string())));
        assert_eq!(queue.clear_finished(), 0);
        assert!(queue.is_empty());
    }

    #[test]
    fn proxy_queue_enqueue_dedupes_active_and_requeues_finished_in_place() {
        // T2193: dedupe by media_id -- Queued/Running reject a second
        // enqueue unchanged; Done/Failed are replaced in place (new
        // paths, back to Queued, same queue position) and requeue.
        let a = MediaId(101);
        let b = MediaId(102);
        let mut queue = ProxyQueue::new();

        assert!(queue.enqueue(
            a,
            PathBuf::from("/media/a.mp4"),
            PathBuf::from("/media/proxies/a.mp4"),
        ));
        assert_eq!(queue.len(), 1);
        let job = queue.job_for(a).expect("job a queued");
        assert_eq!(job.media_id, a);
        assert_eq!(job.source_path, PathBuf::from("/media/a.mp4"));
        assert_eq!(job.proxy_path, PathBuf::from("/media/proxies/a.mp4"));
        assert_eq!(job.state, ProxyJobState::Queued);

        // Queued: a second enqueue (even with different paths) is
        // refused and changes nothing.
        assert!(!queue.enqueue(
            a,
            PathBuf::from("/media/other.mp4"),
            PathBuf::from("/media/proxies/other.mp4"),
        ));
        assert_eq!(queue.len(), 1);
        let job = queue.job_for(a).expect("job a still queued");
        assert_eq!(job.source_path, PathBuf::from("/media/a.mp4"));
        assert_eq!(job.proxy_path, PathBuf::from("/media/proxies/a.mp4"));
        assert_eq!(job.state, ProxyJobState::Queued);

        assert!(queue.enqueue(b, "/media/b.mp4", "/media/proxies/b.mp4"));

        // Running: still refused, unchanged.
        assert_eq!(queue.claim_next(), Some(a));
        assert!(!queue.enqueue(
            a,
            PathBuf::from("/media/other.mp4"),
            PathBuf::from("/media/proxies/other.mp4"),
        ));
        let job = queue.job_for(a).expect("job a running");
        assert_eq!(job.proxy_path, PathBuf::from("/media/proxies/a.mp4"));
        assert_eq!(job.state, ProxyJobState::Running);

        // Failed: re-enqueue replaces paths, requeues, and keeps the
        // job's position (it is ahead of b, so it is next again).
        assert!(queue.finish(a, Err("ffmpeg missing".to_string())));
        assert_eq!(
            queue.job_for(a).expect("job a failed").state,
            ProxyJobState::Failed("ffmpeg missing".to_string())
        );
        assert!(queue.enqueue(
            a,
            PathBuf::from("/media/a2.mp4"),
            PathBuf::from("/media/proxies/a2.mp4"),
        ));
        assert_eq!(queue.len(), 2);
        let job = queue.job_for(a).expect("job a requeued");
        assert_eq!(job.source_path, PathBuf::from("/media/a2.mp4"));
        assert_eq!(job.proxy_path, PathBuf::from("/media/proxies/a2.mp4"));
        assert_eq!(job.state, ProxyJobState::Queued);
        assert_eq!(queue.next_queued().expect("a first").media_id, a);
        assert_eq!(queue.claim_next(), Some(a));

        // Done: also replaced + requeued in place.
        assert!(queue.finish(a, Ok(())));
        assert_eq!(queue.job_for(a).expect("job a done").state, ProxyJobState::Done);
        assert!(queue.enqueue(a, "/media/a3.mp4", "/media/proxies/a3.mp4"));
        assert_eq!(queue.len(), 2);
        let job = queue.job_for(a).expect("job a requeued again");
        assert_eq!(job.source_path, PathBuf::from("/media/a3.mp4"));
        assert_eq!(job.proxy_path, PathBuf::from("/media/proxies/a3.mp4"));
        assert_eq!(job.state, ProxyJobState::Queued);
        assert_eq!(queue.next_queued().expect("a first again").media_id, a);
    }

    #[test]
    fn proxy_queue_claim_next_is_fifo_and_single_flight() {
        // T2193: claim flips the first Queued job to Running; while
        // any job is Running every further claim refuses with None
        // (export-queue T973 claim semantics), even though
        // `next_queued` still reports the queued job behind it.
        let (a, b) = (MediaId(201), MediaId(202));
        let mut queue = ProxyQueue::new();
        assert!(queue.enqueue(a, "/media/a.mp4", "/media/proxies/a.mp4"));
        assert!(queue.enqueue(b, "/media/b.mp4", "/media/proxies/b.mp4"));

        assert_eq!(queue.next_queued().expect("a queued").media_id, a);
        assert_eq!(queue.claim_next(), Some(a));
        assert_eq!(queue.job_for(a).expect("a running").state, ProxyJobState::Running);
        // Single-flight refusal: no state change for b.
        assert_eq!(queue.claim_next(), None);
        assert_eq!(queue.job_for(b).expect("b queued").state, ProxyJobState::Queued);
        // ...but the snapshot picker still sees b (not a reservation).
        assert_eq!(queue.next_queued().expect("b queued").media_id, b);

        assert!(queue.finish(a, Ok(())));
        assert_eq!(queue.claim_next(), Some(b));
        assert!(queue.finish(b, Err("boom".to_string())));
        assert_eq!(
            queue.job_for(b).expect("b failed").state,
            ProxyJobState::Failed("boom".to_string())
        );
        // Nothing queued any more.
        assert_eq!(queue.next_queued(), None);
        assert_eq!(queue.claim_next(), None);
    }

    #[test]
    fn proxy_queue_finish_only_transitions_running_jobs() {
        // T2193: finish on a Queued/Done/Failed/unknown job is a
        // no-op returning false (a late result must not overwrite a
        // re-queued or already-finished job).
        let (a, b) = (MediaId(301), MediaId(302));
        let mut queue = ProxyQueue::new();
        assert!(queue.enqueue(a, "/media/a.mp4", "/media/proxies/a.mp4"));
        assert!(queue.enqueue(b, "/media/b.mp4", "/media/proxies/b.mp4"));

        // Queued: not finishable.
        assert!(!queue.finish(b, Ok(())));
        assert_eq!(queue.job_for(b).expect("b queued").state, ProxyJobState::Queued);
        assert!(!queue.finish(b, Err("early".to_string())));
        assert_eq!(queue.job_for(b).expect("b queued").state, ProxyJobState::Queued);

        // Unknown id: not finishable.
        assert!(!queue.finish(MediaId(999), Ok(())));

        assert_eq!(queue.claim_next(), Some(a));
        assert!(queue.finish(a, Ok(())));
        assert_eq!(queue.job_for(a).expect("a done").state, ProxyJobState::Done);
        // Done: a duplicate/late result changes nothing.
        assert!(!queue.finish(a, Err("late".to_string())));
        assert_eq!(queue.job_for(a).expect("a done").state, ProxyJobState::Done);
        assert!(!queue.finish(a, Ok(())));

        assert_eq!(queue.claim_next(), Some(b));
        assert!(queue.finish(b, Err("boom".to_string())));
        assert!(!queue.finish(b, Ok(())));
        assert_eq!(
            queue.job_for(b).expect("b failed").state,
            ProxyJobState::Failed("boom".to_string())
        );
    }

    #[test]
    fn proxy_queue_clear_finished_removes_only_done_and_failed() {
        // T2193: clear_finished (export-queue T2070 semantics)
        // removes Done/Failed only, returns the count, and leaves
        // Running/Queued jobs untouched in queue order.
        let (a, b, c, d) = (MediaId(401), MediaId(402), MediaId(403), MediaId(404));
        let mut queue = ProxyQueue::new();
        for id in [a, b, c, d] {
            assert!(queue.enqueue(
                id,
                format!("/media/{id}.mp4"),
                format!("/media/proxies/{id}.mp4"),
            ));
        }
        assert_eq!(queue.claim_next(), Some(a));
        assert!(queue.finish(a, Ok(())));
        assert_eq!(queue.claim_next(), Some(b));
        assert!(queue.finish(b, Err("boom".to_string())));
        assert_eq!(queue.claim_next(), Some(c)); // c stays Running, d Queued

        assert_eq!(queue.clear_finished(), 2);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.job_for(a), None);
        assert_eq!(queue.job_for(b), None);
        assert_eq!(queue.job_for(c).expect("c running").state, ProxyJobState::Running);
        assert_eq!(queue.job_for(d).expect("d queued").state, ProxyJobState::Queued);
        assert_eq!(queue.next_queued().expect("d queued").media_id, d);
        // Idempotent when nothing else is finished.
        assert_eq!(queue.clear_finished(), 0);

        // The survivors keep their order: after c finishes, d is the
        // only claimable job, and clearing then takes c alone.
        assert!(queue.finish(c, Ok(())));
        assert_eq!(queue.claim_next(), Some(d));
        assert_eq!(queue.clear_finished(), 1);
        assert_eq!(queue.job_for(c), None);
        assert_eq!(queue.job_for(d).expect("d running").state, ProxyJobState::Running);
    }

    #[test]
    fn media_pool_proxy_queue_defaults_empty_and_clear_resets_it() {
        // T2193: the pool field defaults empty via derive(Default)
        // (both constructors), accepts jobs for pooled items, and
        // `clear()` drops the queue with the items it keys against.
        for pool in [MediaPool::new(), MediaPool::default()] {
            assert!(pool.proxy_queue.is_empty());
            assert_eq!(pool.proxy_queue.len(), 0);
        }

        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        let source_path = pool
            .get(id)
            .expect("clip pooled")
            .path
            .as_path()
            .to_path_buf();
        assert!(pool
            .proxy_queue
            .enqueue(id, source_path, PathBuf::from("/media/proxies/clip.mp4")));
        assert_eq!(pool.proxy_queue.claim_next(), Some(id));

        pool.clear();
        assert!(pool.is_empty());
        assert!(pool.proxy_queue.is_empty());
        assert_eq!(pool.proxy_queue.job_for(id), None);
        // No stale Running job survives to block the flight slot.
        assert_eq!(pool.proxy_queue.claim_next(), None);
    }

    #[test]
    fn proxy_options_default_mirrors_tauri_ingest_h264() {
        // T2215: lane (a) constants (ingest.rs line 1533), not lane
        // (b)'s medium preset (media_ops.rs lines 125-128).
        let opts = ProxyOptions::default();
        assert_eq!(opts.scale, None);
        assert_eq!(opts.crf, 24);
        assert_eq!(opts.preset, "veryfast");
        assert!(opts.hwaccel);
        assert!(!opts.strip_audio);
        assert_eq!(opts.threads, 0);
    }

    #[test]
    fn build_proxy_args_golden_argv_with_spaces_in_paths() {
        // T2215: full golden argv for the lane-(a) h264 form
        // (ingest.rs 1498-1596): program first, each path one element
        // (spaces preserved verbatim, no quoting), `-progress pipe:1`
        // after the output. 1920x1080 is the even half-size of a
        // 3840x2160 source under `proxy_dimensions` (ingest.rs 682-706).
        let os = |parts: &[&str]| -> Vec<OsString> {
            parts.iter().map(|part| OsString::from(*part)).collect()
        };
        let opts = ProxyOptions {
            scale: Some((1920, 1080)),
            threads: 4,
            ..ProxyOptions::default()
        };
        let args = build_proxy_args(
            Path::new("/opt/ffmpeg/ffmpeg"),
            Path::new("/media/my clips/interview final.mov"),
            Path::new("/media/proxies/interview final.proxy.mp4"),
            &opts,
        );
        assert_eq!(
            args,
            os(&[
                "/opt/ffmpeg/ffmpeg",
                "-y",
                "-hide_banner",
                "-nostdin",
                "-loglevel",
                "error",
                "-hwaccel",
                "auto",
                "-i",
                "/media/my clips/interview final.mov",
                "-threads",
                "4",
                "-vf",
                "scale=1920:1080:flags=bicubic,format=yuv420p",
                "-map",
                "0:v:0",
                "-map",
                "0:a:0?",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "24",
                "-g",
                "12",
                "-bf",
                "0",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
                "/media/proxies/interview final.proxy.mp4",
                "-progress",
                "pipe:1",
                "-nostats",
            ])
        );
    }

    #[test]
    fn build_proxy_args_strip_audio_no_hwaccel_and_unsized_scale() {
        // T2215: strip audio is `-an` with no map/AAC (ingest.rs
        // 1527-1541), hwaccel off drops the pair (software retry), and
        // an unsized (or zero-dimension) scale is `format=yuv420p` only.
        let args = build_proxy_args(
            Path::new("ffmpeg"),
            Path::new("a.mov"),
            Path::new("a.proxy.mp4"),
            &ProxyOptions {
                crf: 28,
                preset: "fast".to_string(),
                hwaccel: false,
                strip_audio: true,
                ..ProxyOptions::default()
            },
        );
        assert!(args.contains(&OsString::from("-an")), "{args:?}");
        assert!(!args.contains(&OsString::from("-hwaccel")), "{args:?}");
        assert!(!args.contains(&OsString::from("aac")), "{args:?}");
        assert!(!args.contains(&OsString::from("0:a:0?")), "{args:?}");
        let vf_at = args
            .iter()
            .position(|arg| arg.to_str() == Some("-vf"))
            .expect("-vf present");
        assert_eq!(args[vf_at + 1], OsString::from("format=yuv420p"));

        // Zero dimension is treated as unsized, never emitted.
        let zero = build_proxy_args(
            Path::new("ffmpeg"),
            Path::new("a.mov"),
            Path::new("a.proxy.mp4"),
            &ProxyOptions {
                scale: Some((0, 720)),
                ..ProxyOptions::default()
            },
        );
        let zero_vf_at = zero
            .iter()
            .position(|arg| arg.to_str() == Some("-vf"))
            .expect("-vf present");
        assert_eq!(zero[zero_vf_at + 1], OsString::from("format=yuv420p"));
    }

    #[test]
    fn proxy_output_path_cases() {
        // T2215: `<stem>.proxy.mp4` under the proxy dir (documented
        // deviation from tauri's id/token naming, ingest.rs 769-775).
        let dir = Path::new("/media/proxies");
        assert_eq!(
            proxy_output_path(Path::new("/media/my clips/interview final.mov"), dir),
            PathBuf::from("/media/proxies/interview final.proxy.mp4")
        );
        assert_eq!(
            proxy_output_path(Path::new("/media/archive.tar.mp4"), dir),
            PathBuf::from("/media/proxies/archive.tar.proxy.mp4")
        );
        assert_eq!(
            proxy_output_path(Path::new("/media/clip"), dir),
            PathBuf::from("/media/proxies/clip.proxy.mp4")
        );
        assert_eq!(
            proxy_output_path(Path::new("/"), dir),
            PathBuf::from("/media/proxies/media.proxy.mp4")
        );
        assert_eq!(
            proxy_output_path(Path::new("clip.mp4"), Path::new("proxies")),
            PathBuf::from("proxies/clip.proxy.mp4")
        );
    }

    #[test]
    fn plan_proxy_job_builds_queued_job_and_dedupes() {
        // T2215: planning is pure (pool queue untouched), builds a
        // Queued job from the item's original path + planned output,
        // and refuses when the item is unknown or any job exists.
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/my clip.mov");
        let dir = Path::new("/media/proxies");

        let planned = plan_proxy_job(&pool, id, dir).expect("plan for pooled item");
        assert_eq!(
            planned,
            ProxyJob {
                media_id: id,
                source_path: PathBuf::from("/media/my clip.mov"),
                proxy_path: PathBuf::from("/media/proxies/my clip.proxy.mp4"),
                state: ProxyJobState::Queued,
            }
        );
        // Pure: nothing enqueued, and re-planning is idempotent.
        assert!(pool.proxy_queue.is_empty());
        assert_eq!(plan_proxy_job(&pool, id, dir), Some(planned));

        // Unknown item: no plan.
        assert_eq!(
            plan_proxy_job(&pool, media_id_for_path(Path::new("/media/nope.mp4")), dir),
            None
        );

        // Dedupe: once a job exists (Queued, then Done) planning refuses.
        assert!(pool.proxy_queue.enqueue(
            id,
            PathBuf::from("/media/my clip.mov"),
            PathBuf::from("/media/proxies/my clip.proxy.mp4"),
        ));
        assert_eq!(plan_proxy_job(&pool, id, dir), None);
        assert_eq!(pool.proxy_queue.claim_next(), Some(id));
        assert!(pool.proxy_queue.finish(id, Ok(())));
        assert_eq!(plan_proxy_job(&pool, id, dir), None);
    }

    #[test]
    fn proxy_part_path_derivation_cases() {
        // T2254: staging sibling = proxy file stem + ".part.mp4"
        // (multi-dot stems kept verbatim intention: final extension
        // only is dropped), same directory; stemless paths fall back
        // to the file name, then "media".
        assert_eq!(
            proxy_part_path(Path::new("/media/proxies/clip.proxy.mp4")),
            PathBuf::from("/media/proxies/clip.proxy.part.mp4")
        );
        assert_eq!(
            proxy_part_path(Path::new("/media/proxies/archive.tar.mp4")),
            PathBuf::from("/media/proxies/archive.tar.part.mp4")
        );
        assert_eq!(
            proxy_part_path(Path::new("/media/proxies/clip")),
            PathBuf::from("/media/proxies/clip.part.mp4")
        );
        assert_eq!(
            proxy_part_path(Path::new("clip.mp4")),
            PathBuf::from("clip.part.mp4")
        );
        assert_eq!(proxy_part_path(Path::new("/")), PathBuf::from("media.part.mp4"));
    }

    #[test]
    fn run_proxy_generation_bogus_ffmpeg_errs_and_leaves_no_part() {
        // T2254: a missing ffmpeg fails both the hwaccel attempt and
        // the software retry, surfaces the spawn error naming the
        // program, creates the parent dir before spawning, and
        // leaves no `.part` (and no destination) behind. The success
        // run is not exercised here (no cross-platform fake ffmpeg);
        // the staging derivation is pinned by
        // `proxy_part_path_derivation_cases` above.
        let dir = thumb_temp_dir("proxy-bogus");
        let proxy_path = dir.join("proxies").join("clip.proxy.mp4");
        let part_path = proxy_part_path(&proxy_path);
        let bogus = dir.join("definitely-missing-ffmpeg-t2254");
        let job = ProxyJob {
            media_id: MediaId(1),
            source_path: dir.join("clip.mp4"),
            proxy_path: proxy_path.clone(),
            state: ProxyJobState::Running,
        };
        let err = run_proxy_generation(&bogus, &job, &ProxyOptions::default())
            .expect_err("bogus ffmpeg must fail");
        assert!(err.contains("could not run ffmpeg"), "err: {err}");
        assert!(
            err.contains(&bogus.display().to_string()),
            "err names the program: {err}"
        );
        assert!(!part_path.exists(), "no .part left behind");
        assert!(!proxy_path.exists(), "no destination written");
        assert!(
            proxy_path.parent().expect("parent").is_dir(),
            "parent created before the spawn"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pump_proxy_queue_empty_and_single_flight_return_none() {
        // T2254: an empty queue pumps nothing, and a manually claimed
        // Running job blocks the pump (single-flight) without
        // touching the queued job behind it. No spawn ever happens
        // on these paths, so the ffmpeg path need not exist.
        let opts = ProxyOptions::default();
        let bogus = Path::new("/no/such/ffmpeg-t2254");
        let mut pool = MediaPool::new();
        assert_eq!(pool.pump_proxy_queue(bogus, &opts), None);

        let a = pool.add_path("/media/a.mp4");
        let b = pool.add_path("/media/b.mp4");
        assert!(pool.proxy_queue.enqueue(
            a,
            PathBuf::from("/media/a.mp4"),
            PathBuf::from("/media/proxies/a.proxy.mp4"),
        ));
        assert!(pool.proxy_queue.enqueue(
            b,
            PathBuf::from("/media/b.mp4"),
            PathBuf::from("/media/proxies/b.proxy.mp4"),
        ));
        assert_eq!(pool.proxy_queue.claim_next(), Some(a));
        assert_eq!(pool.pump_proxy_queue(bogus, &opts), None);
        assert_eq!(
            pool.proxy_queue.job_for(a).expect("a running").state,
            ProxyJobState::Running
        );
        assert_eq!(
            pool.proxy_queue.job_for(b).expect("b queued").state,
            ProxyJobState::Queued
        );
    }

    #[test]
    fn pump_proxy_queue_bogus_ffmpeg_fails_job_and_attaches_nothing() {
        // T2254: a claimed job pumped against a missing ffmpeg comes
        // back `Some(Err(..))`, is recorded `Failed` with the same
        // message via `finish`, leaves the item's `proxy_path`
        // untouched, and leaves no `.part`/destination behind.
        let dir = thumb_temp_dir("proxy-pump-fail");
        let mut pool = MediaPool::new();
        let id = pool.add_path(dir.join("clip.mp4"));
        let proxy_path = dir.join("proxies").join("clip.proxy.mp4");
        let part_path = proxy_part_path(&proxy_path);
        assert!(pool
            .proxy_queue
            .enqueue(id, dir.join("clip.mp4"), proxy_path.clone()));
        let bogus = dir.join("definitely-missing-ffmpeg-t2254");
        let err = pool
            .pump_proxy_queue(&bogus, &ProxyOptions::default())
            .expect("a claimed job pumps to Some")
            .expect_err("bogus ffmpeg must fail");
        assert!(err.contains("could not run ffmpeg"), "err: {err}");
        assert_eq!(
            pool.proxy_queue.job_for(id).expect("job recorded").state,
            ProxyJobState::Failed(err)
        );
        assert_eq!(
            pool.get(id).expect("item still pooled").proxy_path,
            None
        );
        assert!(!part_path.exists(), "no .part left behind");
        assert!(!proxy_path.exists(), "no destination written");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pump_proxy_queue_unknown_item_still_records_outcome() {
        // T2254: a job queued for an id that was never pooled still
        // claims, runs (and fails against the bogus ffmpeg), and is
        // recorded `Failed` by `finish`; the attach step is skipped
        // with no panic — there is no item to attach to.
        let dir = thumb_temp_dir("proxy-pump-vanished");
        let mut pool = MediaPool::new();
        let id = MediaId(424242);
        let proxy_path = dir.join("proxies").join("gone.proxy.mp4");
        assert!(pool
            .proxy_queue
            .enqueue(id, dir.join("gone.mp4"), proxy_path.clone()));
        let bogus = dir.join("definitely-missing-ffmpeg-t2254");
        let err = pool
            .pump_proxy_queue(&bogus, &ProxyOptions::default())
            .expect("a claimed job pumps to Some")
            .expect_err("bogus ffmpeg must fail");
        assert_eq!(
            pool.proxy_queue.job_for(id).expect("job recorded").state,
            ProxyJobState::Failed(err)
        );
        assert!(!proxy_part_path(&proxy_path).exists(), "no .part left behind");
        assert!(!proxy_path.exists(), "no destination written");
        let _ = std::fs::remove_dir_all(&dir);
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
        let (tx, rx) = channel::<ProbeEnvelope>();
        pool.probe_rx = Some(rx);
        pool.probe_pending.insert(id);
        // Results are injected at the pool's current generation, as
        // `request_probes_with` would tag them: they apply exactly as
        // the pre-generation results did.
        let generation = pool.generation_token();
        // The channel now carries the whole probe, not just a duration.
        let probe = MediaProbe {
            duration: Some(12.5),
            width: Some(1920),
            height: Some(1080),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: Some(probe),
                error: None,
            },
        })
        .expect("send probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("probed item still pooled");
        assert_eq!(item.duration_sec, Some(12.5));
        assert_eq!(item.width, Some(1920));
        assert_eq!(item.height, Some(1080));
        assert_eq!(item.has_video, Some(true));
        assert_eq!(item.has_audio, Some(true));
        assert_eq!(item.probe_error, None);
        assert_eq!(pool.probe_pending_count(), 0);
        assert!(pool.probe_done.contains(&id));
        // A second poll is a no-op.
        assert_eq!(pool.poll_probe_results(), 0);
        // A result for an unknown id (e.g. a removed item) is consumed
        // but changes nothing.
        let probe = MediaProbe {
            duration: Some(1.0),
            ..Default::default()
        };
        tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id: MediaId(999),
                path: PathBuf::from("/media/gone.mp4"),
                probe: Some(probe),
                error: None,
            },
        })
        .expect("send unknown-id result");
        assert_eq!(pool.poll_probe_results(), 1);
        assert_eq!(pool.get(id).and_then(|item| item.duration_sec), Some(12.5));
        assert_eq!(pool.get(id).and_then(|item| item.width), Some(1920));
        // A failed probe (probe: None) is consumed, changes no probed
        // field, and records its reason on the item.
        tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: None,
                error: Some("no probe data from ffmpeg".to_string()),
            },
        })
        .expect("send failed-probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled");
        assert_eq!(item.duration_sec, Some(12.5));
        assert_eq!(item.width, Some(1920));
        assert_eq!(item.has_audio, Some(true));
        assert_eq!(item.probe_error.as_deref(), Some("no probe data from ffmpeg"));
        // A subsequent successful probe clears the recorded error.
        let probe = MediaProbe {
            duration: Some(12.5),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: Some(probe),
                error: None,
            },
        })
        .expect("send recovery-probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled after recovery");
        assert_eq!(item.probe_error, None);
        assert_eq!(item.duration_sec, Some(12.5));
        // A failure carrying no reason still records a generic one,
        // so it never lands reason-less again.
        tx.send(ProbeEnvelope {
            generation,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: None,
                error: None,
            },
        })
        .expect("send reason-less failed-probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled after fallback");
        assert_eq!(item.probe_error.as_deref(), Some("probe failed"));
        assert_eq!(item.duration_sec, Some(12.5));
    }

    #[test]
    fn next_generation_is_monotonic_and_skips_zero() {
        // Skip-0 is at both ends of the range: `0` (the initial
        // generation) is handed out once, before any advance, and
        // never re-issued after a wrap.
        assert_eq!(next_generation(0), 1);
        assert_eq!(next_generation(1), 2);
        assert_eq!(next_generation(41), 42);
        assert_eq!(next_generation(u64::MAX - 1), u64::MAX);
        assert_eq!(next_generation(u64::MAX), 1);
        assert_ne!(next_generation(u64::MAX), 0);

        // A long chain strictly increases and never revisits a value
        // (or zero), and each token matches only its own generation.
        let mut current = 0_u64;
        let mut previous = GenerationToken::default();
        assert_eq!(previous.value(), 0);
        assert!(previous.matches(0));
        for _ in 0..100 {
            current = next_generation(current);
            assert!(current > previous.value(), "monotonic: {current}");
            assert_ne!(current, 0);
            let token = GenerationToken::new(current);
            assert!(token.matches(current));
            assert!(!token.matches(previous.value()));
            previous = token;
        }
        // Tokens compare/order by raw value.
        assert!(GenerationToken::new(1) < GenerationToken::new(2));
        assert!(!GenerationToken::new(5).matches(6));
        assert!(!GenerationToken::new(0).matches(1));
    }

    #[test]
    fn pool_advance_generation_and_clear_cancel_in_flight_work() {
        let mut pool = MediaPool::new();
        assert_eq!(pool.work_generation(), 0);
        let id = pool.add_path("/media/clip.mp4");
        pool.probe_pending.insert(id);
        pool.probe_done.insert(id);
        let stale = pool.generation_token();
        assert!(pool.is_generation_current(stale));

        // Advance (a welcome/media switch): generation moves on,
        // pending/done are cancelled, items are kept.
        let fresh = pool.advance_generation();
        assert_eq!(fresh.value(), next_generation(stale.value()));
        assert_ne!(fresh, stale);
        assert_eq!(pool.work_generation(), fresh.value());
        assert!(!pool.is_generation_current(stale));
        assert!(pool.is_generation_current(fresh));
        assert!(fresh.matches(pool.work_generation()));
        assert_eq!(pool.probe_pending_count(), 0);
        assert!(!pool.probe_pending.contains(&id));
        assert!(!pool.probe_done.contains(&id));
        assert!(pool.get(id).is_some(), "advance keeps pooled items");

        // `clear` (the usual switch path) implicitly advances too.
        pool.clear();
        assert_eq!(pool.work_generation(), next_generation(fresh.value()));
        assert!(!pool.is_generation_current(fresh));
        assert!(pool.is_empty());
    }

    #[test]
    fn pool_poll_drops_stale_generation_results() {
        // Fake-injection pattern (as in `pool_poll_applies_probe_results`),
        // but the first results are tagged with the pre-switch
        // generation: a welcome/media switch happened while their
        // (simulated) probes were in flight.
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        let (tx, rx) = channel::<ProbeEnvelope>();
        pool.probe_rx = Some(rx);
        pool.probe_pending.insert(id);
        let stale = pool.generation_token();
        let fresh = pool.advance_generation();
        assert!(!stale.matches(pool.work_generation()));

        // Stale success: consumed (poll count unchanged) but dropped
        // wholesale -- no probed field lands, no error is recorded,
        // and the id is NOT marked done, so the item stays
        // re-probeable at the new generation.
        let probe = MediaProbe {
            duration: Some(99.0),
            width: Some(640),
            height: Some(360),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        tx.send(ProbeEnvelope {
            generation: stale,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: Some(probe),
                error: None,
            },
        })
        .expect("send stale probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled after stale drop");
        assert_eq!(item.duration_sec, None);
        assert_eq!(item.width, None);
        assert_eq!(item.height, None);
        assert_eq!(item.has_video, None);
        assert_eq!(item.has_audio, None);
        assert_eq!(item.probe_error, None);
        assert_eq!(pool.probe_pending_count(), 0);
        assert!(
            !pool.probe_done.contains(&id),
            "stale result must not mark the id done (re-probeable)"
        );

        // Stale failure: likewise dropped -- its reason must not be
        // stamped onto the (replacement) item.
        tx.send(ProbeEnvelope {
            generation: stale,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: None,
                error: Some("stale failure".to_string()),
            },
        })
        .expect("send stale failed-probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled after stale failure");
        assert_eq!(item.probe_error, None);
        assert!(!pool.probe_done.contains(&id));

        // A result at the current generation applies as before.
        let probe = MediaProbe {
            duration: Some(12.5),
            width: Some(1920),
            height: Some(1080),
            has_video: true,
            ..Default::default()
        };
        tx.send(ProbeEnvelope {
            generation: fresh,
            result: ProbeResult {
                id,
                path: PathBuf::from("/media/clip.mp4"),
                probe: Some(probe),
                error: None,
            },
        })
        .expect("send fresh probe result");
        assert_eq!(pool.poll_probe_results(), 1);
        let item = pool.get(id).expect("item still pooled after fresh result");
        assert_eq!(item.duration_sec, Some(12.5));
        assert_eq!(item.width, Some(1920));
        assert_eq!(item.height, Some(1080));
        assert_eq!(item.has_video, Some(true));
        assert_eq!(item.probe_error, None);
        assert!(pool.probe_done.contains(&id));
    }

    #[test]
    fn generate_thumbnail_with_generation_rejects_stale_before_spawn() {
        // Stale token: rejected up front (before validation/spawn),
        // even with otherwise-valid arguments -- no ffmpeg runs.
        let clip = Path::new("/media/clip.mp4");
        let err = generate_thumbnail_sidecar_with_generation(
            clip,
            0.0,
            320,
            GenerationToken::new(1),
            2,
        )
        .expect_err("stale generation must be refused");
        assert!(err.contains("stale"), "unexpected error: {err}");
        assert!(err.contains('1'), "error names the token: {err}");

        // Matching generation falls through to the plain generator's
        // validation (still pre-spawn here: zero width), proving the
        // gate delegates rather than short-circuiting everything.
        let err = generate_thumbnail_sidecar_with_generation(
            clip,
            0.0,
            0,
            GenerationToken::new(2),
            2,
        )
        .expect_err("zero width must still be refused");
        assert!(err.contains("> 0"), "unexpected error: {err}");
    }

    #[test]
    fn pool_probe_with_bogus_program_reports_failure() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        let started = pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]);
        assert_eq!(started, 1);
        assert_eq!(pool.probe_pending_count(), 1);
        // While pending (until polled) the pool-aware label honestly
        // reports the in-flight state, not "unknown duration".
        {
            let item = pool.get(id).expect("pending item still pooled");
            assert_eq!(probe_status_label_for(&pool, item), "probing…");
            assert_eq!(probe_status_label(item), "unknown duration");
        }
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
        let item = pool.get(id).expect("failed-probe item still pooled");
        assert_eq!(item.duration_sec, None);
        assert_eq!(item.width, None);
        assert_eq!(item.height, None);
        assert_eq!(item.has_video, None);
        assert_eq!(item.has_audio, None);
        // The spawn failure is surfaced, naming the program that
        // could not be run, instead of collapsing to "unknown".
        let probe_error = item
            .probe_error
            .as_deref()
            .expect("spawn failure recorded on the item");
        assert!(
            probe_error.starts_with("could not run "),
            "unexpected probe_error: {probe_error}"
        );
        assert!(
            probe_error.contains("definitely-missing-probe-xyz"),
            "probe_error must name the program: {probe_error}"
        );
        assert_eq!(probe_status_label(item), "probe failed");
        assert_eq!(probe_status_label_for(&pool, item), "probe failed");
        // Images are never probed.
        pool.add_path("/media/photo.png");
        assert_eq!(
            pool.request_probes_with(&["definitely-missing-probe-xyz".to_string()]),
            0
        );
    }

    /// Synthetic usable probe for the `probe_one_with` seam tests:
    /// no filesystem, no host ffprobe (MEDIAPOOL-FFPROBE-SPEC §8).
    fn synthetic_usable_probe(duration: f64) -> MediaProbe {
        let probe = MediaProbe {
            duration: Some(duration),
            width: Some(1920),
            height: Some(1080),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        probe
    }

    #[test]
    fn ffprobe_candidate_for_program_cases() {
        // ffmpeg-like (pathful) nominates its sibling, extension verbatim.
        assert_eq!(
            ffprobe_candidate_for_program("/opt/tools/ffmpeg.exe"),
            Some(PathBuf::from("/opt/tools/ffprobe.exe"))
        );
        let upper = ffprobe_candidate_for_program("/opt/tools/ffmpeg.EXE")
            .expect("uppercase ffmpeg stem still nominates a sibling");
        assert_eq!(
            upper.file_name().and_then(|name| name.to_str()),
            Some("ffprobe.EXE")
        );
        assert!(ffprobe_candidate_for_program("/opt/tools/Ffmpeg.Exe").is_some());
        // ffprobe-named (pathful) nominates itself directly.
        assert_eq!(
            ffprobe_candidate_for_program("/opt/tools/ffprobe"),
            Some(PathBuf::from("/opt/tools/ffprobe"))
        );
        assert_eq!(
            ffprobe_candidate_for_program("/opt/tools/ffprobe.exe"),
            Some(PathBuf::from("/opt/tools/ffprobe.exe"))
        );
        // Bare names nominate nothing: the sibling would resolve
        // relative to the CWD, not PATH (spec §6.1).
        assert_eq!(ffprobe_candidate_for_program("ffmpeg"), None);
        assert_eq!(ffprobe_candidate_for_program("ffmpeg.exe"), None);
        assert_eq!(ffprobe_candidate_for_program("ffprobe"), None);
        // Anything else -- including the bogus-program thread test's
        // bare name -- nominates nothing and keeps the stderr leg only.
        assert_eq!(ffprobe_candidate_for_program("definitely-missing-probe-xyz"), None);
        assert_eq!(ffprobe_candidate_for_program("/opt/tools/something"), None);
    }

    #[test]
    fn classify_ffprobe_json_error_cases() {
        let ffprobe = Path::new("/media/ffprobe");
        // Not-found / spawn shapes keep the "could not run " convention.
        match classify_ffprobe_json_error(ffprobe, "ffprobe not found: /media/ffprobe") {
            ProbeAttemptFailure::SpawnFailed(msg) => {
                assert!(msg.starts_with("could not run "), "unexpected: {msg}");
                assert!(msg.contains("ffprobe not found:"), "unexpected: {msg}");
            }
            other => panic!("expected SpawnFailed, got {other:?}"),
        }
        match classify_ffprobe_json_error(
            ffprobe,
            "failed to run ffprobe at /media/ffprobe: permission denied",
        ) {
            ProbeAttemptFailure::SpawnFailed(msg) => {
                assert!(msg.starts_with("could not run "), "unexpected: {msg}");
                assert!(
                    msg.contains("failed to run ffprobe at "),
                    "unexpected: {msg}"
                );
            }
            other => panic!("expected SpawnFailed, got {other:?}"),
        }
        // Ran-but-unusable shapes keep the runner string as NoSignal.
        match classify_ffprobe_json_error(ffprobe, "invalid ffprobe JSON: expected value") {
            ProbeAttemptFailure::NoSignal(msg) => {
                assert_eq!(msg, "invalid ffprobe JSON: expected value");
            }
            other => panic!("expected NoSignal, got {other:?}"),
        }
        assert!(matches!(
            classify_ffprobe_json_error(ffprobe, "ffprobe failed with exit status: 1"),
            ProbeAttemptFailure::NoSignal(_)
        ));
        assert!(matches!(
            classify_ffprobe_json_error(ffprobe, "no streams in ffprobe output"),
            ProbeAttemptFailure::NoSignal(_)
        ));
        // Timeout (T1514 `run_ffprobe_json_with_timeout` expiry shape;
        // `FFPROBE_TIMEOUT` renders as `30s` under `Duration` Debug):
        // the program spawned and ran, so this is `NoSignal` carrying
        // the runner string -- never `SpawnFailed`.
        match classify_ffprobe_json_error(
            ffprobe,
            "ffprobe timed out after 30s: /media/clip.mp4",
        ) {
            ProbeAttemptFailure::NoSignal(msg) => {
                assert_eq!(msg, "ffprobe timed out after 30s: /media/clip.mp4");
            }
            other => panic!("expected NoSignal timeout, got {other:?}"),
        }
        // Non-UTF-8 input (the runner's pre-spawn guard string, pinned
        // in editor-core) skips the leg instead of failing it.
        assert!(matches!(
            classify_ffprobe_json_error(ffprobe, "input path is not valid UTF-8: /media/clip"),
            ProbeAttemptFailure::SkipLeg
        ));
    }

    #[test]
    fn ffprobe_timeout_const_is_thirty_seconds() {
        // Wiring pin without timing/sleep (T1536):
        // `probe_ffprobe_json_real` passes this const to
        // `run_ffprobe_json_with_timeout`; actual expiry/kill
        // behaviour is pinned in editor-core (T1514), and the
        // timeout-error classification is pinned above.
        assert_eq!(FFPROBE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(FFPROBE_TIMEOUT.as_secs(), 30);
        assert!(!FFPROBE_TIMEOUT.is_zero());
    }

    #[test]
    fn stderr_probe_timeout_const_is_thirty_seconds_parity_with_ffprobe_timeout() {
        // Wiring pin without timing/sleep (T1544):
        // `probe_with_program_timed_production` passes this const
        // to `probe_with_program_timed`; parity with the JSON leg's
        // `FFPROBE_TIMEOUT` is deliberate (same 30 s value).
        assert_eq!(STDERR_PROBE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(STDERR_PROBE_TIMEOUT, FFPROBE_TIMEOUT);
        assert!(!STDERR_PROBE_TIMEOUT.is_zero());
    }

    #[test]
    fn probe_with_program_timed_zero_timeout_is_no_signal_before_spawn() {
        // "." exists (as a directory) but cannot be spawned as a
        // program on any platform -- so a timeout `NoSignal` (not
        // `SpawnFailed`) proves the zero timeout returned before
        // any spawn attempt (mirrors the editor-core T1514
        // zero-timeout test with "." as the ffprobe program).
        let input = Path::new("clip.mp4");
        match probe_with_program_timed(Path::new("."), input, Duration::ZERO) {
            Err(ProbeAttemptFailure::NoSignal(msg)) => {
                assert_eq!(
                    msg,
                    format!(
                        "probe timed out after {:?}: {}",
                        Duration::ZERO,
                        input.display()
                    )
                );
                assert_eq!(msg, "probe timed out after 0ns: clip.mp4");
            }
            other => panic!("expected NoSignal zero timeout, got {other:?}"),
        }
    }

    #[test]
    fn probe_with_program_timed_zero_timeout_precedes_missing_program_spawn() {
        // Discrimination vs the JSON runner (T1514), by design:
        // this leg has no `exists()` pre-check (bare names must
        // resolve via PATH; see the fn doc), so zero-before-spawn
        // takes precedence over the spawn failure a missing
        // program would otherwise produce. The same missing
        // program with a nonzero timeout is `SpawnFailed` (next
        // test).
        let missing = Path::new("definitely-missing-probe-t1544");
        let input = Path::new("clip.mp4");
        match probe_with_program_timed(missing, input, Duration::ZERO) {
            Err(ProbeAttemptFailure::NoSignal(msg)) => {
                assert_eq!(
                    msg,
                    format!(
                        "probe timed out after {:?}: {}",
                        Duration::ZERO,
                        input.display()
                    )
                );
            }
            other => panic!("expected NoSignal zero-timeout precedence, got {other:?}"),
        }
    }

    #[test]
    fn probe_with_program_timed_missing_program_spawn_failed_parity_with_attempt() {
        // Exact string parity with the unbounded attempt for the
        // same missing program/input: both map the OS spawn error
        // to `SpawnFailed("could not run {program}: {error}")`.
        let missing = "definitely-missing-probe-t1544";
        let input = Path::new("clip.mp4");
        let timed =
            probe_with_program_timed(Path::new(missing), input, Duration::from_secs(5));
        let attempt = probe_with_program_attempt(missing, input);
        match (timed, attempt) {
            (
                Err(ProbeAttemptFailure::SpawnFailed(timed_msg)),
                Err(ProbeAttemptFailure::SpawnFailed(attempt_msg)),
            ) => {
                assert_eq!(timed_msg, attempt_msg);
                assert!(
                    timed_msg.starts_with(&format!("could not run {missing}: ")),
                    "unexpected: {timed_msg}"
                );
                assert!(!timed_msg.contains("timed out"), "unexpected: {timed_msg}");
            }
            (timed, attempt) => {
                panic!("expected SpawnFailed from both, timed={timed:?} attempt={attempt:?}")
            }
        }
    }

    #[test]
    fn probe_with_program_timed_directory_program_is_spawn_failed_not_timeout() {
        // Same "." program as the zero-timeout test, nonzero
        // timeout: now the spawn is attempted and fails, proving
        // the zero case above discriminates before-spawn timeout
        // from spawn failure (mirrors editor-core T1514).
        match probe_with_program_timed(
            Path::new("."),
            Path::new("clip.mp4"),
            Duration::from_secs(5),
        ) {
            Err(ProbeAttemptFailure::SpawnFailed(msg)) => {
                assert!(msg.starts_with("could not run .: "), "unexpected: {msg}");
                assert!(!msg.contains("timed out"), "unexpected: {msg}");
            }
            other => panic!("expected SpawnFailed for directory program, got {other:?}"),
        }
    }

    #[test]
    fn probe_one_stderr_timeout_no_signal_surfaces_as_final_error() {
        // Caller level (T1544): the timed stderr fn returns its
        // timeout directly as `NoSignal` (no classify step applies
        // to this leg), and `probe_one_with`'s existing `NoSignal`
        // arm records it as the preferred final error verbatim.
        // Bare "ffmpeg" nominates no JSON candidate, isolating
        // the stderr leg; the fake stands in for the concrete
        // timed fn's zero-timeout string (pinned directly above).
        let input = Path::new("clip.mp4");
        let timeout_msg = format!(
            "probe timed out after {:?}: {}",
            Duration::ZERO,
            input.display()
        );
        let expected = timeout_msg.clone();
        let (probe, error) = probe_one_with(
            &["ffmpeg".to_string()],
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                panic!("JSON leg must not run without a candidate")
            },
            move |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                Err(ProbeAttemptFailure::NoSignal(timeout_msg.clone()))
            },
        );
        assert!(probe.is_none());
        assert_eq!(error.as_deref(), Some(expected.as_str()));
        assert_eq!(expected, "probe timed out after 0ns: clip.mp4");
    }

    #[test]
    fn probe_one_ffprobe_hit_skips_ffmpeg_leg() {
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffprobe = order.clone();
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            Path::new("/media/clip.mp4"),
            move |candidate: &Path, input: &Path| -> Result<MediaProbe, String> {
                order_ffprobe.borrow_mut().push("ffprobe");
                assert_eq!(candidate, Path::new("/media/ffprobe.exe"));
                assert_eq!(input, Path::new("/media/clip.mp4"));
                Ok(synthetic_usable_probe(12.5))
            },
            move |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push("ffmpeg");
                Ok(synthetic_usable_probe(99.0))
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("ffprobe JSON probe retained whole");
        assert_eq!(probe.duration, Some(12.5));
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(
            *order.borrow(),
            vec!["ffprobe"],
            "a JSON hit must not run the ffmpeg leg"
        );
    }

    #[test]
    fn probe_one_ffprobe_miss_falls_back_to_same_program_stderr_leg() {
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffprobe = order.clone();
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            Path::new("/media/clip.mp4"),
            move |candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                order_ffprobe.borrow_mut().push("ffprobe");
                assert_eq!(candidate, Path::new("/media/ffprobe.exe"));
                Err("ffprobe failed with exit status: 1".to_string())
            },
            move |program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push("ffmpeg");
                assert_eq!(program, "/media/ffmpeg.exe");
                Ok(synthetic_usable_probe(83.45))
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("stderr-leg probe retained after JSON miss");
        assert_eq!(probe.duration, Some(83.45));
        assert_eq!(
            *order.borrow(),
            vec!["ffprobe", "ffmpeg"],
            "JSON leg first, then the same program's stderr leg"
        );
    }

    #[test]
    fn probe_one_ffprobe_named_program_tries_json_first_directly() {
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffprobe = order.clone();
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &["/opt/tools/ffprobe".to_string()],
            Path::new("/media/clip.mp4"),
            move |candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                order_ffprobe.borrow_mut().push("ffprobe");
                // Directly: the program itself, no sibling derivation.
                assert_eq!(candidate, Path::new("/opt/tools/ffprobe"));
                Ok(synthetic_usable_probe(7.25))
            },
            move |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push("ffmpeg");
                Ok(synthetic_usable_probe(99.0))
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("ffprobe JSON probe retained whole");
        assert_eq!(probe.duration, Some(7.25));
        assert_eq!(
            *order.borrow(),
            vec!["ffprobe"],
            "ffprobe-named program must try JSON first and skip stderr on a hit"
        );
    }

    #[test]
    fn probe_one_json_ok_unusable_falls_through_and_duration_only_passes() {
        // Shared usable gate (spec §2.4): the default probe fails it
        // on both legs; a duration-only probe passes it on both legs.
        assert!(!probe_is_usable(&MediaProbe::default()));
        let duration_only = MediaProbe {
            duration: Some(4.5),
            ..Default::default()
        };
        assert!(probe_is_usable(&duration_only));

        // JSON Ok-but-unusable must fall through, not short-circuit.
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffprobe = order.clone();
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            Path::new("/media/clip.mp4"),
            move |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                order_ffprobe.borrow_mut().push("ffprobe");
                Ok(MediaProbe::default())
            },
            move |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push("ffmpeg");
                Ok(synthetic_usable_probe(3.5))
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("stderr-leg probe after unusable JSON Ok");
        assert_eq!(probe.duration, Some(3.5));
        assert_eq!(*order.borrow(), vec!["ffprobe", "ffmpeg"]);

        // JSON Ok with only a duration passes the shared gate, exactly
        // as the same probe from stderr would today.
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffprobe = order.clone();
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            Path::new("/media/clip.mp4"),
            move |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                order_ffprobe.borrow_mut().push("ffprobe");
                Ok(duration_only.clone())
            },
            move |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push("ffmpeg");
                Ok(synthetic_usable_probe(99.0))
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("duration-only JSON probe passes the gate");
        assert_eq!(probe.duration, Some(4.5));
        assert_eq!(*order.borrow(), vec!["ffprobe"]);
    }

    #[test]
    fn probe_one_both_miss_keeps_today_error_text() {
        let input = Path::new("/media/clip.mp4");
        // Spawn-failure wording comes from the stderr leg verbatim,
        // never replaced by the JSON leg's classified string.
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                Err("ffprobe not found: /media/ffprobe.exe".to_string())
            },
            |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                Err(ProbeAttemptFailure::SpawnFailed(
                    "could not run /media/ffmpeg.exe: missing".to_string(),
                ))
            },
        );
        assert!(probe.is_none());
        assert_eq!(
            error.as_deref(),
            Some("could not run /media/ffmpeg.exe: missing")
        );

        // No-signal wording likewise.
        let (probe, error) = probe_one_with(
            &["/media/ffmpeg.exe".to_string()],
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                Err("invalid ffprobe JSON: expected value".to_string())
            },
            |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                Err(ProbeAttemptFailure::NoSignal(
                    "no probe data from /media/ffmpeg.exe".to_string(),
                ))
            },
        );
        assert!(probe.is_none());
        assert_eq!(
            error.as_deref(),
            Some("no probe data from /media/ffmpeg.exe")
        );

        // No programs at all: neither leg runs, today's sentinel stands.
        let (probe, error) = probe_one_with(
            &[],
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                panic!("ffprobe leg must not run without programs")
            },
            |_program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                panic!("ffmpeg leg must not run without programs")
            },
        );
        assert!(probe.is_none());
        assert_eq!(error.as_deref(), Some("no probe programs configured"));
    }

    #[test]
    fn probe_one_stderr_skipleg_is_silent_and_falls_through() {
        // Caller arm for `Err(SkipLeg)` on the stderr leg
        // (MEDIAPOOL-FFPROBE-SPEC §4.2): record nothing, never
        // surface as the final error, and fall through to the next
        // program. The production stderr attempt never yields
        // SkipLeg (it returns only SpawnFailed/NoSignal); the
        // shared enum type means an injected fake can, so the arm
        // must exist and be silent. Bare non-ffmpeg/ffprobe stems
        // nominate no JSON candidate, isolating the stderr leg.
        let input = Path::new("/media/clip.mp4");
        let programs = ["prog-one".to_string(), "prog-two".to_string()];

        // SkipLeg on the first program falls through to the next,
        // which succeeds: no error recorded, loop not broken.
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&str>::new()));
        let order_ffmpeg = order.clone();
        let (probe, error) = probe_one_with(
            &programs,
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                panic!("JSON leg must not run without a candidate")
            },
            move |program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                order_ffmpeg.borrow_mut().push(if program == "prog-one" {
                    "prog-one"
                } else {
                    "prog-two"
                });
                if program == "prog-one" {
                    Err(ProbeAttemptFailure::SkipLeg)
                } else {
                    Ok(synthetic_usable_probe(9.5))
                }
            },
        );
        assert_eq!(error, None);
        let probe = probe.expect("next program's probe after stderr SkipLeg");
        assert_eq!(probe.duration, Some(9.5));
        assert_eq!(
            *order.borrow(),
            vec!["prog-one", "prog-two"],
            "stderr SkipLeg must fall through to the next program"
        );

        // SkipLeg records nothing: an earlier spawn failure keeps
        // precedence instead of being cleared or overwritten.
        let (probe, error) = probe_one_with(
            &programs,
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                panic!("JSON leg must not run without a candidate")
            },
            |program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                if program == "prog-one" {
                    Err(ProbeAttemptFailure::SpawnFailed(
                        "could not run prog-one: missing".to_string(),
                    ))
                } else {
                    Err(ProbeAttemptFailure::SkipLeg)
                }
            },
        );
        assert!(probe.is_none());
        assert_eq!(
            error.as_deref(),
            Some("could not run prog-one: missing"),
            "stderr SkipLeg must not record or mask an error"
        );

        // And a later NoSignal still surfaces normally after a SkipLeg.
        let (probe, error) = probe_one_with(
            &programs,
            input,
            |_candidate: &Path, _input: &Path| -> Result<MediaProbe, String> {
                panic!("JSON leg must not run without a candidate")
            },
            |program: &str, _input: &Path| -> Result<MediaProbe, ProbeAttemptFailure> {
                if program == "prog-one" {
                    Err(ProbeAttemptFailure::SkipLeg)
                } else {
                    Err(ProbeAttemptFailure::NoSignal(
                        "no probe data from prog-two".to_string(),
                    ))
                }
            },
        );
        assert!(probe.is_none());
        assert_eq!(error.as_deref(), Some("no probe data from prog-two"));
    }

    #[test]
    fn spawn_probe_thread_bogus_ffmpeg_path_keeps_stderr_error_text() {
        // Real-runner integration, no host binary assumed: the sibling
        // ffprobe beside a nonexistent ffmpeg is not a file, so the
        // JSON leg is gated off and the thread reports today's
        // stderr spawn failure in exactly one generation envelope.
        let (tx, rx) = channel::<ProbeEnvelope>();
        spawn_probe_thread(
            tx,
            GenerationToken::default(),
            MediaId(7),
            PathBuf::from("/media/clip.mp4"),
            vec!["/nonexistent-tool-dir/ffmpeg.exe".to_string()],
        );
        let envelope = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("probe thread must report exactly one envelope");
        assert_eq!(envelope.generation, GenerationToken::default());
        assert_eq!(envelope.result.id, MediaId(7));
        assert_eq!(envelope.result.path, PathBuf::from("/media/clip.mp4"));
        assert!(envelope.result.probe.is_none());
        let error = envelope
            .result
            .error
            .expect("spawn failure recorded on the result");
        assert!(
            error.starts_with("could not run /nonexistent-tool-dir/ffmpeg.exe"),
            "today's stderr text must survive the JSON leg: {error}"
        );
    }

    #[test]
    fn attach_loudness_missing_program_keeps_none_and_probe_intact() {
        // T1970 error path only (a real measure needs a host
        // ffmpeg and is untestable headless): a missing program
        // fails the timed runner's `exists()` pre-check before any
        // spawn, so a fresh probe keeps `loudness: None`, is
        // otherwise untouched, and no panic escapes -- the plain
        // semantics that keep a loudness failure from failing the
        // import probe. Carrying a measured value onto the item
        // stays pinned by
        // `apply_media_probe_carries_par_fps_codec_hdr_and_loudness`
        // (T1964).
        let missing = Path::new("/nonexistent-tool-dir/ffmpeg.exe");
        let mut probe = MediaProbe {
            duration: Some(12.5),
            has_video: true,
            has_audio: true,
            ..Default::default()
        };
        attach_loudness(&mut probe, missing, Path::new("/media/clip.mp4"));
        assert_eq!(probe.loudness, None);
        assert_eq!(probe.duration, Some(12.5));
        assert!(probe.has_video);
        assert!(probe.has_audio);
    }

    #[test]
    fn attach_loudness_failed_measure_preserves_existing_loudness() {
        // Same missing-program error path, pinned for a probe that
        // already carries a measurement: the failed attach leaves
        // it untouched rather than clearing it (fresh parser
        // probes carry `None`, so they simply stay `None`).
        let loudness = LoudnormStats {
            input_i: -23.5,
            input_tp: -1.2,
            input_lra: 7.0,
            input_thresh: -34.0,
            target_offset: 0.4,
        };
        let mut probe = MediaProbe {
            loudness: Some(loudness),
            ..Default::default()
        };
        attach_loudness(
            &mut probe,
            Path::new("/nonexistent-tool-dir/ffmpeg.exe"),
            Path::new("/media/clip.mp4"),
        );
        assert_eq!(probe.loudness, Some(loudness));
    }

    #[test]
    fn sibling_ffmpeg_path_preserves_extension() {
        // Pure path arithmetic (mirrors `sibling_ffprobe_path`):
        // the input's last extension is kept verbatim, whatever
        // the stem was.
        assert_eq!(
            sibling_ffmpeg_path(Path::new("foo/ffprobe.exe")),
            PathBuf::from("foo/ffmpeg.exe")
        );
        assert_eq!(
            sibling_ffmpeg_path(Path::new("foo/ffprobe.EXE")),
            PathBuf::from("foo/ffmpeg.EXE")
        );
        assert_eq!(
            sibling_ffmpeg_path(Path::new("foo/ffprobe.tar.gz")),
            PathBuf::from("foo/ffmpeg.gz")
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

    #[test]
    fn format_media_duration_cases() {
        // Unknown/non-positive/non-finite durations never fake a chip.
        assert_eq!(format_media_duration(None), None);
        assert_eq!(format_media_duration(Some(0.0)), None);
        assert_eq!(format_media_duration(Some(-1.0)), None);
        assert_eq!(format_media_duration(Some(f64::NAN)), None);
        assert_eq!(format_media_duration(Some(f64::INFINITY)), None);
        assert_eq!(format_media_duration(Some(f64::NEG_INFINITY)), None);

        // `m:ss.t`: minutes unpadded, seconds zero-padded, one decimal.
        assert_eq!(
            format_media_duration(Some(0.1)).as_deref(),
            Some("0:00.1")
        );
        assert_eq!(
            format_media_duration(Some(5.0)).as_deref(),
            Some("0:05.0")
        );
        assert_eq!(
            format_media_duration(Some(83.4)).as_deref(),
            Some("1:23.4")
        );
        assert_eq!(
            format_media_duration(Some(600.0)).as_deref(),
            Some("10:00.0")
        );

        // Pinned rounding: round to the nearest tenth first, so the
        // carry propagates (`59.95` is `1:00.0`, not `0:60.0`) and
        // `9.96` rounds up to `0:10.0`; a sub-half-tenth positive
        // duration (`0.04`) rounds to `0:00.0`.
        assert_eq!(
            format_media_duration(Some(9.96)).as_deref(),
            Some("0:10.0")
        );
        assert_eq!(
            format_media_duration(Some(59.95)).as_deref(),
            Some("1:00.0")
        );
        assert_eq!(
            format_media_duration(Some(60.0)).as_deref(),
            Some("1:00.0")
        );
        assert_eq!(
            format_media_duration(Some(0.04)).as_deref(),
            Some("0:00.0")
        );

        // Hours are not special-cased: minutes keep counting.
        assert_eq!(
            format_media_duration(Some(3600.0)).as_deref(),
            Some("60:00.0")
        );
        assert_eq!(
            format_media_duration(Some(3661.5)).as_deref(),
            Some("61:01.5")
        );
    }

    #[test]
    fn probe_status_labels_cover_duration_pending_failed_and_unknown() {
        // Item-only label: unknown -> failed -> duration (existing
        // `format_duration` style, winning over a recorded error).
        let mut item = MediaItem::new("/media/clip.mp4");
        assert_eq!(probe_status_label(&item), "unknown duration");
        item.probe_error = Some("could not run ffprobe: missing".to_string());
        assert_eq!(probe_status_label(&item), "probe failed");
        item.duration_sec = Some(83.45);
        assert_eq!(probe_status_label(&item), "01:23.45");
        assert_eq!(probe_status_label(&item), format_duration(83.45));

        // Pool-aware label: pending reads "probing…" (winning over a
        // stale recorded error while re-probing), a recorded failure
        // reads "probe failed" once no longer pending, a known
        // duration still wins over pending, and an unprobed,
        // unfailed item stays "unknown duration".
        let mut pool = MediaPool::new();
        let failed_id = pool.add_path("/media/failed.mp4");
        let pending_id = pool.add_path("/media/pending.mp4");
        let known_id = pool.add_path("/media/known.mp4");
        let unknown_id = pool.add_path("/media/unknown.mp4");
        for pooled in pool.items.iter_mut() {
            if pooled.id == failed_id {
                pooled.probe_error = Some("could not run ffprobe: missing".to_string());
            }
            if pooled.id == pending_id {
                pooled.probe_error = Some("no probe data from ffmpeg".to_string());
            }
            if pooled.id == known_id {
                pooled.duration_sec = Some(12.5);
            }
        }
        pool.probe_pending.insert(pending_id);
        pool.probe_pending.insert(known_id);

        let failed = pool.get(failed_id).expect("failed item pooled");
        assert_eq!(probe_status_label_for(&pool, failed), "probe failed");
        assert_eq!(probe_status_label(failed), "probe failed");

        let pending = pool.get(pending_id).expect("pending item pooled");
        assert_eq!(probe_status_label_for(&pool, pending), "probing…");
        // The item alone cannot see the pending set.
        assert_eq!(probe_status_label(pending), "probe failed");

        let known = pool.get(known_id).expect("known item pooled");
        assert_eq!(probe_status_label_for(&pool, known), "00:12.50");

        let unknown = pool.get(unknown_id).expect("unknown item pooled");
        assert_eq!(probe_status_label_for(&pool, unknown), "unknown duration");
    }

    #[test]
    fn apply_media_probe_clears_probe_error_and_clone_keeps_it() {
        let mut item = MediaItem::new("/media/clip.mp4");
        item.probe_error = Some("could not run ffprobe: missing".to_string());
        // Clone carries the recorded failure instead of dropping it.
        assert_eq!(item.clone(), item);
        assert_eq!(item.clone().probe_error.as_deref(), Some("could not run ffprobe: missing"));
        // A differing `probe_error` breaks equality.
        let mut other = item.clone();
        other.probe_error = Some("no probe data from ffmpeg".to_string());
        assert_ne!(other, item);
        assert_ne!(format!("{:?}", other), format!("{:?}", item));

        // Applying a successful probe clears the recorded error.
        let probe = MediaProbe {
            duration: Some(1.0),
            has_video: true,
            ..Default::default()
        };
        apply_media_probe(&mut item, &probe);
        assert_eq!(item.probe_error, None);
        assert_eq!(item.duration_sec, Some(1.0));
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
    fn media_item_to_timeline_clip_attaches_cached_peaks_at_clip_bucket_count() {
        // T1496: a valid peaks sidecar already on disk (written here
        // with the public waveform save fns, as `waveform.rs`'s own
        // cache tests do -- the media file is written first so the
        // save stamps a current v2 fingerprint) is attached whole-clip.
        // No decode runs: the peaks are the seeded ones, verbatim.
        let dir = thumb_temp_dir("timeline-peaks");
        let media_path = dir.join("song.mp3");
        std::fs::write(&media_path, b"fake mp3 bytes for the v2 peaks key")
            .expect("write media fixture");
        // Exact binary fractions (divisor is a power of two), so the
        // JSON sidecar round-trip is bit-for-bit.
        let peaks: Vec<f32> = (0..TIMELINE_CLIP_PEAK_BUCKETS)
            .map(|i| i as f32 / TIMELINE_CLIP_PEAK_BUCKETS as f32)
            .collect();
        let cache = crate::waveform::PeaksCache {
            version: crate::waveform::PEAKS_CACHE_VERSION,
            buckets: peaks.len(),
            peaks: peaks.clone(),
        };
        crate::waveform::save_peaks_cache(
            &crate::waveform::peaks_cache_path(&media_path),
            &cache,
        )
        .expect("seed peaks sidecar");

        let mut item = MediaItem::new(&media_path);
        item.duration_sec = Some(4.0);
        let clip = media_item_to_timeline_clip(&item, 1, 0.5);
        assert_eq!(clip.peaks, Some(peaks));
        assert_eq!(clip.track, 1);
        assert_eq!(clip.duration_sec, 4.0);
        assert_eq!(clip.label, "song.mp3");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_item_to_timeline_clip_without_peaks_cache_keeps_peaks_none() {
        // T1496: cache-only attach -- with no sidecar next to the media
        // the conversion is unchanged (`peaks: None`, no decode).
        let dir = thumb_temp_dir("timeline-peaks-miss");
        let media_path = dir.join("clip.mp4");
        std::fs::write(&media_path, b"fake mp4 bytes, no peaks sidecar")
            .expect("write media fixture");

        let mut item = MediaItem::new(&media_path);
        item.duration_sec = Some(2.0);
        let clip = media_item_to_timeline_clip(&item, 0, 1.0);
        assert_eq!(clip.peaks, None);
        assert_eq!(clip.duration_sec, 2.0);
        assert_eq!(clip.label, "clip.mp4");
        assert_eq!(clip.color, VIDEO_CLIP_COLOR);

        let _ = std::fs::remove_dir_all(&dir);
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
        // T850/F1: URL-like paths inherit rejection through classify_path.
        assert!(!is_supported_media_path(Path::new(
            "https://attacker.example/clip.mp4"
        )));
        assert!(!is_supported_media_path(Path::new("//evil.example/clip.mp4")));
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
            // T850/F1: URL-like drops inherit rejection via classify_path.
            dropped_file(Some("https://attacker.example/clip.mp4")),
            dropped_file(Some("//evil.example/song.mp3")),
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

    #[test]
    fn pool_peaks_attach_get_clear_roundtrip_and_unknown_id() {
        // New items start with no peaks; peaks participate in
        // Clone/equality like the other pooled fields.
        let mut item = MediaItem::new("/media/clip.mp4");
        assert_eq!(item.peaks, None);
        item.peaks = Some(vec![0.5]);
        let mut cloned = item.clone();
        assert_eq!(cloned, item);
        cloned.peaks = None;
        assert_ne!(cloned, item);

        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        assert_eq!(pool.peaks_for(&id), None);
        // Unknown id: attach/clear fail and store nothing.
        assert!(!pool.attach_peaks(&MediaId(999), vec![0.5]));
        assert_eq!(pool.peaks_for(&MediaId(999)), None);
        assert!(!pool.clear_peaks(&MediaId(999)));
        // Nothing to clear yet.
        assert!(!pool.clear_peaks(&id));

        assert!(pool.attach_peaks(&id, vec![0.0, 0.25, 1.0]));
        assert_eq!(pool.peaks_for(&id), Some([0.0, 0.25, 1.0].as_slice()));
        assert_eq!(
            pool.get(id).and_then(|item| item.peaks.as_deref()),
            Some([0.0, 0.25, 1.0].as_slice())
        );
        // Attaching again replaces the previous peaks.
        assert!(pool.attach_peaks(&id, vec![0.75]));
        assert_eq!(pool.peaks_for(&id), Some([0.75].as_slice()));

        // Clear roundtrip: `true` only when peaks were present.
        assert!(pool.clear_peaks(&id));
        assert_eq!(pool.peaks_for(&id), None);
        assert!(!pool.clear_peaks(&id));

        // An empty vec attaches successfully (known id) but stores
        // `None`, clearing any previously attached peaks.
        assert!(pool.attach_peaks(&id, vec![0.5]));
        assert!(pool.attach_peaks(&id, Vec::new()));
        assert_eq!(pool.peaks_for(&id), None);
        assert_eq!(pool.get(id).map(|item| item.peaks.clone()), Some(None));
    }

    #[test]
    fn pool_peaks_sanitize_clamps_and_maps_non_finite_to_zero() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        assert!(pool.attach_peaks(
            &id,
            vec![-0.5, 0.5, 1.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
        ));
        // Finite samples clamp to `0.0..=1.0`; every non-finite
        // sample (including `+inf`) becomes `0.0`.
        assert_eq!(
            pool.peaks_for(&id),
            Some([0.0, 0.5, 1.0, 0.0, 0.0, 0.0].as_slice())
        );
    }

    #[test]
    fn pool_peaks_do_not_resurrect_after_remove_and_readd() {
        // Mirror of the T1664 bins resurrection check: `remove`
        // prunes the item, and peaks (a field on the item) die with
        // it, so re-adding the same path (same id) has no peaks.
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/clip.mp4");
        assert!(pool.attach_peaks(&id, vec![0.25, 0.75]));
        assert!(pool.remove(id));
        assert_eq!(pool.peaks_for(&id), None);
        let again = pool.add_path("/media/clip.mp4");
        assert_eq!(again, id);
        assert_eq!(pool.peaks_for(&again), None);
        assert_eq!(pool.get(again).map(|item| item.peaks.clone()), Some(None));
        assert!(!pool.clear_peaks(&again));
    }

    #[test]
    fn pool_total_probed_duration_sums_some_and_skips_unprobed() {
        // T1916: an empty pool totals zero in every view.
        let pool = MediaPool::new();
        assert_eq!(pool.total_probed_duration_sec(), 0.0);
        assert_eq!(pool.probed_item_count(), 0);
        assert_eq!(pool.total_probed_duration_label(), "00:00.00");

        // `pooled_item` (above) seeds durations directly, as probing
        // would leave them.
        let mut pool = MediaPool::new();
        pool.items.push(pooled_item("/media/clip.mp4", Some(12.5)));
        pool.items.push(pooled_item("/media/song.mp3", Some(4.25)));
        pool.items.push(pooled_item("/media/photo.png", None));
        // A probed zero-length item counts but adds nothing.
        pool.items.push(pooled_item("/media/empty.mp4", Some(0.0)));
        assert_eq!(pool.total_probed_duration_sec(), 16.75);
        assert_eq!(pool.probed_item_count(), 3);
        assert_eq!(pool.total_probed_duration_label(), "00:16.75");
    }

    #[test]
    fn pool_total_probed_duration_skips_non_finite_and_negative() {
        let mut pool = MediaPool::new();
        pool.items.push(pooled_item("/media/clip.mp4", Some(2.0)));
        pool.items.push(pooled_item("/media/nan.mp4", Some(f64::NAN)));
        pool.items.push(pooled_item("/media/positive-inf.mp4", Some(f64::INFINITY)));
        pool.items.push(pooled_item("/media/negative-inf.mp4", Some(f64::NEG_INFINITY)));
        pool.items.push(pooled_item("/media/negative.mp4", Some(-5.0)));
        pool.items.push(pooled_item("/media/unprobed.mp4", None));
        // Only the usable `Some(2.0)` reaches the sum: every
        // non-finite/negative `Some` is skipped (see
        // `total_probed_duration_sec`), while `probed_item_count`
        // still counts each `Some`, as documented there.
        assert_eq!(pool.total_probed_duration_sec(), 2.0);
        assert_eq!(pool.probed_item_count(), 5);
        assert_eq!(pool.total_probed_duration_label(), "00:02.00");

        // Past an hour the shared `format_duration` helper switches
        // to `H:MM:SS.cc`.
        let mut pool = MediaPool::new();
        pool.items.push(pooled_item("/media/long.mp4", Some(3600.0)));
        pool.items.push(pooled_item("/media/tail.mp4", Some(61.5)));
        assert_eq!(pool.total_probed_duration_sec(), 3661.5);
        assert_eq!(pool.probed_item_count(), 2);
        assert_eq!(pool.total_probed_duration_label(), "1:01:01.50");
    }

    // -- media thumbnail sidecar (T903) ------------------------------

    /// Unique empty directory under the OS temp dir for one test
    /// (same pattern as `welcome.rs::temp_fixture_dir`).
    fn thumb_temp_dir(tag: &str) -> PathBuf {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "openeditor-media-pool-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create thumb temp fixture dir");
        dir
    }

    #[test]
    fn thumbnail_cache_path_for_media_follows_welcome_convention() {
        // T903: sibling sidecar, suffix appended to the *whole* file
        // name (never replacing the extension), exactly like
        // `welcome::thumb_cache_path` for projects.
        let dir = PathBuf::from("media");
        for (media, expected) in [
            (
                dir.join("my-clip.mp4"),
                dir.join("my-clip.mp4.thumb.png"),
            ),
            (
                dir.join("a.b.C.MP4"),
                dir.join("a.b.C.MP4.thumb.png"),
            ),
            (
                dir.join("song one.mp3"),
                dir.join("song one.mp3.thumb.png"),
            ),
            (dir.join("noext"), dir.join("noext.thumb.png")),
        ] {
            assert_eq!(
                thumbnail_cache_path_for_media(&media),
                expected,
                "{media:?}"
            );
            // The pool convention and the welcome convention must
            // never drift apart.
            assert_eq!(
                thumbnail_cache_path_for_media(&media),
                crate::welcome::thumb_cache_path(&media),
                "{media:?}"
            );
        }
        assert_eq!(
            thumbnail_cache_path_for_media(Path::new("clip")),
            PathBuf::from("clip.thumb.png")
        );
        assert_eq!(MEDIA_THUMB_SUFFIX, ".thumb.png");
        assert_eq!(MEDIA_THUMB_SUFFIX, crate::welcome::THUMB_SUFFIX);
    }

    #[test]
    fn thumbnail_height_for_width_cases() {
        // 16:9, floor, minimum 1; 320x180 matches the welcome
        // screen's recommended thumbnail size.
        for (width, expected) in [
            (320, 180),
            (1920, 1080),
            (800, 450),
            (16, 9),
            (100, 56),
            (1, 1),
            (0, 1),
        ] {
            assert_eq!(thumbnail_height_for_width(width), expected, "{width}");
        }
        assert_eq!(crate::welcome::THUMB_WIDTH, 320);
        assert_eq!(
            thumbnail_height_for_width(crate::welcome::THUMB_WIDTH),
            crate::welcome::THUMB_HEIGHT
        );
    }

    #[test]
    fn has_thumbnail_sidecar_and_load_thumbnail_rgba_with_synthetic_files() {
        // Synthetic raw-RGBA sidecar bytes only: no ffmpeg is spawned
        // and no real media is decoded in this test.
        let dir = thumb_temp_dir("sidecar");
        let media = dir.join("clip.mp4");
        std::fs::write(&media, b"not a real video").expect("write media fixture");
        let sidecar = thumbnail_cache_path_for_media(&media);
        assert_eq!(sidecar, dir.join("clip.mp4.thumb.png"));

        // Missing sidecar: has_ is false and loading is None, for
        // either a plausible or an unknown media path.
        assert!(!has_thumbnail_sidecar(&media));
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 1), None);
        assert!(!has_thumbnail_sidecar(&dir.join("gone.mp4")));

        // A 2x1 raw RGBA sidecar (8 bytes) round-trips when the
        // caller passes the exact dimensions used at generation.
        let pixels: Vec<u8> = vec![10, 20, 30, 40, 50, 60, 70, 80];
        std::fs::write(&sidecar, &pixels).expect("write synthetic sidecar");
        assert!(has_thumbnail_sidecar(&media));
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 1), Some(pixels.clone()));

        // Any other dimensions are a size mismatch: None, no panic.
        assert_eq!(load_thumbnail_rgba(&sidecar, 1, 1), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 2), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, 0, 1), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 0), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, u32::MAX, u32::MAX), None);

        // A truncated file is not a valid sidecar for those
        // dimensions, even though has_ (existence only) stays true.
        std::fs::write(&sidecar, &pixels[..4]).expect("truncate synthetic sidecar");
        assert!(has_thumbnail_sidecar(&media));
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 1), None);

        // A directory at the sidecar path is not a usable sidecar.
        std::fs::remove_file(&sidecar).expect("remove synthetic sidecar");
        std::fs::create_dir(&sidecar).expect("create sidecar-named dir");
        assert!(!has_thumbnail_sidecar(&media));
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 1), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_thumbnail_rgba_rejects_oversize_sidecar() {
        // T963/R1+R8: a sidecar larger than `width * height * 4` is
        // rejected by the `metadata` length pre-check (behaviorally:
        // `None`) without being read as a valid thumbnail; the same
        // bytes at their exact dimensions still load.
        let dir = thumb_temp_dir("oversize-sidecar");
        let media = dir.join("clip.mp4");
        let sidecar = thumbnail_cache_path_for_media(&media);
        // 16 bytes: exact for 2x2, oversize for 2x1 (expected 8) and
        // 1x1 (expected 4).
        let pixels: Vec<u8> = (0..16_u8).collect();
        std::fs::write(&sidecar, &pixels).expect("write synthetic oversize sidecar");

        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 1), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, 1, 1), None);
        assert_eq!(load_thumbnail_rgba(&sidecar, 2, 2), Some(pixels));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generate_thumbnail_sidecar_rejects_invalid_args_without_spawning() {
        // Every case below returns before the ffmpeg spawn, so this
        // test needs no ffmpeg and no real media file. (The success
        // path is deliberately not exercised here: it would spawn
        // ffmpeg.)
        let clip = Path::new("/media/clip.mp4");
        assert!(generate_thumbnail_sidecar(Path::new(""), 0.0, 320).is_err());
        assert!(generate_thumbnail_sidecar(
            Path::new("https://attacker.example/clip.mp4"),
            0.0,
            320,
        )
        .is_err());
        assert!(
            generate_thumbnail_sidecar(Path::new("//evil.example/clip.mp4"), 0.0, 320).is_err()
        );
        assert!(generate_thumbnail_sidecar(clip, 0.0, 0).is_err());
        assert!(generate_thumbnail_sidecar(clip, -1.0, 320).is_err());
        assert!(generate_thumbnail_sidecar(clip, f64::NAN, 320).is_err());
        assert!(generate_thumbnail_sidecar(clip, f64::INFINITY, 320).is_err());
        // Absurd width: the RGBA size overflows before any spawn.
        assert!(generate_thumbnail_sidecar(clip, 0.0, u32::MAX).is_err());

        let err = generate_thumbnail_sidecar(clip, 0.0, 0).expect_err("zero width");
        assert!(err.contains("> 0"), "unexpected error: {err}");
    }

    // -- thumbnail cache backend (MIGRATION 3.7.2) ---------------------

    /// Set a fixture file's mtime to `UNIX_EPOCH + secs` via the
    /// stable `File::set_modified`, so freshness cases are exact
    /// (older / equal / newer) and never depend on write order or
    /// on the filesystem's timestamp tick.
    fn set_fixture_mtime(path: &Path, secs: u64) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open fixture to set mtime");
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .expect("set fixture mtime");
    }

    #[test]
    fn thumbnail_cache_path_is_deterministic_and_formatted() {
        let cache = PathBuf::from("cache").join("thumbs");
        // Exact format: `thumb-{media_id:016x}-{width}.png`, id as
        // 16 lowercase zero-padded hex digits.
        for (id, width, file_name) in [
            (MediaId(0xabc), 160, "thumb-0000000000000abc-160.png"),
            (MediaId(0), 320, "thumb-0000000000000000-320.png"),
            (MediaId(u64::MAX), 640, "thumb-ffffffffffffffff-640.png"),
        ] {
            assert_eq!(
                thumbnail_cache_path(&cache, &id, width),
                cache.join(file_name),
                "{id}@{width}"
            );
            // The `{media_id:016x}` rendering agrees with `MediaId`'s
            // `Display` (also 16 zero-padded lowercase hex digits).
            assert_eq!(
                thumbnail_cache_path(&cache, &id, width),
                cache.join(format!("thumb-{id}-{width}.png")),
                "{id}@{width}"
            );
        }
        // Deterministic: same inputs, same path, every call.
        let id = MediaId(42);
        assert_eq!(
            thumbnail_cache_path(&cache, &id, 320),
            thumbnail_cache_path(&cache, &id, 320)
        );
        // Width is recorded verbatim (snapping is the caller's job,
        // via `nearest_thumbnail_width`/`thumbnail_path_for`).
        assert_eq!(
            thumbnail_cache_path(&cache, &id, 200),
            cache.join("thumb-000000000000002a-200.png")
        );
        assert_eq!(
            thumbnail_cache_path(&cache, &id, 0),
            cache.join("thumb-000000000000002a-0.png")
        );
        // Distinct ids, widths, and cache dirs never collide.
        assert_ne!(
            thumbnail_cache_path(&cache, &id, 320),
            thumbnail_cache_path(&cache, &MediaId(43), 320)
        );
        assert_ne!(
            thumbnail_cache_path(&cache, &id, 320),
            thumbnail_cache_path(&cache, &id, 640)
        );
        assert_ne!(
            thumbnail_cache_path(&cache, &id, 320),
            thumbnail_cache_path(Path::new("elsewhere"), &id, 320)
        );
    }

    #[test]
    fn thumbnail_widths_table_and_nearest_snap() {
        assert_eq!(THUMBNAIL_WIDTHS, [160, 320, 640]);
        assert_eq!(DEFAULT_THUMBNAIL_WIDTH, 320);
        assert!(
            THUMBNAIL_WIDTHS.contains(&DEFAULT_THUMBNAIL_WIDTH),
            "pool requests must use a preset width"
        );
        // Smallest preset >= target, clamped at both ends above 0.
        for (target, expected) in [
            (0, 160),
            (1, 160),
            (159, 160),
            (160, 160),
            (161, 320),
            (200, 320),
            (319, 320),
            (320, 320),
            (321, 640),
            (639, 640),
            (640, 640),
            (641, 640),
            (100_000, 640),
            (u32::MAX, 640),
        ] {
            assert_eq!(nearest_thumbnail_width(target), expected, "{target}");
        }
        // Every preset snaps to itself.
        for preset in THUMBNAIL_WIDTHS {
            assert_eq!(nearest_thumbnail_width(preset), preset);
        }
    }

    #[test]
    fn thumbnail_is_fresh_and_needs_thumbnail_with_fixture_mtimes() {
        let dir = thumb_temp_dir("cache-freshness");
        let source = dir.join("clip.mp4");
        let thumb = dir.join("thumb-000000000000002a-320.png");
        std::fs::write(&source, b"media").expect("write source fixture");
        set_fixture_mtime(&source, 1000);

        // Missing thumbnail: not fresh, needs one.
        assert!(!thumbnail_is_fresh(&thumb, &source));
        assert!(needs_thumbnail(&thumb, &source));

        // Older than the source: stale.
        std::fs::write(&thumb, b"thumb").expect("write thumb fixture");
        set_fixture_mtime(&thumb, 999);
        assert!(!thumbnail_is_fresh(&thumb, &source));
        assert!(needs_thumbnail(&thumb, &source));

        // Equal mtime: fresh (`>=` semantics).
        set_fixture_mtime(&thumb, 1000);
        assert!(thumbnail_is_fresh(&thumb, &source));
        assert!(!needs_thumbnail(&thumb, &source));

        // Newer than the source: fresh.
        set_fixture_mtime(&thumb, 2000);
        assert!(thumbnail_is_fresh(&thumb, &source));
        assert!(!needs_thumbnail(&thumb, &source));

        // Missing source: never fresh, even with an existing,
        // newer thumbnail (documented in `thumbnail_is_fresh`).
        let missing_source = dir.join("gone.mp4");
        assert!(!thumbnail_is_fresh(&thumb, &missing_source));
        assert!(needs_thumbnail(&thumb, &missing_source));

        // Missing both, and a directory at the thumbnail path: not fresh.
        assert!(!thumbnail_is_fresh(&missing_source, &source));
        std::fs::remove_file(&thumb).expect("remove thumb fixture");
        std::fs::create_dir(&thumb).expect("create thumb-named dir");
        assert!(!thumbnail_is_fresh(&thumb, &source));
        assert!(needs_thumbnail(&thumb, &source));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumbnail_path_for_known_unknown_and_snapping() {
        let dir = thumb_temp_dir("cache-path-for");
        let cache = dir.join("cache");
        let source = dir.join("clip.mp4");
        std::fs::write(&source, b"media").expect("write source fixture");

        let mut pool = MediaPool::new();
        // Empty pool: every id is unknown.
        assert_eq!(pool.thumbnail_path_for(&MediaId(999), &cache, 160), None);

        let id = pool.add_path(&source);
        let ghost = MediaId(999);
        assert_eq!(pool.thumbnail_path_for(&ghost, &cache, 160), None);
        assert_eq!(
            pool.thumbnail_path_for(
                &media_id_for_path(Path::new("/media/ghost.mp4")),
                &cache,
                320,
            ),
            None
        );

        // Known id: `target_width` snaps up to the next preset.
        for (target, preset) in [
            (0, 160),
            (100, 160),
            (160, 160),
            (161, 320),
            (320, 320),
            (321, 640),
            (9999, 640),
        ] {
            assert_eq!(
                pool.thumbnail_path_for(&id, &cache, target),
                Some(thumbnail_cache_path(&cache, &id, preset)),
                "target {target}"
            );
        }

        // Removed media is unknown again.
        assert!(pool.remove(id));
        assert_eq!(pool.thumbnail_path_for(&id, &cache, 160), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pool_thumbnail_requests_lists_missing_and_stale_only() {
        let dir = thumb_temp_dir("cache-requests");
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).expect("create cache fixture dir");
        let a_source = dir.join("a.mp4");
        let b_source = dir.join("b.mp4");
        std::fs::write(&a_source, b"a").expect("write a fixture");
        std::fs::write(&b_source, b"b").expect("write b fixture");
        set_fixture_mtime(&a_source, 2000);
        set_fixture_mtime(&b_source, 2000);

        // Empty pool: no requests.
        assert!(MediaPool::new().pool_thumbnail_requests(&cache).is_empty());

        let mut pool = MediaPool::new();
        let a = pool.add_path(&a_source);
        let b = pool.add_path(&b_source);
        let a_thumb = thumbnail_cache_path(&cache, &a, DEFAULT_THUMBNAIL_WIDTH);
        let b_thumb = thumbnail_cache_path(&cache, &b, DEFAULT_THUMBNAIL_WIDTH);
        assert_eq!(DEFAULT_THUMBNAIL_WIDTH, 320, "request width is the 320 preset");
        assert_eq!(a_thumb, cache.join(format!("thumb-{a}-320.png")));

        // Both missing: both requested, in pool insertion order, at
        // the default width.
        assert_eq!(
            pool.pool_thumbnail_requests(&cache),
            vec![(a, a_thumb.clone()), (b, b_thumb.clone())]
        );

        // `b` fresh (equal mtime): only `a` remains.
        std::fs::write(&b_thumb, b"thumb").expect("write b thumb fixture");
        set_fixture_mtime(&b_thumb, 2000);
        assert_eq!(pool.pool_thumbnail_requests(&cache), vec![(a, a_thumb.clone())]);

        // `a` present but stale (older than its source): still requested.
        std::fs::write(&a_thumb, b"thumb").expect("write a thumb fixture");
        set_fixture_mtime(&a_thumb, 1999);
        assert_eq!(pool.pool_thumbnail_requests(&cache), vec![(a, a_thumb.clone())]);

        // `a` fresh (newer): nothing left to generate.
        set_fixture_mtime(&a_thumb, 3000);
        assert!(pool.pool_thumbnail_requests(&cache).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- media list organization (sort/filter) -------------------------

    #[test]
    fn media_kind_rank_orders_video_audio_image_unknown() {
        // `MediaKind` has no `Ord`: this rank fn is the documented
        // ordering (declaration order) `KindThenName` sorts by.
        assert_eq!(media_kind_rank(MediaKind::Video), 0);
        assert_eq!(media_kind_rank(MediaKind::Audio), 1);
        assert_eq!(media_kind_rank(MediaKind::Image), 2);
        assert_eq!(media_kind_rank(MediaKind::Unknown), 3);
        assert!(media_kind_rank(MediaKind::Video) < media_kind_rank(MediaKind::Audio));
        assert!(media_kind_rank(MediaKind::Audio) < media_kind_rank(MediaKind::Image));
        assert!(media_kind_rank(MediaKind::Image) < media_kind_rank(MediaKind::Unknown));
    }

    #[test]
    fn sort_media_items_name_asc_and_desc_are_case_insensitive() {
        let fixture = vec![
            pooled_item("/media/banana.mp4", Some(30.0)),
            pooled_item("/media/Apple.mp4", Some(10.0)),
            pooled_item("/media/cherry.mp3", Some(20.0)),
        ];
        fn names<'a>(items: &'a [MediaItem]) -> Vec<&'a str> {
            items.iter().map(|item| item.name.as_str()).collect()
        }

        let mut ascending = fixture.clone();
        sort_media_items(&mut ascending, MediaSort::NameAsc);
        assert_eq!(names(&ascending), vec!["Apple.mp4", "banana.mp4", "cherry.mp3"]);

        let mut descending = fixture.clone();
        sort_media_items(&mut descending, MediaSort::NameDesc);
        assert_eq!(names(&descending), vec!["cherry.mp3", "banana.mp4", "Apple.mp4"]);

        // Sorting in place never drops or duplicates items.
        assert_eq!(ascending.len(), 3);
        assert_eq!(descending.len(), 3);
    }

    #[test]
    fn sort_media_items_duration_treats_none_and_non_finite_as_zero() {
        // Insertion order interleaves the zero-normalized group (NaN,
        // unprobed, +inf, -inf) with real durations so the expected
        // orders below also pin stable order within that group.
        let fixture = vec![
            pooled_item("/media/long.mp4", Some(30.0)),
            pooled_item("/media/short.mp4", Some(10.0)),
            pooled_item("/media/nan.mp4", Some(f64::NAN)),
            pooled_item("/media/mid.mp4", Some(20.0)),
            pooled_item("/media/unprobed.mp4", None),
            pooled_item("/media/positive-inf.mp4", Some(f64::INFINITY)),
            pooled_item("/media/negative-inf.mp4", Some(f64::NEG_INFINITY)),
        ];
        fn names<'a>(items: &'a [MediaItem]) -> Vec<&'a str> {
            items.iter().map(|item| item.name.as_str()).collect()
        }

        let mut ascending = fixture.clone();
        sort_media_items(&mut ascending, MediaSort::DurationAsc);
        assert_eq!(
            names(&ascending),
            vec![
                "nan.mp4",
                "unprobed.mp4",
                "positive-inf.mp4",
                "negative-inf.mp4",
                "short.mp4",
                "mid.mp4",
                "long.mp4",
            ]
        );

        let mut descending = fixture.clone();
        sort_media_items(&mut descending, MediaSort::DurationDesc);
        assert_eq!(
            names(&descending),
            vec![
                "long.mp4",
                "mid.mp4",
                "short.mp4",
                "nan.mp4",
                "unprobed.mp4",
                "positive-inf.mp4",
                "negative-inf.mp4",
            ]
        );
        assert_eq!(ascending.len(), 7);
        assert_eq!(descending.len(), 7);
    }

    #[test]
    fn sort_media_items_kind_then_name_groups_by_rank_then_name() {
        let fixture = vec![
            pooled_item("/media/zebra.png", None),
            pooled_item("/media/banana.mp3", Some(1.0)),
            pooled_item("/media/cherry.mp4", Some(2.0)),
            pooled_item("/media/apple.png", None),
            pooled_item("/media/Apple.mp3", Some(3.0)),
            pooled_item("/media/Banana.mp4", Some(4.0)),
            pooled_item("/media/notes.txt", None),
        ];
        let mut sorted = fixture;
        sort_media_items(&mut sorted, MediaSort::KindThenName);
        let names: Vec<&str> = sorted.iter().map(|item| item.name.as_str()).collect();
        // Video (case-insensitive name), then Audio, then Image, then
        // Unknown -- `media_kind_rank` order, name ascending per kind.
        assert_eq!(
            names,
            vec![
                "Banana.mp4",
                "cherry.mp4",
                "Apple.mp3",
                "banana.mp3",
                "apple.png",
                "zebra.png",
                "notes.txt",
            ]
        );
        let kinds: Vec<MediaKind> = sorted.iter().map(|item| item.kind).collect();
        assert_eq!(
            kinds,
            vec![
                MediaKind::Video,
                MediaKind::Video,
                MediaKind::Audio,
                MediaKind::Audio,
                MediaKind::Image,
                MediaKind::Image,
                MediaKind::Unknown,
            ]
        );
    }

    #[test]
    fn sort_media_items_is_stable_for_equal_keys() {
        // Three items share one case-insensitive name key (and one
        // duration key); tags -- unused by every sort key -- identify
        // them so insertion order can be asserted exactly.
        let tagged = |path: &str, name: &str, tag: &str| {
            let mut item = pooled_item(path, Some(5.0));
            item.name = name.to_string();
            item.tags = vec![tag.to_string()];
            item
        };
        let fixture = vec![
            tagged("/media/a/clip.mp4", "same.mp4", "first"),
            tagged("/media/b/clip.mp4", "SAME.mp4", "second"),
            tagged("/media/c/clip.mp4", "Same.mp4", "third"),
            tagged("/media/d/aaa.mp4", "aaa.mp4", "distractor"),
        ];
        fn tags<'a>(items: &'a [MediaItem]) -> Vec<&'a str> {
            items
                .iter()
                .map(|item| item.tags.first().map(|tag| tag.as_str()).unwrap_or(""))
                .collect()
        }

        // Ascending name: the equal-name group keeps insertion order.
        let mut by_name_asc = fixture.clone();
        sort_media_items(&mut by_name_asc, MediaSort::NameAsc);
        assert_eq!(tags(&by_name_asc), vec!["distractor", "first", "second", "third"]);

        // Descending name must not reverse the equal group either
        // (stable comparator, not sort-then-reverse).
        let mut by_name_desc = fixture.clone();
        sort_media_items(&mut by_name_desc, MediaSort::NameDesc);
        assert_eq!(tags(&by_name_desc), vec!["first", "second", "third", "distractor"]);

        // All durations equal (5.0): both directions keep input order.
        let mut by_duration_asc = fixture.clone();
        sort_media_items(&mut by_duration_asc, MediaSort::DurationAsc);
        assert_eq!(tags(&by_duration_asc), vec!["first", "second", "third", "distractor"]);
        let mut by_duration_desc = fixture.clone();
        sort_media_items(&mut by_duration_desc, MediaSort::DurationDesc);
        assert_eq!(tags(&by_duration_desc), vec!["first", "second", "third", "distractor"]);
    }

    #[test]
    fn filter_media_items_blank_query_returns_all_refs_in_order() {
        let fixture = vec![
            pooled_item("/media/Beach Clip.mp4", Some(1.0)),
            pooled_item("/media/song.mp3", Some(2.0)),
            pooled_item("/other/photo.png", None),
        ];
        for query in ["", "   ", "\t\n"] {
            let matched = filter_media_items(&fixture, query);
            assert_eq!(matched.len(), 3, "query {query:?}");
            assert_eq!(
                matched.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(),
                vec!["Beach Clip.mp4", "song.mp3", "photo.png"],
                "query {query:?}"
            );
            // The refs borrow the fixture items themselves, in order.
            for (matched_item, fixture_item) in matched.iter().zip(fixture.iter()) {
                assert!(std::ptr::eq(*matched_item, fixture_item));
            }
        }
        // Blank query on an empty pool is just empty.
        assert!(filter_media_items(&[], "  ").is_empty());
    }

    #[test]
    fn filter_media_items_matches_name_and_path_file_name_case_insensitively() {
        // The song item's display name is renamed away from its file
        // name, so each match source can be pinned independently.
        let mut renamed = pooled_item("/media/song.mp3", Some(2.0));
        renamed.name = "Audio Theme".to_string();
        let fixture = vec![
            pooled_item("/media/Beach Clip.mp4", Some(1.0)),
            renamed,
            pooled_item("/other/photo.png", None),
        ];
        fn matched_names<'a>(items: &'a [MediaItem], query: &str) -> Vec<&'a str> {
            filter_media_items(items, query)
                .iter()
                .map(|item| item.name.as_str())
                .collect()
        }

        // Trim + case-insensitive substring on the display/file name.
        assert_eq!(matched_names(&fixture, "  BEACH "), vec!["Beach Clip.mp4"]);
        assert_eq!(matched_names(&fixture, "clip.mp"), vec!["Beach Clip.mp4"]);
        assert_eq!(matched_names(&fixture, "PHOTO"), vec!["photo.png"]);

        // Display name only (the renamed item's file name has no
        // "theme"), and path file name only (its display name has no
        // "song.mp"), both match.
        assert_eq!(matched_names(&fixture, "theme"), vec!["Audio Theme"]);
        assert_eq!(matched_names(&fixture, "SONG.MP"), vec!["Audio Theme"]);

        // Substring, not prefix: a middle fragment matches too.
        assert_eq!(matched_names(&fixture, "each cl"), vec!["Beach Clip.mp4"]);

        // Directory components are not searched (name + file name only).
        assert!(matched_names(&fixture, "media").is_empty());
        assert!(matched_names(&fixture, "other").is_empty());

        // No match: empty; a blank query still yields every item.
        assert!(matched_names(&fixture, "zzz-nope").is_empty());
        assert_eq!(
            matched_names(&fixture, ""),
            vec!["Beach Clip.mp4", "Audio Theme", "photo.png"]
        );
        assert!(filter_media_items(&[], "clip").is_empty());
    }

    // -- visible_items / panel list state (T1360) ----------------------

    fn visible_item_names<'a>(pool: &'a MediaPool) -> Vec<&'a str> {
        let visible = pool.visible_items();
        visible
            .into_iter()
            .map(|item| item.name.as_str())
            .collect()
    }

    fn set_pool_duration(pool: &mut MediaPool, id: MediaId, duration_sec: Option<f64>) {
        if let Some(item) = pool.items.iter_mut().find(|item| item.id == id) {
            item.duration_sec = duration_sec;
        }
    }

    #[test]
    fn visible_items_state_defaults_are_name_asc_and_blank_query() {
        let pool = MediaPool::new();
        assert_eq!(pool.sort, MediaSort::NameAsc);
        assert_eq!(pool.media_sort(), MediaSort::NameAsc);
        assert_eq!(pool.filter_query.as_str(), "");
        assert_eq!(pool.filter_query(), "");
        assert_eq!(MediaPool::default().media_sort(), MediaSort::NameAsc);
        assert_eq!(MediaPool::default().filter_query(), "");
        assert_eq!(MediaSort::default(), MediaSort::NameAsc);
        assert!(pool.visible_items().is_empty());

        // The selector list covers every variant exactly once, each
        // with a distinct non-empty label.
        assert_eq!(
            MediaSort::ALL,
            [
                MediaSort::NameAsc,
                MediaSort::NameDesc,
                MediaSort::DurationAsc,
                MediaSort::DurationDesc,
                MediaSort::KindThenName,
            ]
        );
        let mut labels: Vec<&str> = MediaSort::ALL.iter().map(|sort| sort.label()).collect();
        assert!(labels.iter().all(|label| !label.is_empty()));
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), MediaSort::ALL.len());
    }

    #[test]
    fn visible_items_default_preserves_legacy_sorted_items_order() {
        // T1360 legacy-default rule: blank query + `NameAsc` (the
        // fresh-pool state) returns exactly
        // `sorted_items(PoolSort::Name)`, `PoolSort` semantics intact.
        let mut pool = MediaPool::new();
        let banana = pool.add_path("/media/banana.mp4");
        let apple = pool.add_path("/media/Apple.mp4");
        let cherry = pool.add_path("/media/cherry.mp3");
        // Durations that would order differently prove the legacy
        // name order (not a duration order) is what shows by default.
        set_pool_duration(&mut pool, banana, Some(30.0));
        set_pool_duration(&mut pool, apple, Some(10.0));
        set_pool_duration(&mut pool, cherry, Some(20.0));

        let legacy_ids: Vec<MediaId> = pool
            .sorted_items(PoolSort::Name)
            .iter()
            .map(|item| item.id)
            .collect();
        let visible_ids: Vec<MediaId> = pool
            .visible_items()
            .iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(visible_ids, legacy_ids);
        assert_eq!(
            visible_item_names(&pool),
            vec!["Apple.mp4", "banana.mp4", "cherry.mp3"]
        );

        // A whitespace-only query is still blank: legacy order again.
        pool.set_filter_query("   ");
        assert_eq!(pool.filter_query(), "   ");
        let visible_ids: Vec<MediaId> = pool
            .visible_items()
            .iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(visible_ids, legacy_ids);

        // Showing items never reorders the pool itself.
        let insertion: Vec<&str> = pool.items().iter().map(|item| item.name.as_str()).collect();
        assert_eq!(insertion, vec!["banana.mp4", "Apple.mp4", "cherry.mp3"]);
    }

    #[test]
    fn visible_items_query_filter_applies_filter_media_items() {
        let mut pool = MediaPool::new();
        // Insertion order is the reverse of `NameAsc` so the filtered
        // path's sort (not insertion order) is what is asserted.
        pool.add_path("/media/Beach Sunset.mp4");
        pool.add_path("/media/Beach Clip.mp4");
        let song = pool.add_path("/media/song.mp3");
        // Renamed away from its file name: the path-file-name match
        // below only works through `filter_media_items`.
        assert!(pool.rename_item(song, "Audio Theme"));

        pool.set_filter_query("  BEACH ");
        assert_eq!(
            visible_item_names(&pool),
            vec!["Beach Clip.mp4", "Beach Sunset.mp4"]
        );

        pool.set_filter_query("SONG.MP");
        assert_eq!(visible_item_names(&pool), vec!["Audio Theme"]);

        pool.set_filter_query("zzz-nope");
        assert!(pool.visible_items().is_empty());

        // Clearing the query returns to the legacy default order.
        pool.set_filter_query("");
        let legacy_ids: Vec<MediaId> = pool
            .sorted_items(PoolSort::Name)
            .iter()
            .map(|item| item.id)
            .collect();
        let visible_ids: Vec<MediaId> = pool
            .visible_items()
            .iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(visible_ids, legacy_ids);
    }

    #[test]
    fn visible_items_duration_sort_and_query_combo() {
        let mut pool = MediaPool::new();
        let long = pool.add_path("/media/beach-long.mp4");
        let short = pool.add_path("/media/beach-short.mp4");
        pool.add_path("/media/other.mp4");
        let mid = pool.add_path("/media/beach-mid.mp4");
        set_pool_duration(&mut pool, long, Some(30.0));
        set_pool_duration(&mut pool, short, Some(10.0));
        set_pool_duration(&mut pool, mid, Some(20.0));

        // `MediaSort` duration semantics (unlike legacy `PoolSort`):
        // unprobed `None` normalizes to `0.0`, so it leads ascending
        // and trails descending.
        pool.set_media_sort(MediaSort::DurationAsc);
        assert_eq!(pool.media_sort(), MediaSort::DurationAsc);
        assert_eq!(
            visible_item_names(&pool),
            vec![
                "other.mp4",
                "beach-short.mp4",
                "beach-mid.mp4",
                "beach-long.mp4",
            ]
        );

        pool.set_media_sort(MediaSort::DurationDesc);
        assert_eq!(
            visible_item_names(&pool),
            vec![
                "beach-long.mp4",
                "beach-mid.mp4",
                "beach-short.mp4",
                "other.mp4",
            ]
        );

        // Query + duration combined: only the beach subset, shortest
        // first -- the unprobed non-match no longer appears.
        pool.set_media_sort(MediaSort::DurationAsc);
        pool.set_filter_query("beach");
        assert_eq!(
            visible_item_names(&pool),
            vec!["beach-short.mp4", "beach-mid.mp4", "beach-long.mp4"]
        );

        // A name sort through the filtered path, for completeness.
        pool.set_filter_query("");
        pool.set_media_sort(MediaSort::NameDesc);
        assert_eq!(
            visible_item_names(&pool),
            vec![
                "other.mp4",
                "beach-short.mp4",
                "beach-mid.mp4",
                "beach-long.mp4",
            ]
        );

        // No visible ordering ever mutates pool insertion order.
        let insertion: Vec<&str> = pool.items().iter().map(|item| item.name.as_str()).collect();
        assert_eq!(
            insertion,
            vec![
                "beach-long.mp4",
                "beach-short.mp4",
                "other.mp4",
                "beach-mid.mp4",
            ]
        );
    }

    // -- media bins/folders (MIGRATION 3.7.1 partial) -------------------

    fn bin_item_names<'a>(items: Vec<&'a MediaItem>) -> Vec<&'a str> {
        items.into_iter().map(|item| item.name.as_str()).collect()
    }

    fn visible_bin_item_names<'a>(pool: &'a MediaPool, bin: Option<&str>) -> Vec<&'a str> {
        bin_item_names(pool.visible_items_in_bin(bin))
    }

    #[test]
    fn bin_lifecycle_create_rename_delete() {
        let mut pool = MediaPool::new();
        // Fresh-pool defaults: no bins/assignments, counter unused.
        assert!(pool.bins().is_empty());
        assert!(pool.bins.is_empty());
        assert!(pool.item_bin.is_empty());
        assert_eq!(pool.bins_counter, 0);
        assert!(MediaPool::default().bins().is_empty());

        let interviews = pool.create_bin("  Interviews  ").expect("first bin");
        assert_eq!(interviews, "bin-1");
        assert_eq!(pool.bins().len(), 1);
        assert_eq!(pool.bins()[0].id, "bin-1");
        assert_eq!(pool.bins()[0].name, "Interviews", "name stored trimmed");
        let broll = pool.create_bin("B-roll").expect("second bin");
        assert_eq!(broll, "bin-2");

        // Rename: trimmed, deduped against *other* bins
        // case-insensitively; unknown ids and blank names rejected.
        assert!(pool.rename_bin(&interviews, "  Interview Selects "));
        assert_eq!(pool.bins()[0].id, "bin-1", "rename keeps the id");
        assert_eq!(pool.bins()[0].name, "Interview Selects");
        assert!(!pool.rename_bin(&interviews, "b-roll"));
        assert_eq!(pool.bins()[0].name, "Interview Selects", "rejected rename");
        assert!(!pool.rename_bin(&interviews, "   "));
        assert!(!pool.rename_bin("bin-999", "Nope"));
        // Renaming to the bin's own name in another casing succeeds.
        assert!(pool.rename_bin(&interviews, "INTERVIEW SELECTS"));
        assert_eq!(pool.bins()[0].name, "INTERVIEW SELECTS");

        // Delete: unknown id is `false`; the id is not recycled for a
        // later bin, but the freed name may be reused.
        assert!(!pool.delete_bin("bin-999"));
        assert!(pool.delete_bin(&broll));
        assert_eq!(pool.bins().len(), 1);
        assert!(!pool.delete_bin(&broll));
        let recreated = pool.create_bin("b-roll").expect("name freed by delete");
        assert_eq!(recreated, "bin-3");
        assert_eq!(
            pool.bins()[1],
            MediaBin {
                id: "bin-3".to_string(),
                name: "b-roll".to_string(),
            }
        );
    }

    #[test]
    fn bin_create_rejects_empty_and_duplicate_names_without_burning_ids() {
        let mut pool = MediaPool::new();
        assert_eq!(pool.create_bin(""), None);
        assert_eq!(pool.create_bin("   "), None);
        assert!(pool.bins().is_empty());
        assert_eq!(pool.bins_counter, 0);

        assert_eq!(pool.create_bin("Clips").as_deref(), Some("bin-1"));
        assert_eq!(pool.create_bin("clips"), None);
        assert_eq!(pool.create_bin("  CLIPS "), None);
        assert_eq!(pool.bins().len(), 1);

        // Rejected creations consumed no id numbers.
        assert_eq!(pool.create_bin("Audio").as_deref(), Some("bin-2"));
        assert_eq!(pool.bins()[1].name, "Audio");
    }

    #[test]
    fn bin_assign_unassign_bin_of_and_unknowns() {
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.mp4");
        let b = pool.add_path("/media/b.mp4");
        let ghost = media_id_for_path(Path::new("/media/ghost.mp4"));
        let interviews = pool.create_bin("Interviews").expect("bin-1");
        assert_eq!(pool.bin_of(&a), None);

        // Unknown media: `false` in both forms, nothing recorded.
        assert!(!pool.assign_to_bin(&ghost, Some(interviews.as_str())));
        assert!(!pool.assign_to_bin(&ghost, None));
        assert_eq!(pool.bin_of(&ghost), None);
        assert!(!pool.item_bin.contains_key(&ghost));

        // Unknown bin: `false`, assignment unchanged.
        assert!(!pool.assign_to_bin(&a, Some("bin-999")));
        assert!(!pool.assign_to_bin(&a, Some("no-such-bin")));
        assert_eq!(pool.bin_of(&a), None);

        // Assign by id; re-assigning the same bin is an idempotent `true`.
        assert!(pool.assign_to_bin(&a, Some(interviews.as_str())));
        assert_eq!(pool.bin_of(&a), Some("bin-1"));
        assert!(pool.assign_to_bin(&a, Some("bin-1")));
        assert!(!pool.assign_to_bin(&a, Some("bin-999")));
        assert_eq!(pool.bin_of(&a), Some("bin-1"), "unknown bin keeps assignment");

        // Assign by name (case-insensitive fallback) resolves to the id.
        assert!(pool.assign_to_bin(&b, Some("interviews")));
        assert_eq!(pool.bin_of(&b), Some("bin-1"));

        // Moving between bins, by the other bin's name.
        let broll = pool.create_bin("B-roll").expect("bin-2");
        assert!(pool.assign_to_bin(&a, Some("B-ROLL")));
        assert_eq!(pool.bin_of(&a), Some(broll.as_str()));

        // Id wins over a colliding name: a bin named "bin-1" (id
        // "bin-3") does not hijack the "bin-1" reference.
        let tricky = pool.create_bin("bin-1").expect("bin-3");
        assert_eq!(tricky, "bin-3");
        assert!(pool.assign_to_bin(&a, Some("bin-1")));
        assert_eq!(pool.bin_of(&a), Some("bin-1"));

        // Unassign (`None`): `true` only when the item was assigned.
        assert!(pool.assign_to_bin(&a, None));
        assert_eq!(pool.bin_of(&a), None);
        assert!(!pool.assign_to_bin(&a, None));

        // `remove` prunes the assignment: re-adding the same path
        // (same id) does not resurrect it.
        assert!(pool.assign_to_bin(&b, Some(interviews.as_str())));
        assert!(pool.remove(b));
        assert_eq!(pool.bin_of(&b), None);
        assert!(!pool.item_bin.contains_key(&b));
        let b_again = pool.add_path("/media/b.mp4");
        assert_eq!(b_again, b);
        assert_eq!(pool.bin_of(&b_again), None);

        // `remove_items` prunes too.
        assert!(pool.assign_to_bin(&a, Some(interviews.as_str())));
        assert_eq!(pool.remove_items(&[a]), 1);
        assert_eq!(pool.bin_of(&a), None);
        assert!(!pool.item_bin.contains_key(&a));
    }

    #[test]
    fn bin_delete_unassigns_and_items_in_bin_root_and_unknown() {
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.mp4");
        let b = pool.add_path("/media/b.mp4");
        let c = pool.add_path("/media/c.mp3");
        pool.add_path("/media/d.png");
        let x = pool.create_bin("X").expect("bin-1");
        let y = pool.create_bin("Y").expect("bin-2");
        assert!(pool.assign_to_bin(&a, Some(x.as_str())));
        assert!(pool.assign_to_bin(&b, Some(x.as_str())));
        assert!(pool.assign_to_bin(&c, Some(y.as_str())));

        // Insertion order; `None` is the unassigned root; an unknown
        // bin (or empty reference) is empty; name fallback == id.
        assert_eq!(
            bin_item_names(pool.items_in_bin(Some(x.as_str()))),
            vec!["a.mp4", "b.mp4"]
        );
        assert_eq!(
            bin_item_names(pool.items_in_bin(Some("x"))),
            vec!["a.mp4", "b.mp4"]
        );
        assert_eq!(
            bin_item_names(pool.items_in_bin(Some(y.as_str()))),
            vec!["c.mp3"]
        );
        assert_eq!(bin_item_names(pool.items_in_bin(None)), vec!["d.png"]);
        assert!(pool.items_in_bin(Some("bin-999")).is_empty());
        assert!(pool.items_in_bin(Some("")).is_empty());

        // Deleting a bin unassigns (does not delete) its items.
        assert!(pool.delete_bin(&x));
        assert_eq!(pool.bin_of(&a), None);
        assert_eq!(pool.bin_of(&b), None);
        assert_eq!(pool.bin_of(&c), Some(y.as_str()));
        assert_eq!(
            bin_item_names(pool.items_in_bin(None)),
            vec!["a.mp4", "b.mp4", "d.png"]
        );
        assert!(pool.items_in_bin(Some(x.as_str())).is_empty());
        assert_eq!(pool.bins().len(), 1);
        assert_eq!(pool.bins()[0].id, "bin-2");
    }

    #[test]
    fn bin_visible_items_in_bin_composes_with_sort_and_query() {
        let mut pool = MediaPool::new();
        let long = pool.add_path("/media/beach-long.mp4");
        let short = pool.add_path("/media/beach-short.mp4");
        let other = pool.add_path("/media/other-beach.mp4");
        let song = pool.add_path("/media/song.mp3");
        pool.add_path("/media/beach-free.mp4");
        let selects = pool.create_bin("Selects").expect("bin-1");
        let rejects = pool.create_bin("Rejects").expect("bin-2");
        assert!(pool.assign_to_bin(&long, Some(selects.as_str())));
        assert!(pool.assign_to_bin(&short, Some(selects.as_str())));
        assert!(pool.assign_to_bin(&other, Some(selects.as_str())));
        assert!(pool.assign_to_bin(&song, Some(rejects.as_str())));
        set_pool_duration(&mut pool, long, Some(30.0));
        set_pool_duration(&mut pool, short, Some(10.0));
        set_pool_duration(&mut pool, other, Some(5.0));

        // Fresh defaults (blank query + `NameAsc` legacy order),
        // restricted per bin; the unassigned item is the root view.
        assert_eq!(
            visible_bin_item_names(&pool, Some(selects.as_str())),
            vec!["beach-long.mp4", "beach-short.mp4", "other-beach.mp4"]
        );
        assert_eq!(
            visible_bin_item_names(&pool, Some(rejects.as_str())),
            vec!["song.mp3"]
        );
        assert_eq!(visible_bin_item_names(&pool, None), vec!["beach-free.mp4"]);
        assert!(pool.visible_items_in_bin(Some("bin-999")).is_empty());
        // Name references resolve exactly like ids here too.
        assert_eq!(
            visible_bin_item_names(&pool, Some("selects")),
            vec!["beach-long.mp4", "beach-short.mp4", "other-beach.mp4"]
        );

        // Sort + query compose: only "beach" matches, shortest first;
        // the rejects bin's song is filtered out by the query.
        pool.set_media_sort(MediaSort::DurationAsc);
        pool.set_filter_query("beach");
        assert_eq!(
            visible_bin_item_names(&pool, Some(selects.as_str())),
            vec!["other-beach.mp4", "beach-short.mp4", "beach-long.mp4"]
        );
        assert_eq!(visible_bin_item_names(&pool, None), vec!["beach-free.mp4"]);
        assert!(pool.visible_items_in_bin(Some(rejects.as_str())).is_empty());

        // Another sort through the same bin filter, query cleared.
        pool.set_filter_query("");
        pool.set_media_sort(MediaSort::DurationDesc);
        assert_eq!(
            visible_bin_item_names(&pool, Some(selects.as_str())),
            vec!["beach-long.mp4", "beach-short.mp4", "other-beach.mp4"]
        );
        pool.set_media_sort(MediaSort::NameDesc);
        assert_eq!(
            visible_bin_item_names(&pool, Some(selects.as_str())),
            vec!["other-beach.mp4", "beach-short.mp4", "beach-long.mp4"]
        );

        // Bin filtering never reorders the pool itself.
        let insertion: Vec<&str> = pool.items().iter().map(|item| item.name.as_str()).collect();
        assert_eq!(
            insertion,
            vec![
                "beach-long.mp4",
                "beach-short.mp4",
                "other-beach.mp4",
                "song.mp3",
                "beach-free.mp4",
            ]
        );
    }

    #[test]
    fn bin_clear_drops_bins_and_assignments_but_not_counter_or_generation() {
        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/a.mp4");
        let bin = pool.create_bin("Selects").expect("bin-1");
        assert!(pool.assign_to_bin(&id, Some(bin.as_str())));
        let generation = pool.work_generation();

        pool.clear();
        // Generation behavior is preserved (T1220); bins/assignments go.
        assert_eq!(pool.work_generation(), next_generation(generation));
        assert!(pool.is_empty());
        assert!(pool.bins().is_empty());
        assert!(pool.item_bin.is_empty());
        assert_eq!(pool.bin_of(&id), None);
        assert!(pool.items_in_bin(None).is_empty());

        // A re-added same-path item starts unassigned, and a new bin
        // gets a fresh (non-recycled) id: the counter is not reset.
        let readded = pool.add_path("/media/a.mp4");
        assert_eq!(readded, id);
        assert_eq!(pool.bin_of(&readded), None);
        assert_eq!(bin_item_names(pool.items_in_bin(None)), vec!["a.mp4"]);
        assert_eq!(pool.create_bin("Selects").as_deref(), Some("bin-2"));
        assert_eq!(pool.bins_counter, 2);
    }

    // -- panel view mode (T1768, AUDIT-MEDIA-37 §3.7.1) ------------------

    #[test]
    fn view_mode_defaults_to_list_and_setter_round_trips() {
        assert_eq!(MediaPoolViewMode::default(), MediaPoolViewMode::List);
        let mut pool = MediaPool::new();
        assert_eq!(pool.view_mode, MediaPoolViewMode::List);
        assert_eq!(pool.media_view_mode(), MediaPoolViewMode::List);
        assert_eq!(MediaPool::default().view_mode, MediaPoolViewMode::List);
        assert_eq!(
            MediaPool::default().media_view_mode(),
            MediaPoolViewMode::List
        );
        assert!(!MediaPoolViewMode::List.is_grid());
        assert!(MediaPoolViewMode::GridLarge.is_grid());
        assert!(MediaPoolViewMode::GridSmall.is_grid());

        // Direct field write and the setter are the same state.
        pool.view_mode = MediaPoolViewMode::GridLarge;
        assert_eq!(pool.media_view_mode(), MediaPoolViewMode::GridLarge);
        pool.set_view_mode(MediaPoolViewMode::GridSmall);
        assert_eq!(pool.view_mode, MediaPoolViewMode::GridSmall);
        pool.set_view_mode(MediaPoolViewMode::List);
        assert_eq!(pool.media_view_mode(), MediaPoolViewMode::List);

        // `clear` (like sort/filter) leaves the view mode untouched.
        pool.set_view_mode(MediaPoolViewMode::GridLarge);
        pool.add_path("/media/beach.png");
        pool.clear();
        assert_eq!(pool.view_mode, MediaPoolViewMode::GridLarge);
    }

    #[test]
    fn view_mode_labels_and_all_cover_every_variant_once() {
        assert_eq!(MediaPoolViewMode::List.label(), "List");
        assert_eq!(MediaPoolViewMode::GridSmall.label(), "Grid");
        assert_eq!(MediaPoolViewMode::GridLarge.label(), "Large grid");
        assert_eq!(
            MediaPoolViewMode::ALL,
            [
                MediaPoolViewMode::List,
                MediaPoolViewMode::GridLarge,
                MediaPoolViewMode::GridSmall,
            ]
        );
        let mut labels: Vec<&str> =
            MediaPoolViewMode::ALL.iter().map(|mode| mode.label()).collect();
        assert!(labels.iter().all(|label| !label.is_empty()));
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), MediaPoolViewMode::ALL.len());
    }

    #[test]
    fn cell_size_table_for_each_view_mode() {
        assert_eq!(GRID_LARGE_CELL_SIZE, 160.0);
        assert_eq!(GRID_SMALL_CELL_SIZE, 96.0);
        assert_eq!(cell_size(MediaPoolViewMode::GridLarge), 160.0);
        assert_eq!(cell_size(MediaPoolViewMode::GridSmall), 96.0);
        // List mode has no grid cells (see `cell_size` docs).
        assert_eq!(cell_size(MediaPoolViewMode::List), 0.0);
    }

    #[test]
    fn grid_columns_table_clamps_to_minimum_one() {
        use MediaPoolViewMode::{GridLarge, GridSmall, List};
        // T2354 (T2206 finding 3): expectations are now spacing-aware,
        // `max(1, floor((width + 8) / (cell + 8)))` with the grid's
        // 8pt gaps -- N columns need N*cell + (N-1)*8 points. Rows
        // whose expected value changed from the old spacing-blind
        // `floor(width / cell)` table are exactly the widths that
        // fit N cells but not N cells plus their gaps: 320 (was 2
        // large), 480 (was 3 large, 5 small), 192 (was 2 small) and
        // 960 (was 10 small). Exact-fit rows (328 = 2*160+8,
        // 496 = 3*160+16, 200 = 2*96+8) and one-less rows (327, 495,
        // 199) pin both sides of each boundary.
        // Large cells are 160 wide, gap 8 (stride 168).
        for (width, expected) in [
            (0.0_f32, 1_usize),
            (-160.0, 1),
            (80.0, 1),
            (159.0, 1),
            (160.0, 1),
            (319.0, 1),
            (320.0, 1),
            (327.0, 1),
            (328.0, 2),
            (479.0, 2),
            (480.0, 2),
            (495.0, 2),
            (496.0, 3),
            (1000.0, 6),
        ] {
            assert_eq!(grid_columns(width, GridLarge), expected, "width {width}");
        }
        // Small cells are 96 wide, gap 8 (stride 104).
        for (width, expected) in [
            (0.0_f32, 1_usize),
            (95.0, 1),
            (96.0, 1),
            (191.0, 1),
            (192.0, 1),
            (199.0, 1),
            (200.0, 2),
            (480.0, 4),
            (960.0, 9),
        ] {
            assert_eq!(grid_columns(width, GridSmall), expected, "width {width}");
        }
        // List mode and non-finite widths fall back to the minimum.
        assert_eq!(grid_columns(480.0, List), 1);
        assert_eq!(grid_columns(f32::NAN, GridLarge), 1);
        assert_eq!(grid_columns(f32::INFINITY, GridSmall), 1);
        assert_eq!(grid_columns(f32::NEG_INFINITY, GridLarge), 1);
    }

    #[test]
    fn grid_columns_for_width_table_spacing_aware() {
        // T2354 (T2206 finding 3): `grid_columns_for_width` is
        // `max(1, floor((available + spacing) / (cell + spacing)))`
        // -- N columns need N*cell + (N-1)*spacing points.
        // (available_width, cell_width, spacing, expected)
        for (available, cell, spacing, expected) in [
            // Exact fits (the trailing gap after the last column
            // does not count): 1, 2 and 3 columns at spacing 8.
            (160.0_f32, 160.0_f32, 8.0_f32, 1_usize),
            (328.0, 160.0, 8.0, 2),
            (496.0, 160.0, 8.0, 3),
            (200.0, 96.0, 8.0, 2),
            (304.0, 96.0, 8.0, 3),
            // One point less than an exact fit drops a column.
            (327.0, 160.0, 8.0, 1),
            (495.0, 160.0, 8.0, 2),
            (199.0, 96.0, 8.0, 1),
            (303.0, 96.0, 8.0, 2),
            // Spacing edges: widths the old spacing-blind
            // `floor(available / cell)` counted as 2 columns fit
            // only 1 once the inter-column gap is charged, and
            // `available == cell + spacing` is still 1 column
            // (the numerator's `+ spacing` alone creates none).
            (320.0, 160.0, 8.0, 1),
            (192.0, 96.0, 8.0, 1),
            (168.0, 160.0, 8.0, 1),
            (336.0, 160.0, 8.0, 2),
            // Zero spacing reduces to the old cell-only division.
            (319.0, 160.0, 0.0, 1),
            (320.0, 160.0, 0.0, 2),
            // Spacing larger than the cell: the exact 2-column fit
            // is 2*96 + 200 = 392, and one less fits only 1.
            (391.0, 96.0, 200.0, 1),
            (392.0, 96.0, 200.0, 2),
            // Tiny widths and `available < cell`: clamped to the
            // single (possibly overflowing) column -- see the
            // fn docs; there is no sub-cell column count.
            (1.0, 160.0, 8.0, 1),
            (80.0, 160.0, 8.0, 1),
            (50.0, 96.0, 8.0, 1),
            (0.0, 160.0, 8.0, 1),
            // Non-finite / negative available widths yield 1.
            (f32::NAN, 160.0, 8.0, 1),
            (f32::INFINITY, 160.0, 8.0, 1),
            (f32::NEG_INFINITY, 96.0, 8.0, 1),
            (-10.0, 160.0, 8.0, 1),
            // Zero-cell guard (and other degenerate cells / spacings).
            (1000.0, 0.0, 8.0, 1),
            (1000.0, -160.0, 8.0, 1),
            (1000.0, f32::NAN, 8.0, 1),
            (1000.0, f32::INFINITY, 8.0, 1),
            (1000.0, 160.0, f32::NAN, 1),
            (1000.0, 160.0, f32::INFINITY, 1),
            (1000.0, 160.0, -8.0, 1),
        ] {
            assert_eq!(
                grid_columns_for_width(available, cell, spacing),
                expected,
                "available {available} cell {cell} spacing {spacing}"
            );
        }
    }

    #[test]
    fn show_panel_headless_render_smoke_all_view_modes() {
        // Headless smoke (the `Context::default` + `ctx.run` pattern
        // used across this crate's panel tests): image items need no
        // duration probe, so rendering spawns no probe threads, and
        // with no input events no button is clicked. List and both
        // grid modes must render without panicking, return no
        // actions, and leave the mode + item order untouched.
        let mut pool = MediaPool::new();
        pool.add_path("/media/beach.png");
        pool.add_path("/media/city.png");
        pool.add_path("/media/cover.png");
        let ctx = egui::Context::default();
        for mode in [
            MediaPoolViewMode::List,
            MediaPoolViewMode::GridSmall,
            MediaPoolViewMode::GridLarge,
        ] {
            pool.set_view_mode(mode);
            let mut actions: Vec<MediaPoolAction> = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pick_files = || Vec::<PathBuf>::new();
                    actions = pool.show_panel(ui, &mut pick_files);
                });
            });
            assert!(actions.is_empty(), "no click may fire headless ({mode:?})");
            assert_eq!(pool.view_mode, mode);
            assert_eq!(pool.media_view_mode(), mode);
            assert_eq!(
                visible_item_names(&pool),
                vec!["beach.png", "city.png", "cover.png"],
                "view mode must not reorder items ({mode:?})"
            );
        }

        // Empty pool in a grid mode: the header (incl. the view
        // toggle site) still renders and nothing is probed/added.
        let mut empty = MediaPool::new();
        empty.set_view_mode(MediaPoolViewMode::GridLarge);
        let mut actions: Vec<MediaPoolAction> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut pick_files = || Vec::<PathBuf>::new();
                actions = empty.show_panel(ui, &mut pick_files);
            });
        });
        assert!(actions.is_empty());
        assert_eq!(empty.view_mode, MediaPoolViewMode::GridLarge);
        assert!(empty.is_empty());
    }

    #[test]
    fn show_panel_headless_render_smoke_with_thumb_texture_painted() {
        // T1975 painting smoke (same `Context::default` + `ctx.run`
        // pattern as the view-mode smoke above, and the preview T1828
        // texture-creation pattern: `ctx.load_texture` with
        // `egui::ColorImage::new([1, 1], egui::Color32::WHITE)` and
        // `egui::TextureOptions::LINEAR` on a headless context). The
        // seeded item exercises the `thumb: Some` painting branch in
        // list rows (`render_thumb_placeholder`) and in both grid
        // modes (`render_grid_thumb_box`); the second item stays
        // `thumb: None` (the `pooled_item`/`MediaItem::new` default,
        // and what every pooled item carries until the app follow-up
        // generation/upload pump fills the slot), covering the
        // no-texture branch in the same renders. Image items need no
        // probe, so rendering spawns no probe threads.
        let ctx = egui::Context::default();
        let thumb = ctx.load_texture(
            "t1975-thumb",
            egui::ColorImage::new([1, 1], egui::Color32::WHITE),
            egui::TextureOptions::LINEAR,
        );
        let thumb_id = thumb.id();

        let mut pool = MediaPool::new();
        pool.add_path("/media/beach.png");
        pool.add_path("/media/city.png");
        pool.items[0].thumb = Some(thumb);
        assert!(pool.items[1].thumb.is_none(), "second item stays thumb-less");

        for mode in [
            MediaPoolViewMode::List,
            MediaPoolViewMode::GridSmall,
            MediaPoolViewMode::GridLarge,
        ] {
            pool.set_view_mode(mode);
            let mut actions: Vec<MediaPoolAction> = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pick_files = || Vec::<PathBuf>::new();
                    actions = pool.show_panel(ui, &mut pick_files);
                });
            });
            assert!(actions.is_empty(), "no click may fire headless ({mode:?})");
            assert_eq!(pool.view_mode, mode);
            assert_eq!(
                pool.items[0].thumb.as_ref().map(|handle| handle.id()),
                Some(thumb_id),
                "painting must retain the seeded texture ({mode:?})"
            );
            assert!(
                pool.items[1].thumb.is_none(),
                "thumb-less item must stay thumb-less ({mode:?})"
            );
            assert_eq!(
                visible_item_names(&pool),
                vec!["beach.png", "city.png"],
                "view mode must not reorder items ({mode:?})"
            );
        }
    }

    #[test]
    fn pool_thumb_attach_clear_has_roundtrip_and_replace() {
        // T2038: `attach_thumb`/`clear_thumb`/`has_thumb` mirror the
        // `attach_peaks`/`clear_peaks` contract. Same headless
        // texture creation as the T1975 paint test above
        // (`ctx.load_texture` on a `Context::default`).
        let ctx = egui::Context::default();
        let load_thumb = |name: &str| {
            ctx.load_texture(
                name,
                egui::ColorImage::new([1, 1], egui::Color32::WHITE),
                egui::TextureOptions::LINEAR,
            )
        };

        let mut pool = MediaPool::new();
        let id = pool.add_path("/media/beach.png");
        let thumb_id_of = |pool: &MediaPool, id: MediaId| {
            pool.get(id)
                .and_then(|item| item.thumb.as_ref().map(|handle| handle.id()))
        };

        // No thumbnail yet: `has_thumb` is `false` (known and
        // unknown alike) and there is nothing to clear.
        assert!(!pool.has_thumb(&id));
        assert!(!pool.has_thumb(&MediaId(999)));
        assert!(!pool.clear_thumb(&id));
        assert!(!pool.clear_thumb(&MediaId(999)));

        // Unknown id: attach fails and stores nothing (no phantom
        // item, so nothing can resurrect on a later re-add).
        let unknown_thumb = load_thumb("t2038-thumb-unknown");
        let unknown_thumb_id = unknown_thumb.id();
        assert!(!pool.attach_thumb(&MediaId(999), unknown_thumb));
        assert!(!pool.has_thumb(&MediaId(999)));
        assert_eq!(pool.get(MediaId(999)), None);
        assert_ne!(thumb_id_of(&pool, id), Some(unknown_thumb_id));

        // Known id: attach succeeds and `has_thumb` sees it.
        let first = load_thumb("t2038-thumb-first");
        let first_id = first.id();
        assert!(pool.attach_thumb(&id, first));
        assert!(pool.has_thumb(&id));
        assert_eq!(thumb_id_of(&pool, id), Some(first_id));

        // Re-attaching replaces the previous handle (new texture id).
        let second = load_thumb("t2038-thumb-second");
        let second_id = second.id();
        assert_ne!(second_id, first_id);
        assert!(pool.attach_thumb(&id, second));
        assert!(pool.has_thumb(&id));
        assert_eq!(thumb_id_of(&pool, id), Some(second_id));

        // Clear roundtrip: `true` only when a thumbnail was present.
        assert!(pool.clear_thumb(&id));
        assert!(!pool.has_thumb(&id));
        assert_eq!(thumb_id_of(&pool, id), None);
        assert!(!pool.clear_thumb(&id));
        assert!(!pool.clear_thumb(&MediaId(999)));
    }

    #[test]
    fn attach_thumb_feeds_headless_paint_path() {
        // T2038/T1975: a thumbnail attached via `attach_thumb`
        // (instead of seeding `thumb` directly, as the T1975 paint
        // test above does) reaches the visible painting paths --
        // list rows (`render_thumb_placeholder`) and both grid modes
        // (`render_grid_thumb_box`) -- and is retained across renders,
        // while the thumb-less second item stays thumb-less. Same
        // `Context::default` + `ctx.run` headless pattern as T1975.
        let ctx = egui::Context::default();
        let thumb = ctx.load_texture(
            "t2038-thumb-painted",
            egui::ColorImage::new([1, 1], egui::Color32::WHITE),
            egui::TextureOptions::LINEAR,
        );
        let thumb_id = thumb.id();

        let mut pool = MediaPool::new();
        let first = pool.add_path("/media/beach.png");
        let second = pool.add_path("/media/city.png");
        assert!(pool.attach_thumb(&first, thumb));
        assert!(pool.has_thumb(&first));
        assert!(!pool.has_thumb(&second));

        for mode in [
            MediaPoolViewMode::List,
            MediaPoolViewMode::GridSmall,
            MediaPoolViewMode::GridLarge,
        ] {
            pool.set_view_mode(mode);
            let mut actions: Vec<MediaPoolAction> = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pick_files = || Vec::<PathBuf>::new();
                    actions = pool.show_panel(ui, &mut pick_files);
                });
            });
            assert!(actions.is_empty(), "no click may fire headless ({mode:?})");
            assert_eq!(pool.view_mode, mode);
            assert_eq!(
                pool.get(first)
                    .and_then(|item| item.thumb.as_ref().map(|handle| handle.id())),
                Some(thumb_id),
                "painting must retain the attached texture ({mode:?})"
            );
            assert!(pool.has_thumb(&first), "attached thumb stays ({mode:?})");
            assert!(
                !pool.has_thumb(&second),
                "thumb-less item must stay thumb-less ({mode:?})"
            );
            assert_eq!(
                visible_item_names(&pool),
                vec!["beach.png", "city.png"],
                "view mode must not reorder items ({mode:?})"
            );
        }
    }

    #[test]
    fn pool_get_by_path_and_index_by_path_exact_match() {
        // T2055: path-keyed counterparts to `get` (by id). Fixtures
        // are `pooled_item`s (`MediaItem::new(path)` verbatim, plus a
        // seeded duration), pushed directly as elsewhere in these
        // tests -- so their stored `path` is exactly the string
        // passed here.
        let empty = MediaPool::new();
        assert_eq!(empty.get_by_path(Path::new("/media/clip.mp4")), None);
        assert_eq!(empty.index_by_path(Path::new("/media/clip.mp4")), None);

        let mut pool = MediaPool::new();
        pool.items.push(pooled_item("/media/clip.mp4", Some(12.5)));
        pool.items.push(pooled_item("/media/song.mp3", Some(4.25)));
        pool.items.push(pooled_item("/media/photo.png", None));

        // Hits agree with the by-id lookup (`get`).
        let clip_id = media_id_for_path(Path::new("/media/clip.mp4"));
        let by_path = pool
            .get_by_path(Path::new("/media/clip.mp4"))
            .expect("clip.mp4 is pooled");
        assert_eq!(Some(by_path), pool.get(clip_id));
        assert_eq!(by_path.id, clip_id);
        assert_eq!(by_path.path, PathBuf::from("/media/clip.mp4"));
        assert_eq!(by_path.name, "clip.mp4");
        assert_eq!(by_path.duration_sec, Some(12.5));

        // Indices are in pool insertion order and point at the
        // same item `get_by_path` returns.
        assert_eq!(
            pool.index_by_path(Path::new("/media/clip.mp4")),
            Some(0)
        );
        assert_eq!(
            pool.index_by_path(Path::new("/media/song.mp3")),
            Some(1)
        );
        assert_eq!(
            pool.index_by_path(Path::new("/media/photo.png")),
            Some(2)
        );
        let song_index = pool
            .index_by_path(Path::new("/media/song.mp3"))
            .expect("song.mp3 is pooled");
        assert_eq!(
            &pool.items()[song_index],
            pool.get_by_path(Path::new("/media/song.mp3"))
                .expect("song.mp3 is pooled")
        );

        // Misses: absent paths, in either lookup.
        assert_eq!(pool.get_by_path(Path::new("/media/missing.mp4")), None);
        assert_eq!(pool.index_by_path(Path::new("/media/missing.mp4")), None);
        assert_eq!(pool.get_by_path(Path::new("/other/clip.mp4")), None);
        assert_eq!(pool.index_by_path(Path::new("/other/clip.mp4")), None);

        // Exact `Path` equality only: no normalization or trimming
        // is layered on top. A relative spelling of an absolute
        // stored path, and a path differing only by a trailing
        // space in the file name, both miss.
        assert_eq!(pool.get_by_path(Path::new("/media/clip.mp4 ")), None);
        assert_eq!(pool.index_by_path(Path::new("/media/clip.mp4 ")), None);
        assert_eq!(pool.get_by_path(Path::new("media/clip.mp4")), None);
        assert_eq!(pool.index_by_path(Path::new("media/clip.mp4")), None);
    }

    #[test]
    fn pool_get_by_path_returns_first_of_duplicate_paths() {
        // T2055: with duplicate stored paths (only reachable here
        // by direct pushes, since `add_path` dedupes by id) the
        // first item in pool order wins, in both lookups; the later
        // duplicate is untouched.
        let mut pool = MediaPool::new();
        pool.items.push(pooled_item("/media/clip.mp4", Some(1.0)));
        pool.items.push(pooled_item("/media/song.mp3", Some(4.25)));
        pool.items.push(pooled_item("/media/clip.mp4", Some(2.0)));

        let found = pool
            .get_by_path(Path::new("/media/clip.mp4"))
            .expect("clip.mp4 is pooled");
        assert_eq!(found.duration_sec, Some(1.0));
        assert_eq!(
            pool.index_by_path(Path::new("/media/clip.mp4")),
            Some(0)
        );
        assert_eq!(pool.items()[2].duration_sec, Some(2.0));
    }

    // -- panel bin filter + bins UI wiring (T1816) ----------------------

    #[test]
    fn bin_filter_defaults_to_all_and_setter_round_trips() {
        assert_eq!(MediaPoolBinFilter::default(), MediaPoolBinFilter::All);
        assert_eq!(MediaPoolBinFilter::All.bin_id(), None);
        let bin_filter = MediaPoolBinFilter::Bin("bin-1".to_string());
        assert_eq!(bin_filter.bin_id(), Some("bin-1"));
        assert_eq!(MediaPoolBinFilter::Unassigned.bin_id(), None);

        let mut pool = MediaPool::new();
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::All);
        assert_eq!(pool.media_bin_filter(), &MediaPoolBinFilter::All);
        assert_eq!(MediaPool::default().bin_filter, MediaPoolBinFilter::All);
        assert_eq!(MediaPool::default().new_bin_name, "");

        // Direct field write and the setter are the same state.
        pool.bin_filter = MediaPoolBinFilter::Bin("bin-1".to_string());
        assert_eq!(
            pool.media_bin_filter(),
            &MediaPoolBinFilter::Bin("bin-1".to_string())
        );
        pool.set_bin_filter(MediaPoolBinFilter::Unassigned);
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::Unassigned);
        pool.set_bin_filter(MediaPoolBinFilter::All);
        assert_eq!(pool.media_bin_filter(), &MediaPoolBinFilter::All);

        // `clear` drops every bin, so a `Bin(..)` filter resets to
        // `All`; `Unassigned` (and the draft name) survive it.
        pool.set_bin_filter(MediaPoolBinFilter::Bin("bin-1".to_string()));
        pool.new_bin_name = "Draft".to_string();
        pool.clear();
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::All);
        assert_eq!(pool.new_bin_name, "Draft");
        pool.set_bin_filter(MediaPoolBinFilter::Unassigned);
        pool.clear();
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::Unassigned);
    }

    #[test]
    fn visible_items_for_filter_maps_all_bin_and_unassigned() {
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.png");
        let b = pool.add_path("/media/b.png");
        pool.add_path("/media/c.png");
        let selects = pool.create_bin("Selects").expect("bin-1");
        let rejects = pool.create_bin("Rejects").expect("bin-2");
        assert!(pool.assign_to_bin(&a, Some(selects.as_str())));
        assert!(pool.assign_to_bin(&b, Some(selects.as_str())));

        let names = |pool: &MediaPool| -> Vec<String> {
            pool.visible_items_for_filter()
                .into_iter()
                .map(|item| item.name.clone())
                .collect()
        };

        // Default `All`: exactly the unfiltered visible set.
        assert_eq!(names(&pool), vec!["a.png", "b.png", "c.png"]);
        assert_eq!(
            names(&pool),
            bin_item_names(pool.visible_items()),
            "All must equal visible_items()"
        );

        // `Bin(id)`: only that bin's items, in visible order.
        pool.set_bin_filter(MediaPoolBinFilter::Bin(selects.clone()));
        assert_eq!(names(&pool), vec!["a.png", "b.png"]);
        pool.set_bin_filter(MediaPoolBinFilter::Bin(rejects.clone()));
        assert!(names(&pool).is_empty(), "an empty bin shows nothing");

        // `Unassigned`: the root view (`visible_items_in_bin(None)`).
        pool.set_bin_filter(MediaPoolBinFilter::Unassigned);
        assert_eq!(names(&pool), vec!["c.png"]);

        // Search composes through the filter (the mapping goes via
        // `visible_items_in_bin`, which applies query + sort first).
        pool.set_filter_query("a");
        pool.set_bin_filter(MediaPoolBinFilter::Bin(selects.clone()));
        assert_eq!(names(&pool), vec!["a.png"]);
        pool.set_bin_filter(MediaPoolBinFilter::Unassigned);
        assert!(names(&pool).is_empty(), "c.png does not match \"a\"");
        pool.set_filter_query("");

        // A `Bin(id)` naming no existing bin shows nothing (the
        // backend's unknown-bin rule; panel deletion via
        // `remove_bin` resets such a filter instead).
        pool.set_bin_filter(MediaPoolBinFilter::Bin("bin-999".to_string()));
        assert!(names(&pool).is_empty());

        // Filtering never reorders or removes pooled items.
        assert_eq!(pool.items().len(), 3);
        assert_eq!(pool.bin_of(&a), Some(selects.as_str()));
    }

    #[test]
    fn remove_bin_resets_filter_only_when_the_active_bin_is_deleted() {
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.png");
        let selects = pool.create_bin("Selects").expect("bin-1");
        let rejects = pool.create_bin("Rejects").expect("bin-2");
        assert!(pool.assign_to_bin(&a, Some(selects.as_str())));

        pool.set_bin_filter(MediaPoolBinFilter::Bin(selects.clone()));
        // Unknown id: `false`, filter and bins untouched.
        assert!(!pool.remove_bin("bin-999"));
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::Bin(selects.clone()));
        // Deleting a *different* bin leaves the active filter alone.
        assert!(pool.remove_bin(&rejects));
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::Bin(selects.clone()));
        assert_eq!(pool.bin_of(&a), Some(selects.as_str()));

        // Deleting the active bin resets the filter to `All` and
        // unassigns (does not delete) its items -- `delete_bin`'s
        // semantics plus the reset.
        assert!(pool.remove_bin(&selects));
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::All);
        assert_eq!(pool.bin_of(&a), None);
        assert!(pool.bins().is_empty());
        assert!(!pool.remove_bin(&selects));

        // `Unassigned` / `All` filters are never touched.
        let other = pool.create_bin("Other").expect("bin-3");
        pool.set_bin_filter(MediaPoolBinFilter::Unassigned);
        assert!(pool.remove_bin(&other));
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::Unassigned);
    }

    #[test]
    fn create_bin_from_new_bin_name_clears_only_on_success() {
        let mut pool = MediaPool::new();
        // Blank draft: rejected, draft kept, no id burned.
        pool.new_bin_name = "   ".to_string();
        assert_eq!(pool.create_bin_from_new_bin_name(), None);
        assert_eq!(pool.new_bin_name, "   ");
        assert!(pool.bins().is_empty());

        // Success: name stored trimmed (via `create_bin`), draft
        // cleared, and the current filter is *not* hijacked.
        pool.new_bin_name = "  Selects  ".to_string();
        assert_eq!(pool.create_bin_from_new_bin_name().as_deref(), Some("bin-1"));
        assert_eq!(pool.new_bin_name, "");
        assert_eq!(pool.bins()[0].name, "Selects");
        assert_eq!(pool.bin_filter, MediaPoolBinFilter::All);

        // Duplicate (case-insensitive): rejected, draft kept for
        // fixing, no id burned.
        pool.new_bin_name = "selects".to_string();
        assert_eq!(pool.create_bin_from_new_bin_name(), None);
        assert_eq!(pool.new_bin_name, "selects");
        assert_eq!(pool.bins().len(), 1);
    }

    #[test]
    fn show_panel_headless_render_smoke_with_bins_filter_unchanged() {
        // Headless smoke for the T1816 bins wiring (same
        // `Context::default` + `ctx.run` pattern as the view-mode
        // smoke above): image items need no probe, and with no
        // input events no clicked control may fire -- the bin
        // filter (incl. the per-item assignment combos in list
        // rows), the draft new-bin name, bins, and assignments
        // must all survive rendering untouched in every layout.
        let mut pool = MediaPool::new();
        let a = pool.add_path("/media/a.png");
        pool.add_path("/media/b.png");
        pool.add_path("/media/c.png");
        let selects = pool.create_bin("Selects").expect("bin-1");
        assert!(pool.assign_to_bin(&a, Some(selects.as_str())));
        pool.set_bin_filter(MediaPoolBinFilter::Bin(selects.clone()));
        pool.new_bin_name = "Draft".to_string();

        let ctx = egui::Context::default();
        for mode in [
            MediaPoolViewMode::List,
            MediaPoolViewMode::GridSmall,
            MediaPoolViewMode::GridLarge,
        ] {
            pool.set_view_mode(mode);
            let mut actions: Vec<MediaPoolAction> = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pick_files = || Vec::<PathBuf>::new();
                    actions = pool.show_panel(ui, &mut pick_files);
                });
            });
            assert!(actions.is_empty(), "no click may fire headless ({mode:?})");
            assert_eq!(
                pool.bin_filter,
                MediaPoolBinFilter::Bin(selects.clone()),
                "rendering must not change the bin filter ({mode:?})"
            );
            assert_eq!(pool.new_bin_name, "Draft");
            assert_eq!(pool.bins().len(), 1);
            assert_eq!(pool.bin_of(&a), Some(selects.as_str()));
            assert_eq!(
                bin_item_names(pool.visible_items_for_filter()),
                vec!["a.png"],
                "only the filtered bin is visible ({mode:?})"
            );
        }

        // Empty pool with a bin + active filter: the header bins
        // rows still render (above the empty-pool early return)
        // and nothing is created, deleted, or re-filtered.
        let mut empty = MediaPool::new();
        let bin = empty.create_bin("Selects").expect("bin-1");
        empty.set_bin_filter(MediaPoolBinFilter::Bin(bin));
        let mut actions: Vec<MediaPoolAction> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut pick_files = || Vec::<PathBuf>::new();
                actions = empty.show_panel(ui, &mut pick_files);
            });
        });
        assert!(actions.is_empty());
        assert_eq!(empty.bins().len(), 1);
        assert_eq!(empty.bin_filter, MediaPoolBinFilter::Bin("bin-1".to_string()));
    }

    // -- panel affordance text (T2231) ---------------------------------

    #[test]
    fn t2231_empty_state_guidance_names_import_and_drop_affordances() {
        let guidance = empty_pool_guidance();
        assert!(
            guidance.contains("No media imported yet"),
            "names the empty pool: {guidance}"
        );
        assert!(
            guidance.contains("Import media"),
            "names the Import media button: {guidance}"
        );
        assert!(
            guidance.contains("drop files here"),
            "names drag-and-drop import: {guidance}"
        );
        assert_eq!(filtered_empty_guidance(), "No media matches filter.");
    }

    #[test]
    fn t2231_add_to_timeline_hover_text_notes_probed_duration_or_5s_fallback() {
        // Unprobed: the app-side `add_pool_item` fallback (5s clip).
        let mut item = MediaItem::new("/media/clip.mp4");
        assert_eq!(
            add_to_timeline_hover_text(&item),
            "Add this file to the timeline at the end \
             (duration unknown — adds a 5s clip)"
        );
        // Probed: the probed duration is what gets appended, at the end.
        item.duration_sec = Some(12.5);
        assert_eq!(
            add_to_timeline_hover_text(&item),
            "Add this file to the timeline at the end (probed duration 12.50s)"
        );
        // Non-finite / non-positive durations take the same 5s
        // fallback in `add_pool_item` (`filter(|d| finite && > 0)`).
        for duration in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            item.duration_sec = Some(duration);
            assert!(
                add_to_timeline_hover_text(&item).contains("adds a 5s clip"),
                "duration {duration} must fall back to a 5s clip"
            );
        }
    }

    #[test]
    fn t2231_media_item_hover_text_is_name_then_full_path() {
        let item = MediaItem::new("/media/beach.png");
        assert_eq!(
            media_item_hover_text(&item),
            format!("{}\n{}", item.name, item.path.display())
        );
        assert!(media_item_hover_text(&item).contains("beach.png"));
    }

    #[test]
    fn t2231_new_bin_status_text_distinguishes_blank_duplicate_and_created() {
        assert_eq!(new_bin_status_text("   ", false), "Bin name required");
        assert_eq!(new_bin_status_text("", false), "Bin name required");
        assert_eq!(
            new_bin_status_text("Selects", false),
            "Bin \"Selects\" already exists"
        );
        assert_eq!(
            new_bin_status_text("  Selects  ", true),
            "Created bin \"Selects\""
        );
    }

    #[test]
    fn t2231_bin_status_defaults_empty_and_clear_resets_it() {
        let mut pool = MediaPool::new();
        assert_eq!(MediaPool::default().bin_status, "");
        assert_eq!(pool.bin_status, "");
        pool.bin_status = "Bin \"Selects\" already exists".to_string();
        pool.clear();
        assert_eq!(
            pool.bin_status, "",
            "clear drops the bins the status described"
        );
    }

    #[test]
    fn t2290_context_menu_actions_for_gates_reveal_only() {
        // Normal local items (any kind) get every entry: add mirrors
        // the always-rendered button, and the remove backend never
        // refuses -- not even for an item a timeline clip still uses
        // (clips copy path/name/duration at add time; see
        // `context_menu_actions_for` docs), so neither gates.
        for path in ["/media/beach.mp4", "/media/song.wav", "/media/cover.png"] {
            let item = MediaItem::new(path);
            assert_eq!(
                context_menu_actions_for(&item),
                MediaItemContextMenuActions {
                    add_to_timeline: true,
                    remove_from_pool: true,
                    reveal_in_explorer: true,
                },
                "all entries for {path}"
            );
        }
        // Reveal gates only on a plausible local file path: an empty
        // path and a URL-like path (T850/F1) cannot be revealed in a
        // file explorer, while add/remove stay available.
        let empty = MediaItem::new("");
        assert_eq!(
            context_menu_actions_for(&empty),
            MediaItemContextMenuActions {
                add_to_timeline: true,
                remove_from_pool: true,
                reveal_in_explorer: false,
            },
            "empty path: no reveal, add/remove remain"
        );
        let url_like = MediaItem::new("https://example.com/clip.mp4");
        assert_eq!(
            context_menu_actions_for(&url_like),
            MediaItemContextMenuActions {
                add_to_timeline: true,
                remove_from_pool: true,
                reveal_in_explorer: false,
            },
            "URL-like path: no reveal, add/remove remain"
        );
    }

    #[test]
    fn t2290_item_action_status_defaults_empty_and_clear_resets_it() {
        let mut pool = MediaPool::new();
        assert_eq!(MediaPool::default().item_action_status, "");
        assert_eq!(pool.item_action_status, "");
        pool.add_path("/media/beach.png");
        pool.item_action_status =
            "Removed \"beach.png\" from the pool".to_string();
        pool.clear();
        assert_eq!(
            pool.item_action_status, "",
            "clear drops the items the status described"
        );
    }

    #[test]
    fn t2290_show_panel_headless_context_menu_never_fires_without_input() {
        // T2290 smoke companion (the `Context::default` + `ctx.run`
        // pattern of `show_panel_headless_render_smoke_all_view_modes`):
        // with no input events the per-item context menus (list-mode
        // name label, grid-mode thumb box) never open, so they emit
        // no actions, remove/reveal nothing, spawn no reveal, and
        // leave the action status untouched in every view mode.
        let mut pool = MediaPool::new();
        pool.add_path("/media/beach.png");
        pool.add_path("/media/city.png");
        pool.add_path("/media/cover.png");
        let ctx = egui::Context::default();
        for mode in [
            MediaPoolViewMode::List,
            MediaPoolViewMode::GridSmall,
            MediaPoolViewMode::GridLarge,
        ] {
            pool.set_view_mode(mode);
            let mut actions: Vec<MediaPoolAction> = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pick_files = || Vec::<PathBuf>::new();
                    actions = pool.show_panel(ui, &mut pick_files);
                });
            });
            assert!(actions.is_empty(), "no menu click fires headless ({mode:?})");
            assert_eq!(
                pool.items.len(),
                3,
                "context menu removed nothing headless ({mode:?})"
            );
            assert_eq!(
                pool.item_action_status, "",
                "context menu set no status headless ({mode:?})"
            );
            assert_eq!(
                visible_item_names(&pool),
                vec!["beach.png", "city.png", "cover.png"],
                "context menu reordered nothing headless ({mode:?})"
            );
        }
    }

    // -- reveal a media file in the OS file explorer (T2017) -----------

    #[test]
    fn reveal_media_path_missing_file_errors_naming_path() {
        let dir = thumb_temp_dir("reveal-missing");
        let missing = dir.join("nope.mp4");
        assert!(!missing.exists(), "precondition: the path is missing");
        let error = reveal_media_path(&missing)
            .expect_err("a missing media file cannot be revealed");
        assert!(
            error.contains(&missing.display().to_string()),
            "the error names the path: {error}"
        );
        assert!(
            error.contains("file"),
            "the error states a file was expected: {error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reveal_media_path_directory_errors_expecting_file() {
        let dir = thumb_temp_dir("reveal-directory");
        // Named like a media file, but it is a directory: the media
        // reveal requires a regular file (unlike the render-cache
        // panel, whose reveal target is a directory).
        let directory = dir.join("folder.mp4");
        std::fs::create_dir_all(&directory).expect("create directory fixture");
        let error = reveal_media_path(&directory)
            .expect_err("a directory is not a media file to reveal");
        assert!(
            error.contains(&directory.display().to_string()),
            "the error names the path: {error}"
        );
        assert!(
            error.contains("expected a file"),
            "the error says a file was expected: {error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[test]
    fn reveal_media_path_existing_file_ok_in_test_build() {
        // The delegated spawn is `cfg(not(test))`-gated in
        // `render_cache_panel`, so this exercises the file guard
        // and builder without popping a real file manager.
        let dir = thumb_temp_dir("reveal-existing");
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"x").expect("write media fixture");
        assert_eq!(reveal_media_path(&file), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[test]
    fn reveal_command_shape_on_host_platform() {
        // Host-cfg shape only (T2017): non-empty program, and the
        // args carry the path — on Linux `xdg-open` cannot select a
        // file, so the arg is the file's parent directory instead
        // (matching `render_cache_panel::reveal_command`).
        let dir = thumb_temp_dir("reveal-command");
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"x").expect("write media fixture");
        let (program, args) = reveal_command(&file);
        assert!(!program.is_empty(), "program must be non-empty");
        assert!(!args.is_empty(), "args must be non-empty");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, vec![dir.display().to_string()]);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let path_string = file.display().to_string();
            assert!(
                args.iter().any(|arg| arg.contains(&path_string)),
                "args contain the path string: {args:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
