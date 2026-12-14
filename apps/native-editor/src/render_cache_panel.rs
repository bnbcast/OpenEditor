//! Render cache panel (native, T622): where cached render frames live,
//! how big they are, the size limit, and clearing them.
//!
//! Cache directory ([`render_cache_dir`]): `$OPENREEL_RENDER_CACHE_DIR`
//! verbatim when set and non-blank, otherwise
//! `%LOCALAPPDATA%/OpenEditor/render-cache` on Windows. Resolution is
//! manual from environment variables (no `dirs`-style dependency),
//! mirroring `settings::config_dir`; when `LOCALAPPDATA` is unset the
//! fallbacks are `$XDG_CACHE_HOME/OpenEditor/render-cache`
//! (absolute values only — a relative `XDG_CACHE_HOME` is ignored
//! per the XDG basedir spec and resolution falls through to the
//! next root), then `$HOME/.cache/OpenEditor/render-cache`, then
//! that same `.cache/...`
//! path relative to the working directory. The pure core is
//! [`resolve_render_cache_dir`] over already-read env values, so the
//! precedence rules are testable without mutating process environment.
//!
//! Size ([`dir_size_bytes`] / [`dir_stats`]): a pure recursive walk —
//! no threads, no caching, no writes. Symlinks are never followed:
//! every node is inspected with `symlink_metadata`, a symlinked file
//! contributes nothing, and a symlinked directory is not descended
//! into, so a link placed inside the cache can neither inflate the
//! reported size nor be traversed by a clear. Missing or unreadable
//! entries contribute zero, and byte totals saturate instead of
//! overflowing. Recursion depth follows directory nesting, which for
//! a render cache (`<project>/<frame>` files) is shallow.
//!
//! Extension breakdown ([`extension_breakdown`](crate::render_cache_panel::extension_breakdown) /
//! [`largest_extensions_label`]): the same walk grouped by lowercase
//! file extension (files with no extension group under `""`), with
//! saturating per-extension sums, sorted largest first.
//!
//! Cache entry stats ([`RenderCacheStats`] / [`cache_stats_for_dir`] /
//! [`cache_stats_label`]): top-level `.json` entry sidecars in a cache
//! directory, counting each sidecar and summing the lengths of the
//! payload files their `payload_path`s name (best-effort), formatted
//! against a caller-supplied limit with [`format_cache_bytes`]. The
//! panel caches this snapshot alongside the size snapshot (see
//! `RenderCachePanelState::entry_stats`) and paints it under the size
//! line via `entry_stats_label`.
//!
//! Clearing ([`clear_cache_contents`]): removes the *contents* of the
//! cache directory (files and subdirectories), keeping the directory
//! itself. The `dry_run` parameter is explicit by design: tests (and
//! any future "how much would this free?" preview) pass `dry_run =
//! true` and nothing is deleted — the returned [`ClearReport`] then
//! describes what a real clear would remove. The panel's Clear button
//! goes through [`RenderCachePanelState::clear`], which passes
//! `dry_run = false`. Refusals (returned as [`std::io::ErrorKind::InvalidInput`]):
//! an empty path, `.`, the filesystem root, a non-directory, and a
//! symlinked cache root (following it could delete a target folder
//! the user merely linked into place). Symlinked entries *inside*
//! the cache are unlinked themselves; their targets are never touched.
//! A missing cache directory clears to an all-zero report, so a fresh
//! install's Clear button is a harmless no-op. Residual (audit
//! §2/§5.3, documented, not fixed here): only the leaf root is
//! symlink-checked — a symlinked *parent* component (e.g.
//! `.cache/OpenEditor` -> elsewhere) is followed by the OS during
//! `read_dir`/removal/creation. A complete fix needs fd-relative
//! `O_NOFOLLOW` traversal per component, for which this crate has
//! no dependency; it is deferred because the default roots are
//! per-user (an attacker needs write access to the cache parent,
//! which per-user roots deny), so the residual is LOW.
//!
//! Size limit: the panel state carries `limit_bytes`, clamped to the
//! shared desktop range (512 MiB..=2 TiB, default 20 GiB — mirroring
//! `RENDER_CACHE_MIN_CAP_BYTES` / `RENDER_CACHE_DEFAULT_CAP_BYTES` /
//! `RENDER_CACHE_MAX_CAP_BYTES` in
//! `apps/desktop/src/shared/render-cache.ts` and the Tauri
//! `rendercache_set_cap` handling). Nothing here persists the limit:
//! persistence (e.g. alongside `crate::settings::Settings`) stays
//! with the integrator, exactly as the web panel delegates storage
//! to its backend. The panel edits and reports the value, flags
//! when the cached size exceeds it, and can evict the oldest files
//! to fit it: [`plan_eviction`] purely selects files (oldest mtime
//! first) without deleting anything, [`execute_eviction`] deletes
//! only those planned regular files, and
//! [`RenderCachePanelState::plan_and_maybe_evict`] wires the two
//! together for the panel's Evict button.
//!
//! Settings sync (T2007): [`sync_from_settings`] copies the
//! persisted settings values (`render_cache_dir` /
//! `render_cache_max_bytes` / `render_cache_enabled` in
//! `crate::settings::Settings`, passed here as plain values so
//! this module gains no `Settings` dependency) into the panel
//! state, and [`settings_values_for_sync`] reads the state back
//! in the same shape for the reverse write. A `None`/blank
//! directory resolves to [`render_cache_dir`] (the same default
//! resolution the settings field's `None` means — there is no
//! `default_cache_dir` helper in this file; `render_cache_dir`
//! is the helper `with_default_dir` uses), the limit goes
//! through [`clamp_limit_bytes`], and `enabled` is stored
//! verbatim. App twin-sync follow-up (integrator, `app.rs`):
//! call `sync_from_settings` when settings load and whenever
//! the settings window changes those fields, and write panel
//! edits back via `settings_values_for_sync` through the
//! `Settings` setters; honoring `enabled == false` (skip cache
//! use/eviction) at the app sites is likewise the integrator's.
//!
//! Keyed entries (v2, migration 3.10.10 partial): before this
//! section existed the file had no per-entry key, lookup, or store —
//! invalidation was only the blunt clear/evict above. The v2 core
//! ([`RenderCacheEntry`], [`render_cache_key_v2`],
//! [`lookup_render_cache_entry_with_key`] /
//! [`store_render_cache_entry_with_key`]) keys a cached preview
//! render on a hash of its source [`crate::waveform::PeaksCacheKey`]
//! (via `waveform::cache_key_for`: path + mtime nanoseconds + length),
//! the [`crate::effects::effects_fingerprint`] of its effects, the
//! render dimensions, and the exact `time_sec` bits. All key fields
//! on the entry are `#[serde(default)]` options, so a legacy entry
//! written before keying (JSON with no key fields) still parses —
//! and is then a *miss*, never an error, because lookup requires an
//! exact key match. A stale (mismatched or legacy) entry is left on
//! disk by lookup (read-only) and stays evictable through the
//! existing oldest-first [`plan_eviction`] / clear paths; stores
//! stamp the current key, and refuse to write (rather than write
//! unkeyed) when the source cannot be keyed.
//!
//! Frame payloads (v2): [`store_preview_frame`] /
//! [`load_preview_frame`] are the payload half of the keyed entries
//! above — they write/read the raw RGBA bytes
//! `RenderCacheEntry::payload_path` points at, stamping/checking the
//! entry via [`store_render_cache_entry_with_key`] /
//! [`lookup_render_cache_entry_with_key`] (callers pass `time_sec:
//! f64`; the v2 key uses `time_sec.to_bits()`). Payloads land via a
//! temp sibling + rename (the waveform v2 atomic-write style) before
//! the entry is stamped, so a reader never sees a half-written frame
//! and a load miss (stale source/effects, legacy entry, wrong-length
//! payload) is `None`, never wrong bytes. Conventional locations:
//! [`preview_frame_cache_path`] names an entry by its `key_v2` hex
//! under a cache directory, [`preview_frame_payload_path`] is its
//! `.frame` sibling — but the `payload_path` stored *in* the entry
//! is authoritative on load.
//!
//! Showing the cache in the file explorer
//! ([`reveal_in_file_explorer`]): reveals/selects the cache directory
//! with the OS file manager — Windows `explorer /select,<path>`,
//! macOS `open -R <path>`, Linux `xdg-open` of the directory (or of a
//! file's parent, since `xdg-open` cannot select a file); any other
//! platform is an `"unsupported platform"` error. The command is
//! built without spawning by [`reveal_command`] (so tests can assert
//! its per-platform shape without launching a file manager), a
//! missing path is rejected before any command is built, and the
//! reveal only spawns — never waits — because `explorer /select`
//! exits with code 1 even on success.
//!
//! Wire-up (embed in any settings surface):
//!
//! ```ignore
//! // let mut cache_state = render_cache_panel::RenderCachePanelState::with_default_dir();
//! render_cache_panel::render_cache_panel(ui, &mut cache_state);
//! ```

use std::path::{Path, PathBuf};

use egui::{Color32, DragValue, RichText, Ui};
use serde::{Deserialize, Serialize};

/// Environment variable naming the render-cache directory directly
/// (used verbatim — no `OpenEditor/render-cache` suffix is appended).
pub const RENDER_CACHE_DIR_ENV: &str = "OPENREEL_RENDER_CACHE_DIR";

/// Windows per-user local-data variable used by the default path:
/// `%LOCALAPPDATA%/OpenEditor/render-cache`.
pub const LOCAL_APP_DATA_ENV: &str = "LOCALAPPDATA";

/// Per-app directory appended to `%LOCALAPPDATA%` / `$XDG_CACHE_HOME`.
pub const APP_DIR_NAME: &str = "OpenEditor";

/// Cache subdirectory inside [`APP_DIR_NAME`].
pub const CACHE_DIR_NAME: &str = "render-cache";

/// Bytes in one gibibyte, the unit of the panel's limit field.
pub const GIB_BYTES: u64 = 1024 * 1024 * 1024;

/// Smallest accepted size limit (512 MiB; mirrors
/// `RENDER_CACHE_MIN_CAP_BYTES` in the shared desktop settings).
pub const MIN_LIMIT_BYTES: u64 = 512 * 1024 * 1024;

/// Size limit of a fresh [`RenderCachePanelState`] (20 GiB; mirrors
/// `RENDER_CACHE_DEFAULT_CAP_BYTES`).
pub const DEFAULT_LIMIT_BYTES: u64 = 20 * GIB_BYTES;

/// Largest accepted size limit (2 TiB; mirrors
/// `RENDER_CACHE_MAX_CAP_BYTES`).
pub const MAX_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024 * 1024;

/// Alias of [`MIN_LIMIT_BYTES`] under the shared settings' name.
pub const MIN_CAP_BYTES: u64 = MIN_LIMIT_BYTES;

/// Alias of [`DEFAULT_LIMIT_BYTES`] under the shared settings' name.
pub const DEFAULT_CAP_BYTES: u64 = DEFAULT_LIMIT_BYTES;

/// Alias of [`MAX_LIMIT_BYTES`] under the shared settings' name.
pub const MAX_CAP_BYTES: u64 = MAX_LIMIT_BYTES;

// ---------------------------------------------------------------------------
// Cache directory resolution
// ---------------------------------------------------------------------------

/// The render-cache directory: [`resolve_render_cache_dir`] over the
/// current process environment (`$OPENREEL_RENDER_CACHE_DIR`, then
/// `%LOCALAPPDATA%`, then `$XDG_CACHE_HOME`, then `$HOME`).
pub fn render_cache_dir() -> PathBuf {
    resolve_render_cache_dir(
        std::env::var(RENDER_CACHE_DIR_ENV).ok().as_deref(),
        std::env::var(LOCAL_APP_DATA_ENV).ok().as_deref(),
        std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Alias of [`render_cache_dir`] for callers that prefer the short name.
pub fn cache_dir() -> PathBuf {
    render_cache_dir()
}

/// Display label for the default render-cache directory (T2131):
/// exactly `render_cache_dir().display().to_string()` — the same
/// resolution [`sync_from_settings`] and
/// [`RenderCachePanelState::with_default_dir`] fall back to when no
/// directory is configured (this file has no separate
/// `default_cache_dir` helper; [`render_cache_dir`] is that helper).
pub fn default_cache_dir_label() -> String {
    render_cache_dir().display().to_string()
}

/// Whether `dir` is the default render-cache directory (T2131):
/// exact `Path` equality with [`render_cache_dir`] (compared as
/// `dir == render_cache_dir().as_path()`), re-resolved on every
/// call. No filesystem canonicalization or symlink resolution is
/// performed, so a differently-spelled alias of the same location
/// is not reported as the default unless its path components
/// compare equal.
pub fn cache_dir_is_default(dir: &Path) -> bool {
    dir == render_cache_dir().as_path()
}

/// Pure core of [`render_cache_dir`] over already-read env values
/// (empty or whitespace-only values count as unset), in precedence
/// order:
///
/// 1. `override_dir` (`$OPENREEL_RENDER_CACHE_DIR`) verbatim,
/// 2. `<local_appdata>/OpenEditor/render-cache` (`%LOCALAPPDATA%`),
/// 3. `<xdg_cache_home>/OpenEditor/render-cache` — absolute values
///    only: a relative `xdg_cache_home` is ignored (per the XDG
///    basedir spec) and resolution falls through to the next root
///    instead of silently anchoring to the working directory,
/// 4. `<home>/.cache/OpenEditor/render-cache`,
/// 5. `.cache/OpenEditor/render-cache` relative to the working directory.
pub fn resolve_render_cache_dir(
    override_dir: Option<&str>,
    local_app_data: Option<&str>,
    xdg_cache_home: Option<&str>,
    home_dir: Option<&str>,
) -> PathBuf {
    let clean = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = clean(override_dir) {
        return dir;
    }
    if let Some(dir) = clean(local_app_data) {
        return dir.join(APP_DIR_NAME).join(CACHE_DIR_NAME);
    }
    // Absolute-only XDG (audit §5.2): a relative `XDG_CACHE_HOME`
    // must be ignored, not CWD-anchored. `has_root()` alongside
    // `is_absolute()` keeps Windows rooted literals ("/xdg", as the
    // existing tests use) counting as absolute; on unix the two
    // coincide. Plain relative values have neither and fall through.
    if let Some(dir) = clean(xdg_cache_home).filter(|dir| dir.is_absolute() || dir.has_root()) {
        return dir.join(APP_DIR_NAME).join(CACHE_DIR_NAME);
    }
    if let Some(dir) = clean(home_dir) {
        return dir.join(".cache").join(APP_DIR_NAME).join(CACHE_DIR_NAME);
    }
    PathBuf::from(".cache")
        .join(APP_DIR_NAME)
        .join(CACHE_DIR_NAME)
}

/// Create `path` and any missing parents, owner-only on unix:
/// the creation helper for whoever legitimately creates the cache
/// directory in the future (audit §1/§5.1).
///
/// Unix: `DirBuilderExt::mode(0o700)` with a recursive builder —
/// the mode is applied at `mkdir` time to every directory this
/// call creates (leaf and newly-created parents alike; a
/// recursive `DirBuilder` reuses itself for parents), subject to
/// umask (`0o700 & ~umask` stays `0o700` under umask 022/077).
/// Pre-existing directories are left untouched (never chmodded,
/// so e.g. `$HOME/.cache` or `$XDG_CACHE_HOME` itself is not
/// tightened), and an already-existing directory is `Ok`
/// (idempotent, like `create_dir_all`). Non-unix: plain
/// `std::fs::create_dir_all` — on Windows the directory inherits
/// the per-user ACL from `%LOCALAPPDATA%`.
///
/// Deliberately **not** wired into any existing path: there is
/// currently no production creation site in this module
/// ([`resolve_render_cache_dir`] is pure path computation and
/// [`clear_cache_contents`] must not create — a missing directory
/// clears to an all-zero report, pinned by test). This helper is
/// exposed `pub` for the future writer/integrator creation site
/// to call instead of a bare `create_dir_all` (which would yield
/// `0777 & ~umask`, typically 0755). It does not check parent
/// components for symlinks (see the module docs' residual note);
/// creation traverses whatever parents are in place.
pub fn ensure_cache_dir_mode_0700(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        // mode is applied at mkdir time to every directory this
        // call creates (the recursive builder reuses itself for
        // parents) — no chmod-after window; pre-existing parents
        // are left untouched.
        return std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path);
    }
    #[cfg(not(unix))]
    {
        return std::fs::create_dir_all(path);
    }
}

// ---------------------------------------------------------------------------
// Directory size (pure, recursive, symlink-guarded)
// ---------------------------------------------------------------------------

/// Total size of a cache directory tree: regular-file bytes and count,
/// from the recursive walk in [`dir_stats`]. A missing path, a symlink
/// (file or directory, at the root or below it), or an unreadable
/// entry contributes zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    /// Sum of regular-file lengths, saturating at `u64::MAX`.
    pub bytes: u64,
    /// Number of regular files counted (symlinks excluded).
    pub files: u64,
}

impl CacheStats {
    /// [`CacheStats::bytes`] under the stats-shape name.
    pub fn total_bytes(&self) -> u64 {
        self.bytes
    }

    /// [`CacheStats::files`] under the stats-shape name.
    pub fn file_count(&self) -> u64 {
        self.files
    }
}

/// Recursive size/file-count walk of `dir` (see the module docs for
/// the symlink guard). `dir` itself may be a regular file, in which
/// case its own length and a count of one are reported.
pub fn dir_stats(dir: &Path) -> CacheStats {
    let mut stats = CacheStats::default();
    collect_stats(dir, &mut stats);
    stats
}

/// Alias of [`dir_stats`] named for the cache use case.
pub fn cache_stats(dir: &Path) -> CacheStats {
    dir_stats(dir)
}

/// Total regular-file bytes under `dir` (see [`dir_stats`]).
pub fn dir_size_bytes(dir: &Path) -> u64 {
    dir_stats(dir).bytes
}

/// Alias of [`dir_size_bytes`].
pub fn directory_size_bytes(dir: &Path) -> u64 {
    dir_size_bytes(dir)
}

fn collect_stats(path: &Path, stats: &mut CacheStats) {
    // symlink_metadata never follows the final component, so a link —
    // including the root itself — yields its own file type here and
    // is skipped below without touching its target.
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return;
    }
    if file_type.is_file() {
        stats.bytes = stats.bytes.saturating_add(metadata.len());
        stats.files = stats.files.saturating_add(1);
        return;
    }
    if file_type.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        // Erroneous entries (and entries that vanish mid-walk) are
        // skipped, matching the Tauri walk_stats behavior.
        for entry in entries.flatten() {
            collect_stats(&entry.path(), stats);
        }
    }
    // Anything else (sockets, devices, fifos) contributes nothing.
}

/// Human-readable byte size for the panel's size label: exact bytes
/// below 1 KiB (`"512 B"`), otherwise one decimal in the largest
/// binary unit that keeps the value >= 1 (`"1.5 KiB"`, `"20.0 GiB"`),
/// capping at PiB for absurd totals.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Human-readable byte size for the cache-entry stats label
/// ([`cache_stats_label`]): the trimmed sibling of [`format_bytes`].
///
/// Delegates to [`format_bytes`] (exact bytes below 1 KiB; otherwise
/// one decimal in the largest 1024-based binary unit keeping the
/// value >= 1 — `B`/`KiB`/`MiB`/`GiB`/`TiB`, capping at `PiB` exactly
/// as `format_bytes` does) and trims a trailing `.0`, so whole units
/// read `"1 KiB"` / `"20 GiB"` while fractions keep their decimal
/// (`"1.5 KiB"`).
pub fn format_cache_bytes(bytes: u64) -> String {
    let text = format_bytes(bytes);
    if let Some((number, unit)) = text.rsplit_once(' ') {
        if let Some(trimmed) = number.strip_suffix(".0") {
            return format!("{trimmed} {unit}");
        }
    }
    text
}

// ---------------------------------------------------------------------------
// Cache entry stats (entry count / payload total against a limit)
// ---------------------------------------------------------------------------

/// Entry-level cache totals for one cache directory, as scanned by
/// [`cache_stats_for_dir`] and rendered by [`cache_stats_label`]:
/// how many entries the cache holds, how much payload they account
/// for, and the limit the total is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderCacheStats {
    /// Number of top-level `.json` entry sidecars found in the cache
    /// directory (see [`cache_stats_for_dir`] for exactly what
    /// counts, including sidecars whose payload is missing or whose
    /// JSON does not parse).
    pub entry_count: usize,
    /// Sum of the payload lengths named by the entries'
    /// `payload_path`s, saturating at `u64::MAX`. Payload bytes only:
    /// the `.json` sidecars themselves are not counted (contrast
    /// [`dir_stats`], which totals every regular file in the tree).
    pub total_bytes: u64,
    /// Size limit in bytes the total is measured against, passed
    /// through verbatim from [`cache_stats_for_dir`]'s argument —
    /// never clamped here (the panel state's
    /// [`RenderCachePanelState::set_limit_bytes`] is the clamping
    /// site).
    pub limit_bytes: u64,
}

/// Scan `dir`'s cache entries and total them against `limit_bytes`
/// (stored verbatim in [`RenderCacheStats::limit_bytes`]).
///
/// Best-effort and read-only, mirroring
/// [`lookup_render_cache_entry_with_key`]'s tolerance: it never
/// errors and never writes.
///
/// Counting: top-level entries only (no recursion —
/// [`preview_frame_cache_path`] names entries directly under the
/// cache directory), filtered to the lowercase `.json` extension
/// ([`PREVIEW_FRAME_ENTRY_EXTENSION`], the entry sidecars). Every
/// such file increments [`RenderCacheStats::entry_count`], whether
/// or not it then parses or its payload still exists.
///
/// Sizing: each counted sidecar that parses as a [`RenderCacheEntry`]
/// contributes the length of the payload its `payload_path` names —
/// read verbatim first (the stored path is authoritative, as in
/// [`load_preview_frame`]), with a relative `payload_path` also
/// tried against `dir` when the verbatim lookup fails. Unparseable
/// entries and missing/unreadable payloads contribute zero bytes
/// (the entry still counts). The byte total saturates at
/// `u64::MAX`.
///
/// A missing (or otherwise unreadable / non-directory) `dir` scans
/// as all zeros: `entry_count == 0`, `total_bytes == 0`, and
/// `limit_bytes` exactly as passed.
pub fn cache_stats_for_dir(dir: &Path, limit_bytes: u64) -> RenderCacheStats {
    let mut stats = RenderCacheStats {
        entry_count: 0,
        total_bytes: 0,
        limit_bytes,
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return stats;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some(PREVIEW_FRAME_ENTRY_EXTENSION) {
            continue;
        }
        stats.entry_count = stats.entry_count.saturating_add(1);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<RenderCacheEntry>(&text) else {
            continue;
        };
        // The stored payload_path is authoritative (verbatim first,
        // as in load_preview_frame); a bare relative name is also
        // tried against dir as a fallback.
        let metadata = std::fs::metadata(&entry.payload_path)
            .or_else(|_| std::fs::metadata(dir.join(&entry.payload_path)));
        if let Ok(metadata) = metadata {
            stats.total_bytes = stats.total_bytes.saturating_add(metadata.len());
        }
    }
    stats
}

/// Stats-label text for [`RenderCacheStats`], exactly
/// `"{count} entries · {size} of {limit}"` — e.g.
/// `"2 entries · 1.5 KiB of 20 GiB"`. Both sizes go through
/// [`format_cache_bytes`]; the separator is a space, a middle dot
/// (`·`), and a space. The noun is always the literal `entries`
/// (even for `0` or `1`): the template is fixed, not pluralized.
pub fn cache_stats_label(stats: &RenderCacheStats) -> String {
    format!(
        "{} entries · {} of {}",
        stats.entry_count,
        format_cache_bytes(stats.total_bytes),
        format_cache_bytes(stats.limit_bytes)
    )
}

// ---------------------------------------------------------------------------
// Extension breakdown (pure, recursive, symlink-guarded)
// ---------------------------------------------------------------------------

/// Regular-file bytes and count for one file extension in a cache
/// tree, as grouped by [`extension_breakdown`](crate::render_cache_panel::extension_breakdown).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtensionStats {
    /// Lowercase extension without the dot (e.g. `"mp4"`); `""` for
    /// files with no extension.
    pub extension: String,
    /// Sum of regular-file lengths with this extension, saturating
    /// at `u64::MAX` (mirroring [`CacheStats::bytes`]).
    pub bytes: u64,
    /// Number of regular files with this extension (symlinks
    /// excluded), saturating at `u64::MAX`.
    pub files: u64,
}

/// Per-extension breakdown of `dir`: a recursive walk mirroring
/// [`collect_stats`]' symlink policy exactly — every node is
/// inspected with `symlink_metadata`, a symlinked file contributes
/// nothing (0 / skipped), a symlinked directory (including a
/// symlinked `dir` itself) is not descended into, and missing or
/// unreadable entries contribute nothing, so a missing `dir` yields
/// an empty vec. A regular file as `dir` itself reports its own
/// single-file group, as in [`dir_stats`].
///
/// Files are grouped by lowercase extension ([`Path::extension`],
/// so `clip.MP4` and `clip.mp4` share a group); files with no
/// extension group under `""`. Byte and file sums saturate instead
/// of overflowing, mirroring `dir_stats` style. The result is
/// sorted by bytes descending, then extension ascending as the
/// tiebreak.
pub fn extension_breakdown(dir: &Path) -> Vec<ExtensionStats> {
    let mut by_extension: std::collections::HashMap<String, ExtensionStats> =
        std::collections::HashMap::new();
    collect_extension_stats(dir, &mut by_extension);
    let mut stats: Vec<ExtensionStats> = by_extension.into_values().collect();
    stats.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.extension.cmp(&b.extension))
    });
    stats
}

/// Recursive breakdown walk mirroring [`collect_stats`]: every node
/// is inspected with `symlink_metadata`, symlinks (file or
/// directory, root included) are skipped without touching their
/// targets, regular files are grouped by lowercase extension with
/// saturating sums, and missing/unreadable entries contribute
/// nothing.
fn collect_extension_stats(
    path: &Path,
    by_extension: &mut std::collections::HashMap<String, ExtensionStats>,
) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return;
    }
    if file_type.is_file() {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match by_extension.get_mut(&extension) {
            Some(group) => {
                group.bytes = group.bytes.saturating_add(metadata.len());
                group.files = group.files.saturating_add(1);
            }
            None => {
                let key = extension.clone();
                by_extension.insert(
                    key,
                    ExtensionStats {
                        extension,
                        bytes: metadata.len(),
                        files: 1,
                    },
                );
            }
        }
        return;
    }
    if file_type.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        // Erroneous entries (and entries that vanish mid-walk) are
        // skipped, matching `collect_stats`.
        for entry in entries.flatten() {
            collect_extension_stats(&entry.path(), by_extension);
        }
    }
    // Anything else (sockets, devices, fifos) contributes nothing.
}

/// Label for the largest entries of an [`extension_breakdown`](crate::render_cache_panel::extension_breakdown):
/// one line per extension, e.g. `"mp4: 1.2 GiB (34)"`, joined by
/// newlines. Takes the first `max_rows` entries in slice order
/// (the breakdown's bytes-descending order — this fn does not
/// re-sort), so `max_rows == 0` (or an empty slice) yields `""`.
/// The no-extension group (`""`) is labelled `(no extension)`.
pub fn largest_extensions_label(stats: &[ExtensionStats], max_rows: usize) -> String {
    if max_rows == 0 {
        return String::new();
    }
    stats
        .iter()
        .take(max_rows)
        .map(|stat| {
            let name = if stat.extension.is_empty() {
                "(no extension)"
            } else {
                stat.extension.as_str()
            };
            format!(
                "{name}: {} ({})",
                format_bytes(stat.bytes),
                stat.files
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Size limit
// ---------------------------------------------------------------------------

/// Clamp a candidate size limit to the shared desktop range
/// [`MIN_LIMIT_BYTES`]..=[`MAX_LIMIT_BYTES`].
pub fn clamp_limit_bytes(bytes: u64) -> u64 {
    bytes.clamp(MIN_LIMIT_BYTES, MAX_LIMIT_BYTES)
}

// ---------------------------------------------------------------------------
// Clearing
// ---------------------------------------------------------------------------

/// What a clear removed — or, with `dry_run`, would remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearReport {
    /// Regular-file bytes under the cache before clearing
    /// (symlink-guarded, as in [`dir_stats`]).
    pub bytes: u64,
    /// Regular files counted under the cache before clearing.
    pub files: u64,
    /// Top-level entries actually removed; always `0` for a dry run.
    pub entries_removed: usize,
    /// Whether this report describes a preview (`dry_run = true`)
    /// rather than a deletion that happened.
    pub dry_run: bool,
}

/// Remove the contents of `dir` (keeping `dir` itself), or — with
/// `dry_run = true` — only report what that would remove.
///
/// A missing `dir` is an all-zero `Ok` report. Refused targets
/// (empty path, `.`, filesystem root, non-directory, symlinked root)
/// return [`std::io::ErrorKind::InvalidInput`] before anything is
/// touched, in both modes. During a real clear, entries are removed
/// best-effort: the first failure is remembered and returned after
/// the remaining entries are attempted, so one locked file does not
/// strand the rest of the cache.
pub fn clear_cache_contents(dir: &Path, dry_run: bool) -> std::io::Result<ClearReport> {
    if let Some(reason) = refused_clear_reason(dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing to clear render cache at {}: {reason}", dir.display()),
        ));
    }
    match std::fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "refusing to clear render cache at {}: symlinked cache root",
                    dir.display()
                ),
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "refusing to clear render cache at {}: not a directory",
                    dir.display()
                ),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ClearReport {
                bytes: 0,
                files: 0,
                entries_removed: 0,
                dry_run,
            });
        }
        Err(error) => return Err(error),
    }

    let before = dir_stats(dir);
    let mut report = ClearReport {
        bytes: before.bytes,
        files: before.files,
        entries_removed: 0,
        dry_run,
    };
    if dry_run {
        return Ok(report);
    }

    let mut first_error: Option<std::io::Error> = None;
    for entry in std::fs::read_dir(dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                continue;
            }
        };
        let path = entry.path();
        let removed = entry
            .file_type()
            .and_then(|file_type| remove_entry(&path, file_type));
        match removed {
            Ok(()) => report.entries_removed += 1,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(report),
    }
}

/// Alias of [`clear_cache_contents`] named for the cache use case.
pub fn clear_render_cache_contents(dir: &Path, dry_run: bool) -> std::io::Result<ClearReport> {
    clear_cache_contents(dir, dry_run)
}

/// Lexical guard rejecting clear targets that must never be emptied:
/// an empty path, the working directory itself, or a filesystem root
/// (`/` or `C:\`, recognizable by having no parent).
fn refused_clear_reason(dir: &Path) -> Option<&'static str> {
    if dir.as_os_str().is_empty() {
        return Some("empty path");
    }
    if dir == Path::new(".") {
        return Some("current directory");
    }
    if dir.parent().is_none() {
        return Some("filesystem root");
    }
    None
}

/// Remove one cache entry without ever following it: a symlink is
/// unlinked itself (its target is left untouched), a real directory
/// is removed recursively, anything else as a plain file.
fn remove_entry(path: &Path, file_type: std::fs::FileType) -> std::io::Result<()> {
    if file_type.is_symlink() {
        // Windows wants RemoveDirectory for links to directories and
        // DeleteFile for links to files; try the file form first,
        // then the directory form, and keep the first error if both fail.
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(first_error) => match std::fs::remove_dir(path) {
                Ok(()) => Ok(()),
                Err(_) => Err(first_error),
            },
        }
    } else if file_type.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

// ---------------------------------------------------------------------------
// Eviction planning and execution
// ---------------------------------------------------------------------------

/// Files [`plan_eviction`] selected for deletion to bring a cache
/// directory within its size limit. Planning never deletes or writes
/// anything; [`execute_eviction`] acts on a plan.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CacheEvictionPlan {
    /// Regular files to delete, oldest first (see [`plan_eviction`]
    /// for the exact ordering). Empty when the cache already fits.
    pub paths_to_delete: Vec<PathBuf>,
    /// Bytes the selected files occupied when the plan was made:
    /// the current total minus [`projected_bytes_after`](Self::projected_bytes_after),
    /// saturating.
    pub bytes_to_free: u64,
    /// Total regular-file bytes that would remain under the limit if
    /// every selected file were deleted. Equals the current total
    /// when nothing is selected (including for a missing directory,
    /// where it is `0`).
    pub projected_bytes_after: u64,
    /// Whether the current total exceeded the limit when the plan
    /// was made. `false` for an under-limit (empty) plan.
    pub over_limit: bool,
}

/// Outcome of [`execute_eviction`]: what it removed — or, with
/// `dry_run`, would remove — and how many planned paths it could
/// not remove.
///
/// This is deliberately a distinct type from [`ClearReport`]:
/// a clear report's `bytes`/`files` describe the whole tree before
/// clearing and it carries no error count, whereas an eviction
/// report counts only the planned files it actually removed and
/// how many planned paths failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvictionReport {
    /// Bytes of the planned regular files removed (or, for a dry
    /// run, that executing the plan now would remove), measured by
    /// statting each planned file. In the usual plan-then-execute
    /// flow with no intervening change this equals
    /// [`CacheEvictionPlan::bytes_to_free`] for a fully successful
    /// run (or a dry run).
    pub bytes: u64,
    /// Planned regular files actually removed (or, for a dry run,
    /// removable right now).
    pub files: usize,
    /// Planned paths that could not be removed: missing, no longer
    /// a regular file (a directory or symlink swapped in after
    /// planning is never deleted), unreadable, or failed to remove.
    /// Best-effort: execution continues past each failure, and the
    /// report is returned `Ok` so callers can see this count.
    pub errors: usize,
    /// Whether this report describes a preview (`dry_run = true`)
    /// rather than deletions that happened.
    pub dry_run: bool,
}

/// One regular file found by the eviction walk: its path, size, and
/// modification time split into seconds/subsecond nanoseconds since
/// the Unix epoch (pre-epoch or unreadable times collapse to
/// `(0, 0)`, i.e. oldest, so they are evicted first).
#[derive(Debug)]
struct EvictionCandidate {
    path: PathBuf,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

/// Plan evicting `dir`'s oldest regular files until the remaining
/// total fits within `limit_bytes`. Pure: walks the tree (reading
/// sizes and mtimes) and deletes nothing.
///
/// The walk mirrors [`dir_stats`]'s symlink policy exactly:
/// inspected with `symlink_metadata`, symlinked files contribute
/// nothing and are never selected, symlinked directories (including
/// a symlinked `dir` itself) are not descended into, and missing or
/// unreadable entries contribute zero — so a missing `dir` yields
/// an empty, zero plan.
///
/// If the total is `<= limit_bytes` the plan is empty
/// (`bytes_to_free == 0`, `projected_bytes_after == total`,
/// `over_limit == false`). Otherwise candidates are ordered
/// oldest-first deterministically — mtime ascending, then size
/// descending, then path ascending — and accumulated in that order
/// until the projected remaining bytes are `<= limit_bytes`.
/// `limit_bytes` is used verbatim (no clamping; the panel state's
/// clamp lives in [`RenderCachePanelState::set_limit_bytes`]).
///
/// `now_unix` (seconds since the Unix epoch, as supplied by the
/// caller) is part of the signature so callers pass one clock for
/// the planning operation and future age-based policies can use it
/// without an API change; the current oldest-first policy compares
/// mtimes only relatively and does not otherwise depend on the
/// wall clock, so the value does not affect the selection.
pub fn plan_eviction(dir: &Path, limit_bytes: u64, now_unix: u64) -> CacheEvictionPlan {
    let _ = now_unix;
    let mut candidates = Vec::new();
    collect_eviction_candidates(dir, &mut candidates);
    build_eviction_plan(candidates, limit_bytes)
}

/// Sort `candidates` oldest-first and accumulate until the projected
/// remainder fits `limit_bytes` (see [`plan_eviction`]). Split out
/// from the walk so the ordering is testable with fabricated mtimes,
/// which the standard library cannot set on real files.
fn build_eviction_plan(
    mut candidates: Vec<EvictionCandidate>,
    limit_bytes: u64,
) -> CacheEvictionPlan {
    let mut total: u64 = 0;
    for candidate in &candidates {
        total = total.saturating_add(candidate.size);
    }
    if total <= limit_bytes {
        return CacheEvictionPlan {
            paths_to_delete: Vec::new(),
            bytes_to_free: 0,
            projected_bytes_after: total,
            over_limit: false,
        };
    }
    candidates.sort_by(|a, b| {
        a.mtime_secs
            .cmp(&b.mtime_secs)
            .then_with(|| a.mtime_nanos.cmp(&b.mtime_nanos))
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut projected_bytes_after = total;
    let mut bytes_to_free: u64 = 0;
    let mut paths_to_delete = Vec::new();
    for candidate in candidates {
        if projected_bytes_after <= limit_bytes {
            break;
        }
        projected_bytes_after = projected_bytes_after.saturating_sub(candidate.size);
        bytes_to_free = bytes_to_free.saturating_add(candidate.size);
        paths_to_delete.push(candidate.path);
    }
    CacheEvictionPlan {
        paths_to_delete,
        bytes_to_free,
        projected_bytes_after,
        over_limit: true,
    }
}

/// Recursive eviction walk mirroring [`collect_stats`]: every node
/// is inspected with `symlink_metadata`, symlinks (file or
/// directory, root included) are skipped without touching their
/// targets, regular files are collected with their mtime, and
/// missing/unreadable entries contribute nothing.
fn collect_eviction_candidates(path: &Path, candidates: &mut Vec<EvictionCandidate>) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return;
    }
    if file_type.is_file() {
        let (mtime_secs, mtime_nanos) = mtime_parts(&metadata);
        candidates.push(EvictionCandidate {
            path: path.to_path_buf(),
            size: metadata.len(),
            mtime_secs,
            mtime_nanos,
        });
        return;
    }
    if file_type.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            collect_eviction_candidates(&entry.path(), candidates);
        }
    }
    // Anything else (sockets, devices, fifos) is never a candidate.
}

/// Modification time as `(seconds, subsecond nanoseconds)` since
/// the Unix epoch; pre-epoch times and unreadable timestamps
/// collapse to `(0, 0)` (oldest, evicted first).
fn mtime_parts(metadata: &std::fs::Metadata) -> (u64, u32) {
    match metadata.modified() {
        Ok(modified) => match modified.duration_since(std::time::UNIX_EPOCH) {
            Ok(elapsed) => (elapsed.as_secs(), elapsed.subsec_nanos()),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

/// Current time in whole seconds since the Unix epoch (`0` if the
/// system clock is before the epoch), for [`plan_eviction`]'s
/// `now_unix` parameter.
fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Delete exactly the regular files in `plan.paths_to_delete`, or —
/// with `dry_run = true` — only report what executing the plan now
/// would remove.
///
/// Only planned paths are ever touched: files outside the plan are
/// left intact however large the cache has grown since planning.
/// Each planned path is re-inspected with `symlink_metadata` first
/// and only removed when it is still a regular file; directories
/// and symlinks are never deleted here (a symlink is neither
/// followed nor unlinked) and count as errors, as do missing paths.
///
/// Best-effort, mirroring [`clear_cache_contents`]'s continue-past-
/// failures shape but without discarding the outcome: every planned
/// path is attempted, failures are counted in
/// [`EvictionReport::errors`], and the report is returned `Ok` even
/// when `errors > 0`, so partial progress stays visible to the
/// caller. This function therefore has no failing precondition and
/// returns `Err` only if a future precondition is added.
pub fn execute_eviction(
    plan: &CacheEvictionPlan,
    dry_run: bool,
) -> std::io::Result<EvictionReport> {
    let mut report = EvictionReport {
        bytes: 0,
        files: 0,
        errors: 0,
        dry_run,
    };
    for path in &plan.paths_to_delete {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => {
                report.errors += 1;
                continue;
            }
        };
        let file_type = metadata.file_type();
        if file_type.is_symlink() || !file_type.is_file() {
            // Never delete directories, and never unlink (let alone
            // follow) a symlink that was swapped in after planning.
            report.errors += 1;
            continue;
        }
        if dry_run {
            report.bytes = report.bytes.saturating_add(metadata.len());
            report.files += 1;
            continue;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {
                report.bytes = report.bytes.saturating_add(metadata.len());
                report.files += 1;
            }
            Err(_) => report.errors += 1,
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Keyed cache entries (v2)
// ---------------------------------------------------------------------------

/// Current version of a [`RenderCacheEntry`]: entries written with a
/// v2 key (see [`render_cache_key_v2`]). Legacy entries carry no
/// version (`#[serde(default)]` `0`) and no key fields — they parse
/// but never match a lookup, so they are misses (stale), not errors.
pub const RENDER_CACHE_ENTRY_VERSION: u32 = 2;

/// On-disk metadata sidecar for one cached preview render, in the
/// render cache: where the rendered payload lives, and the v2 key it
/// was rendered under.
///
/// Audit note (migration 3.10.10): this type — and any per-entry
/// lookup/store — did not exist in this file before v2; invalidation
/// was only the panel's blunt clear / oldest-first eviction. Every
/// key field is therefore `#[serde(default)]`: a legacy entry (JSON
/// holding only `payload_path`, no `version`/key fields) deserializes
/// fine with `version == 0` and all key fields `None`, and every
/// lookup on it is a miss. `source_modified_unix_nanos` is a decimal
/// string because `serde_json` numbers cannot hold the `u128` from
/// [`crate::waveform::PeaksCacheKey`] (mirroring waveform's own v2
/// sidecar header). The component fields are provenance for
/// debugging; `key_v2` is the authoritative exact-match key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderCacheEntry {
    /// Entry format version: [`RENDER_CACHE_ENTRY_VERSION`] for a
    /// keyed entry, `0` (the serde default) for a legacy entry with
    /// no key fields.
    #[serde(default)]
    pub version: u32,
    /// Path of the rendered payload (e.g. the cached frame file)
    /// this entry describes. The only field a legacy entry has.
    pub payload_path: PathBuf,
    /// Exact-match v2 key: [`render_cache_key_v2`] over the source,
    /// effects, dimensions, and time bits the render was made with.
    /// `None` on a legacy entry.
    #[serde(default)]
    pub key_v2: Option<u64>,
    /// Source media path as supplied when the entry was stamped
    /// (the `PeaksCacheKey::path` spelling).
    #[serde(default)]
    pub source_path: Option<PathBuf>,
    /// Source mtime as decimal Unix-epoch nanoseconds (see the type
    /// docs on why this is a string, not a number).
    #[serde(default)]
    pub source_modified_unix_nanos: Option<String>,
    /// Source file length in bytes when stamped.
    #[serde(default)]
    pub source_len_bytes: Option<u64>,
    /// [`crate::effects::effects_fingerprint`] of the effects slice
    /// the render was made with.
    #[serde(default)]
    pub effects_fingerprint: Option<u64>,
    /// Render width in pixels when stamped.
    #[serde(default)]
    pub width: Option<u32>,
    /// Render height in pixels when stamped.
    #[serde(default)]
    pub height: Option<u32>,
    /// Exact preview time as `f64::to_bits` when stamped.
    #[serde(default)]
    pub time_sec_bits: Option<u64>,
}

/// FNV-1a 64 fold step, duplicated locally (the `effects` module's
/// copy is private): same constants/algorithm it uses, so keys here
/// are deterministic across calls, processes, and runs — unlike
/// `std`'s `DefaultHasher`, which has no cross-release stability
/// guarantee and so cannot back a persisted cache key. This is a
/// dedupe fingerprint, not a security hash.
fn fnv1a64_update_v2(mut hash: u64, bytes: &[u8]) -> u64 {
    const FNV1A64_PRIME: u64 = 0x100000001b3;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// V2 key hash over an already-built source key: path (length-
/// prefixed, lossy-decoded like waveform's v2 header recompute),
/// mtime nanoseconds, length, and duration bits from the
/// [`crate::waveform::PeaksCacheKey`], then the effects fingerprint,
/// dimensions, and exact time bits — `0xFF`-separated groups, as in
/// `crate::effects::preview_request_key`, so field boundaries can
/// never blur (the source path is the only variable-length field
/// and is length-prefixed besides).
fn render_cache_key_v2_hash(
    source_key: &crate::waveform::PeaksCacheKey,
    effects_fingerprint: u64,
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> u64 {
    const SEPARATOR: u8 = 0xFF;
    const FNV1A64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    let source_path = source_key.path.to_string_lossy();
    let mut hash = FNV1A64_OFFSET_BASIS;
    hash = fnv1a64_update_v2(hash, b"openreel-render-cache-v2");
    hash = fnv1a64_update_v2(hash, &[SEPARATOR]);
    hash = fnv1a64_update_v2(hash, &(source_path.len() as u64).to_le_bytes());
    hash = fnv1a64_update_v2(hash, source_path.as_bytes());
    hash = fnv1a64_update_v2(hash, &[SEPARATOR]);
    hash = fnv1a64_update_v2(hash, &source_key.modified_unix_nanos.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &source_key.len_bytes.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &source_key.duration_sec_bits.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &[SEPARATOR]);
    hash = fnv1a64_update_v2(hash, &effects_fingerprint.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &width.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &height.to_le_bytes());
    hash = fnv1a64_update_v2(hash, &[SEPARATOR]);
    hash = fnv1a64_update_v2(hash, &time_sec_bits.to_le_bytes());
    hash
}

/// Current v2 key for a preview render of `source_path` at
/// `width`×`height` and exact time `time_sec_bits`
/// (`f64::to_bits` of the preview time, caller-owned) under
/// `effects`: the hash documented on the key fold, over
/// `waveform::cache_key_for(source_path)` (path + mtime nanoseconds
/// + length) and
/// `crate::effects::effects_fingerprint(effects)`.
///
/// `None` exactly when `cache_key_for` fails (missing/unreadable
/// source, unavailable or pre-epoch mtime) — a render whose source
/// cannot be fingerprinted gets no key, hence is never a hit and
/// never stamped (see [`store_render_cache_entry_with_key`]).
pub fn render_cache_key_v2(
    source_path: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> Option<u64> {
    let source_key = crate::waveform::cache_key_for(source_path)?;
    Some(render_cache_key_v2_hash(
        &source_key,
        crate::effects::effects_fingerprint(effects),
        width,
        height,
        time_sec_bits,
    ))
}

/// A [`RenderCacheEntry`] for `payload_path` stamped with the
/// current v2 key for the given source/effects/dimensions/time (see
/// [`render_cache_key_v2`]), versioned
/// [`RENDER_CACHE_ENTRY_VERSION`] with every component field
/// populated. `None` exactly when [`render_cache_key_v2`] is `None`
/// (the source cannot be fingerprinted) — callers with an in-memory
/// store stamp through this; the disk store below is a thin wrapper.
pub fn render_cache_entry_with_key(
    payload_path: &Path,
    source_path: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> Option<RenderCacheEntry> {
    let source_key = crate::waveform::cache_key_for(source_path)?;
    let effects_fingerprint = crate::effects::effects_fingerprint(effects);
    Some(RenderCacheEntry {
        version: RENDER_CACHE_ENTRY_VERSION,
        payload_path: payload_path.to_path_buf(),
        key_v2: Some(render_cache_key_v2_hash(
            &source_key,
            effects_fingerprint,
            width,
            height,
            time_sec_bits,
        )),
        source_path: Some(source_key.path),
        source_modified_unix_nanos: Some(source_key.modified_unix_nanos.to_string()),
        source_len_bytes: Some(source_key.len_bytes),
        effects_fingerprint: Some(effects_fingerprint),
        width: Some(width),
        height: Some(height),
        time_sec_bits: Some(time_sec_bits),
    })
}

/// Whether `entry` is a hit for the given source/effects/
/// dimensions/time: `true` only when the entry is version
/// [`RENDER_CACHE_ENTRY_VERSION`], carries a key, a current key can
/// be computed, and the two keys are exactly equal. Everything else
/// — a legacy entry (no key fields), a source change (mtime/length),
/// an effects/dimension/time change, or an unkeyable source — is
/// `false`: a stale miss, left evictable via [`plan_eviction`] /
/// [`clear_cache_contents`] rather than deleted here.
pub fn render_cache_entry_matches(
    entry: &RenderCacheEntry,
    source_path: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> bool {
    if entry.version != RENDER_CACHE_ENTRY_VERSION {
        return false;
    }
    match (
        entry.key_v2,
        render_cache_key_v2(source_path, effects, width, height, time_sec_bits),
    ) {
        (Some(stored), Some(current)) => stored == current,
        _ => false,
    }
}

/// Disk lookup: read and parse the entry JSON at `entry_path` and
/// return it only on an exact v2 key match for the given
/// source/effects/dimensions/time (see
/// [`render_cache_entry_matches`]). Every other outcome — missing
/// or unreadable file, corrupt JSON, a legacy entry with no key
/// fields, a stale key, or an unkeyable source — is `None` (a miss,
/// never an `Err` and never a panic).
///
/// Read-only: a stale or legacy entry is **not** deleted here; it
/// stays on disk, evictable through the existing [`plan_eviction`]
/// / [`clear_cache_contents`] invalidation paths.
pub fn lookup_render_cache_entry_with_key(
    entry_path: &Path,
    source_path: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> Option<RenderCacheEntry> {
    let text = std::fs::read_to_string(entry_path).ok()?;
    let entry: RenderCacheEntry = serde_json::from_str(&text).ok()?;
    render_cache_entry_matches(&entry, source_path, effects, width, height, time_sec_bits)
        .then_some(entry)
}

/// Disk store: stamp a [`RenderCacheEntry`] for `payload_path` with
/// the current v2 key (see [`render_cache_entry_with_key`]) and
/// write it as pretty JSON to `entry_path`, creating its parent
/// directory chain first ([`ensure_cache_dir_mode_0700`], so a
/// freshly created cache tree is owner-only on unix). Returns the
/// entry as written.
///
/// The payload file itself is the caller's to write; this only
/// stamps and persists its metadata sidecar. When the source cannot
/// be fingerprinted ([`render_cache_key_v2`] is `None`) nothing is
/// written and an [`std::io::ErrorKind::InvalidInput`] naming the
/// source is returned — an unkeyed entry would be a permanent
/// stale miss that looks like a hit to a naive reader, so the store
/// refuses to produce one. Overwriting an existing entry file (the
/// re-render-after-invalidation path) is plain replacement.
pub fn store_render_cache_entry_with_key(
    entry_path: &Path,
    payload_path: &Path,
    source_path: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec_bits: u64,
) -> std::io::Result<RenderCacheEntry> {
    let Some(entry) = render_cache_entry_with_key(
        payload_path,
        source_path,
        effects,
        width,
        height,
        time_sec_bits,
    ) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "cannot stamp render cache key for {}: source does not exist or cannot be fingerprinted",
                source_path.display()
            ),
        ));
    };
    if let Some(parent) = entry_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        ensure_cache_dir_mode_0700(parent)?;
    }
    let json = serde_json::to_string_pretty(&entry).map_err(std::io::Error::other)?;
    std::fs::write(entry_path, format!("{json}\n"))?;
    Ok(entry)
}

// ---------------------------------------------------------------------------
// Preview frame payload store/load (v2)
// ---------------------------------------------------------------------------

/// Extension of the entry sidecars named by
/// [`preview_frame_cache_path`] (the JSON [`RenderCacheEntry`] files).
pub const PREVIEW_FRAME_ENTRY_EXTENSION: &str = "json";

/// Extension of the raw RGBA payload files named by
/// [`preview_frame_payload_path`] (the `.frame` sibling of an entry).
pub const PREVIEW_FRAME_PAYLOAD_EXTENSION: &str = "frame";

/// Per-process counter making [`write_preview_frame_payload_atomically`]'s
/// temp siblings unique within a run (combined with the pid, as in
/// waveform's peaks-cache atomic writer).
static PREVIEW_FRAME_WRITE_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Conventional entry path for a preview frame in `cache_dir`:
/// `<cache_dir>/<key_v2 as 16 lowercase hex digits>.json` — e.g.
/// `preview_frame_cache_path(dir, 0xabc)` is
/// `<dir>/0000000000000abc.json`. Deterministic in `key_v2` (zero-
/// padded to the full `u64` width), so the same source/effects/
/// dimensions/time always names the same entry and different keys
/// never collide. Callers derive `key_v2` with
/// [`render_cache_key_v2`] (passing `time_sec.to_bits()`); a source
/// that cannot be fingerprinted yields no key and hence no path.
///
/// This names the *entry* sidecar, not the payload: the payload
/// paired with it is [`preview_frame_payload_path`] applied to the
/// result (the `.frame` sibling). [`store_preview_frame`] takes both
/// paths explicitly, so callers using this helper store with
/// `store_preview_frame(&entry, &preview_frame_payload_path(&entry),
/// ...)` and load back with `load_preview_frame(&entry, ...)`.
pub fn preview_frame_cache_path(cache_dir: &Path, key_v2: u64) -> PathBuf {
    cache_dir.join(format!(
        "{key_v2:016x}.{PREVIEW_FRAME_ENTRY_EXTENSION}"
    ))
}

/// Conventional payload path paired with `entry_path`: its `.frame`
/// sibling, `entry_path.with_extension("frame")` (so `frame.json`
/// pairs with `frame.frame`, and an extensionless `frame` pairs with
/// `frame.frame` too — [`Path::with_extension`] replaces the last
/// extension or appends one when there is none).
///
/// This is only the convention for *choosing* the `payload_path`
/// argument of [`store_preview_frame`]. On load the payload location
/// is **not** recomputed from the entry path: [`load_preview_frame`]
/// reads the `payload_path` stored in the [`RenderCacheEntry`]
/// itself (verbatim), so a payload stored at any other path still
/// loads, and a `.frame` sibling the entry does not point at is
/// never read.
pub fn preview_frame_payload_path(entry_path: &Path) -> PathBuf {
    entry_path.with_extension(PREVIEW_FRAME_PAYLOAD_EXTENSION)
}

/// Exact byte length of a `width`×`height` RGBA8 frame,
/// `width * height * 4` with checked multiplication; `None` when
/// the product overflows `usize` (reachable only with absurd
/// dimensions, but checked rather than wrapping on every target).
fn preview_frame_expected_len(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Write `rgba` to `payload_path` atomically: create the parent
/// directory chain ([`ensure_cache_dir_mode_0700`], skipped for a
/// bare filename's empty parent), write + sync a uniquely named
/// temp sibling in the same directory, then rename it over the
/// destination. The temp-sibling-plus-rename shape follows
/// waveform's `write_peaks_cache_text_atomically`; the rename retry
/// (remove destination, rename once more) follows `settings`'
/// save, because Windows `rename` refuses to replace an existing
/// file. A cache payload is disposable, unlike waveform sidecars,
/// so no rolling `.bak` is kept: a failed replace may lose the
/// previous payload, but the entry key check on load still gates
/// whatever remains (a missing/short payload is a miss, never
/// wrong bytes). The temp sibling is removed on every failure path.
fn write_preview_frame_payload_atomically(
    payload_path: &Path,
    rgba: &[u8],
) -> Result<(), String> {
    use std::io::Write;

    if let Some(parent) = payload_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        ensure_cache_dir_mode_0700(parent).map_err(|error| {
            format!(
                "cannot create preview frame payload directory {} for {}: {error}",
                parent.display(),
                payload_path.display()
            )
        })?;
    }

    let counter = PREVIEW_FRAME_WRITE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut temp_os = payload_path.as_os_str().to_owned();
    temp_os.push(format!(".tmp-{}-{counter}", std::process::id()));
    let temp_path = PathBuf::from(temp_os);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(rgba)?;
        file.sync_all()
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "cannot write preview frame payload {}: {error}",
            payload_path.display()
        ));
    }

    match std::fs::rename(&temp_path, payload_path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows `rename` refuses to replace an existing file:
            // clear the destination and retry once (settings style).
            let _ = std::fs::remove_file(payload_path);
            match std::fs::rename(&temp_path, payload_path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&temp_path);
                    Err(format!(
                        "cannot write preview frame payload {}: {first_error}",
                        payload_path.display()
                    ))
                }
            }
        }
    }
}

/// Store one rendered preview frame: write `rgba` as the payload at
/// `payload_path`, then stamp its [`RenderCacheEntry`] sidecar at
/// `entry_path` with the current v2 key (see
/// [`store_render_cache_entry_with_key`], called with
/// `time_sec.to_bits()`), recording `payload_path` in the entry.
///
/// Validation, before anything is written: `rgba.len()` must equal
/// `width * height * 4` (checked multiplication — an overflowing
/// dimension product is an `Err` naming the dimensions, a wrong
/// length an `Err` naming the expected/actual lengths, the
/// dimensions, and `payload_path`), and the source must be
/// fingerprintable ([`render_cache_key_v2`] `Some` — otherwise the
/// `Err` names `source` and no payload is orphaned for a render
/// that could never be loaded back).
///
/// Write order: the payload lands first, via the atomic temp
/// sibling + rename in `write_preview_frame_payload_atomically`
/// (parent created with [`ensure_cache_dir_mode_0700`]; the entry
/// store creates `entry_path`'s parent the same way), and the entry
/// is stamped second. There is no cross-file transaction: if the
/// entry store fails after the payload landed, the payload is left
/// on disk as an orphan (or as the payload of a previous, still-
/// keyed entry at the same path) — either way
/// [`load_preview_frame`] gates it by exact key, so the leftover can
/// only be evicted, never mistaken for a hit. Overwriting an
/// existing frame/entry pair (re-render after invalidation) is plain
/// replacement.
pub fn store_preview_frame(
    entry_path: &Path,
    payload_path: &Path,
    source: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec: f64,
    rgba: &[u8],
) -> Result<(), String> {
    let Some(expected_len) = preview_frame_expected_len(width, height) else {
        return Err(format!(
            "preview frame dimensions overflow usize: width {width} * height {height} * 4 for payload {}",
            payload_path.display()
        ));
    };
    if rgba.len() != expected_len {
        return Err(format!(
            "preview frame rgba length {} does not match width {width} * height {height} * 4 = {expected_len} for payload {}",
            rgba.len(),
            payload_path.display()
        ));
    }
    let time_sec_bits = time_sec.to_bits();
    if render_cache_key_v2(source, effects, width, height, time_sec_bits).is_none() {
        return Err(format!(
            "cannot stamp preview frame cache key for source {}: source does not exist or cannot be fingerprinted",
            source.display()
        ));
    }
    write_preview_frame_payload_atomically(payload_path, rgba)?;
    store_render_cache_entry_with_key(
        entry_path,
        payload_path,
        source,
        effects,
        width,
        height,
        time_sec_bits,
    )
    .map_err(|error| {
        format!(
            "cannot store preview frame cache entry {} for payload {} from source {}: {error}",
            entry_path.display(),
            payload_path.display(),
            source.display()
        )
    })?;
    Ok(())
}

/// Load a cached preview frame's RGBA bytes: look the entry at
/// `entry_path` up by exact v2 key for `source`/`effects`/
/// `width`×`height`/`time_sec` (via
/// [`lookup_render_cache_entry_with_key`] with `time_sec.to_bits()`),
/// read the payload at the `payload_path` stored *in* that entry
/// (verbatim — never recomputed from `entry_path`; see
/// [`preview_frame_payload_path`]), and return it only when its
/// length is exactly `width * height * 4` (checked — an overflowing
/// product is a miss).
///
/// Every failure is `None` (a miss, never an `Err` and never a
/// panic): missing/unreadable/corrupt entry, a legacy entry with no
/// key fields, a stale key (source changed, effects/dimensions/time
/// differ, unkeyable source), a missing/unreadable payload, or a
/// payload of the wrong length. Read-only: a miss deletes nothing;
/// stale files stay evictable via [`plan_eviction`] /
/// [`clear_cache_contents`].
pub fn load_preview_frame(
    entry_path: &Path,
    source: &Path,
    effects: &[crate::effects::EffectState],
    width: u32,
    height: u32,
    time_sec: f64,
) -> Option<Vec<u8>> {
    let expected_len = preview_frame_expected_len(width, height)?;
    let entry = lookup_render_cache_entry_with_key(
        entry_path,
        source,
        effects,
        width,
        height,
        time_sec.to_bits(),
    )?;
    let rgba = std::fs::read(&entry.payload_path).ok()?;
    (rgba.len() == expected_len).then_some(rgba)
}

// ---------------------------------------------------------------------------
// Showing the cache in the file explorer
// ---------------------------------------------------------------------------

/// Non-spawning builder for [`reveal_in_file_explorer`]: the
/// `(program, args)` pair that reveals/selects `path`, per platform:
///
/// - Windows: `("explorer", ["/select,<path>"])` — a single
///   `"/select,..."` argument (no space after the comma), exactly as
///   the spawn below passes it to `Command::new("explorer")`.
/// - macOS: `("open", ["-R", "<path>"])`.
/// - Linux: `("xdg-open", ["<target>"])`, where `<target>` is
///   `path`'s parent for an existing regular file (`xdg-open` has no
///   select-a-file mode, so the containing folder is opened instead),
///   `path` itself for any other existing path, and the
///   parent-or-`path` fallback for a missing path.
/// - Anything else (other Unix, non-Unix): `None` (unsupported).
///
/// This builder spawns nothing and writes nothing, so tests assert
/// its shape directly instead of launching a real file manager. The
/// Windows/macOS arms are pure string formatting; the Linux arm does
/// one read-only `std::fs::metadata` stat to tell a file (open its
/// parent) from a directory (open itself). [`reveal_in_file_explorer`]
/// rejects missing paths before consulting this builder, so the
/// Linux missing-path fallback is reachable only by direct callers.
pub fn reveal_command(path: &Path) -> Option<(String, Vec<String>)> {
    #[cfg(windows)]
    return Some((
        "explorer".to_string(),
        vec![format!("/select,{}", path.display())],
    ));
    #[cfg(target_os = "macos")]
    return Some((
        "open".to_string(),
        vec!["-R".to_string(), path.display().to_string()],
    ));
    #[cfg(target_os = "linux")]
    {
        let target: &Path = match std::fs::metadata(path) {
            // Existing regular file: xdg-open cannot select it, so
            // open its parent directory (falling back to `path`
            // itself when there is no usable parent, e.g. a bare
            // relative filename whose parent is "").
            Ok(metadata) if metadata.is_file() => path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(path),
            // Any other existing path (a directory, as the panel
            // passes): open/select it itself.
            Ok(_) => path,
            // Missing path: parent-or-path fallback.
            // reveal_in_file_explorer rejects missing paths before
            // building a command, so this only serves direct callers.
            Err(_) => path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(path),
        };
        return Some(("xdg-open".to_string(), vec![target.display().to_string()]));
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    return None;
}

/// Reveal `path` (select it, or open its folder) in the operating
/// system's file explorer, using the command [`reveal_command`]
/// builds for this platform: Windows
/// `Command::new("explorer").arg("/select,<path>")`, macOS
/// `Command::new("open").args(["-R", "<path>"])`, Linux
/// `Command::new("xdg-open").arg(<target>)` (see [`reveal_command`]
/// for the file-parent rule).
///
/// The path must exist: `std::fs::metadata(path)` is checked first
/// (it follows links, so a broken symlink counts as missing) and a
/// failure returns an `Err` naming `path` before any command is
/// built or spawned. On a platform with no builder arm
/// ([`reveal_command`] returns `None`, e.g. other Unix systems) the
/// result is `Err("unsupported platform")`.
///
/// Spawn semantics: this only *spawns* the file manager and drops
/// the child handle without waiting for it, so the child's exit
/// status is never consulted. That matters on Windows, where
/// `explorer /select,...` normally exits with code 1 even though
/// the selection succeeded — treating spawn success as `Ok` is the
/// intended behavior there. A spawn failure itself (the file
/// manager could not be launched at all) is an `Err` naming `path`.
///
/// The spawn is compiled out under `cfg(test)` (`#[cfg(not(test))]`),
/// so unit tests can exercise the existence guard (and assert
/// [`reveal_command`]'s shape) without ever popping a real file
/// manager on the test host; in test builds an existing `path` on a
/// supported platform returns `Ok` after the guard and builder,
/// without spawning.
pub fn reveal_in_file_explorer(path: &Path) -> Result<(), String> {
    if let Err(error) = std::fs::metadata(path) {
        return Err(format!(
            "cannot reveal {} in file explorer: path does not exist or cannot be accessed: {error}",
            path.display()
        ));
    }
    let Some((program, args)) = reveal_command(path) else {
        return Err("unsupported platform".to_string());
    };
    #[cfg(not(test))]
    {
        // Spawn only, never wait(): explorer's `/select` exit code is
        // 1 on normal success (see the fn docs), and the detached
        // file manager outliving this call is exactly what we want.
        std::process::Command::new(&program)
            .args(&args)
            .spawn()
            .map_err(|error| {
                format!(
                    "failed to reveal {} in file explorer with {program}: {error}",
                    path.display()
                )
            })?;
    }
    #[cfg(test)]
    {
        let _ = (&program, &args);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State owned by the caller and rendered by [`render_cache_panel`]:
/// the cache directory, a cached size snapshot for the size label
/// (recomputed by [`refresh_size`](Self::refresh_size) rather than on
/// every frame — a real cache walk is not free), the editable size
/// limit, and the outcome of the last clear or eviction for display.
///
/// The snapshot is lazy (T848): constructors do **not** walk the cache
/// directory, so building this state at startup costs no filesystem
/// scan for a panel that may never open. `size_bytes`/`file_count`
/// stay `None` ("unknown", see [`is_scanned`](Self::is_scanned))
/// until [`ensure_scanned`](Self::ensure_scanned) — called at the top
/// of [`render_cache_panel`] — or an explicit
/// [`refresh_size`](Self::refresh_size) populates them. The cached
/// extension breakdown (`extension_stats`) follows the same
/// snapshot lifecycle, so the panel UI labels from it instead of
/// walking per frame; [`extension_breakdown`](Self::extension_breakdown)
/// bypasses the snapshot with an explicit walk. The cache-entry
/// snapshot (`entry_stats`, from [`cache_stats_for_dir`]) follows the
/// same lifecycle and is painted by [`entry_stats_label`](Self::entry_stats_label)
/// under the size line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderCachePanelState {
    /// Directory whose contents the Clear button removes.
    pub dir: PathBuf,
    /// Size limit in bytes, always within
    /// [`MIN_LIMIT_BYTES`]..=[`MAX_LIMIT_BYTES`] when set through
    /// [`set_limit_bytes`](Self::set_limit_bytes).
    pub limit_bytes: u64,
    /// Whether the render cache is enabled (T2007), mirroring
    /// `Settings::render_cache_enabled`; `true` on a fresh state
    /// (the settings default). Stored and synced here via
    /// [`sync_from_settings`]; the panel itself does not gate on
    /// it — the app integrator honors `false` by skipping cache
    /// use/eviction (see the module docs' settings-sync note).
    pub enabled: bool,
    /// Cached [`dir_size_bytes`] snapshot shown by the size label;
    /// `None` until the first scan (see the type docs), stale
    /// thereafter until [`refresh_size`](Self::refresh_size) runs.
    pub size_bytes: Option<u64>,
    /// Cached file count matching [`size_bytes`](Self::size_bytes);
    /// `None` alongside an unscanned `size_bytes`.
    pub file_count: Option<u64>,
    /// Cached [`extension_breakdown`](crate::render_cache_panel::extension_breakdown) snapshot matching
    /// [`size_bytes`](Self::size_bytes), shown by the panel's
    /// breakdown labels; `None` until the first scan, stale
    /// thereafter until [`refresh_size`](Self::refresh_size) runs
    /// (a successful clear resets it to `Some(vec![])`).
    /// [`extension_breakdown`](Self::extension_breakdown) does not
    /// read or populate this cache — it always walks explicitly.
    pub extension_stats: Option<Vec<ExtensionStats>>,
    /// Cached [`cache_stats_for_dir`] snapshot matching
    /// [`size_bytes`](Self::size_bytes): top-level `.json` entry count
    /// and the payload total they name, against
    /// [`limit_bytes`](Self::limit_bytes) at scan time (kept current
    /// thereafter by [`set_limit_bytes`](Self::set_limit_bytes)).
    /// Shown by the panel's entries label
    /// ([`entry_stats_label`](Self::entry_stats_label)); `None` until
    /// the first scan, stale thereafter until
    /// [`refresh_size`](Self::refresh_size) runs (a successful clear
    /// resets it to zeroed stats with the current limit).
    pub entry_stats: Option<RenderCacheStats>,
    /// Confirmation of the last successful clear, eviction, or reveal.
    pub last_message: Option<String>,
    /// Error of the last failed clear, eviction, or reveal, if any.
    pub last_error: Option<String>,
}

/// Short alias for [`RenderCachePanelState`].
pub type RenderCacheState = RenderCachePanelState;

impl RenderCachePanelState {
    /// A state for `dir` with the [`DEFAULT_LIMIT_BYTES`] limit.
    ///
    /// Lazy (T848): construction performs **no** stat/walk of `dir` —
    /// `size_bytes`/`file_count` start `None` (unknown). The first
    /// scan happens via [`ensure_scanned`](Self::ensure_scanned)
    /// (automatic on the first panel render), an explicit
    /// [`refresh_size`](Self::refresh_size), a clear, or an eviction.
    /// This keeps app startup free of a recursive cache walk for a
    /// panel that is typically closed.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            limit_bytes: DEFAULT_LIMIT_BYTES,
            enabled: true,
            size_bytes: None,
            file_count: None,
            extension_stats: None,
            entry_stats: None,
            last_message: None,
            last_error: None,
        }
    }

    /// [`new`](Self::new) with a custom limit, clamped via
    /// [`clamp_limit_bytes`]. Equally lazy: no directory walk.
    pub fn with_limit_bytes(dir: impl Into<PathBuf>, limit_bytes: u64) -> Self {
        let mut state = Self::new(dir);
        state.set_limit_bytes(limit_bytes);
        state
    }

    /// A state for the resolved default directory
    /// ([`render_cache_dir`]). Lazy like [`new`](Self::new): resolving
    /// the path reads environment variables only, and the directory
    /// is not stat-ed or walked until the first scan.
    pub fn with_default_dir() -> Self {
        Self::new(render_cache_dir())
    }

    /// Whether the size snapshot has been populated by a scan
    /// ([`ensure_scanned`](Self::ensure_scanned) /
    /// [`refresh_size`](Self::refresh_size) / a clear / an eviction).
    /// `false` on a freshly constructed state: the size is unknown,
    /// not zero.
    pub fn is_scanned(&self) -> bool {
        self.size_bytes.is_some() && self.file_count.is_some()
    }

    /// Populate the size snapshot on first use and return the cached
    /// size in bytes. A no-op (returns the cached snapshot) once
    /// scanned — use [`refresh_size`](Self::refresh_size) to force a
    /// rescan. Called at the top of [`render_cache_panel`], so the
    /// panel's first render performs the one lazy walk instead of
    /// the constructor.
    pub fn ensure_scanned(&mut self) -> u64 {
        if self.is_scanned() {
            self.size_bytes.unwrap_or(0)
        } else {
            self.refresh_size()
        }
    }

    /// Recompute the cached size snapshot from disk and return it.
    /// Called by [`ensure_scanned`](Self::ensure_scanned) on first
    /// use, after a clear or eviction, and by the panel's Refresh
    /// button — deliberately not once per frame. Also refreshes the
    /// cached extension-breakdown snapshot (one extra walk, on
    /// refresh only) so the panel's breakdown labels never walk per
    /// frame either, and the cache-entry snapshot
    /// ([`cache_stats_for_dir`] against the current limit) behind the
    /// panel's entries label.
    pub fn refresh_size(&mut self) -> u64 {
        let stats = dir_stats(&self.dir);
        self.extension_stats = Some(extension_breakdown(&self.dir));
        self.entry_stats = Some(cache_stats_for_dir(&self.dir, self.limit_bytes));
        self.size_bytes = Some(stats.bytes);
        self.file_count = Some(stats.files);
        stats.bytes
    }

    /// Per-extension breakdown of this state's directory, delegating
    /// to the free `extension_breakdown` fn (the method/free-fn name
    /// sharing is fine in Rust — bare `extension_breakdown(..)`
    /// here resolves to the free fn, not this method).
    ///
    /// T848 note: this is an explicit walk on every call, regardless
    /// of the scanned flag — it neither requires nor populates the
    /// cached snapshots (`size_bytes`/`file_count`/`extension_stats`
    /// are left untouched, scanned or not), so callers needing the
    /// snapshots refreshed should still use
    /// [`ensure_scanned`](Self::ensure_scanned) /
    /// [`refresh_size`](Self::refresh_size).
    pub fn extension_breakdown(&self) -> Vec<ExtensionStats> {
        extension_breakdown(&self.dir)
    }

    /// Size-label text, e.g. `"12 B (3 files)"` / `"1.0 KiB (1 file)"`.
    /// Takes `&self`, so it cannot scan: before the first scan it
    /// honestly reports `"unknown"` rather than a misleading `0 B`.
    /// The panel render path scans first (see
    /// [`ensure_scanned`](Self::ensure_scanned)), so panel users
    /// never see the unknown state.
    pub fn size_label(&self) -> String {
        match (self.size_bytes, self.file_count) {
            (Some(bytes), Some(files)) => {
                let noun = if files == 1 { "file" } else { "files" };
                format!("{} ({files} {noun})", format_bytes(bytes))
            }
            _ => "unknown".to_string(),
        }
    }

    /// Entries-label text, e.g. `"2 entries · 1.5 KiB of 20 GiB"`:
    /// [`cache_stats_label`] over the cached
    /// [`entry_stats`](Self::entry_stats) snapshot (top-level `.json`
    /// entry count and the payload total they name, measured against
    /// the limit — the `of {limit}` segment follows
    /// [`set_limit_bytes`](Self::set_limit_bytes) edits without a
    /// rescan). Like [`size_label`](Self::size_label) it takes
    /// `&self`, so it cannot scan: before the first scan (or on a
    /// hand-populated size snapshot with no entry cache) it honestly
    /// reports `"unknown"` rather than fake zeros. The panel render
    /// path scans first, so panel users never see the unknown state.
    pub fn entry_stats_label(&self) -> String {
        match &self.entry_stats {
            Some(stats) => cache_stats_label(stats),
            None => "unknown".to_string(),
        }
    }

    /// Store `limit_bytes` clamped to the shared range and return
    /// the stored value. A cached entry-stats snapshot's limit
    /// segment is updated to match, so its label never measures the
    /// payload total against a superseded limit.
    pub fn set_limit_bytes(&mut self, limit_bytes: u64) -> u64 {
        self.limit_bytes = clamp_limit_bytes(limit_bytes);
        if let Some(stats) = &mut self.entry_stats {
            stats.limit_bytes = self.limit_bytes;
        }
        self.limit_bytes
    }

    /// The limit in whole gibibytes (the panel field's unit), by
    /// truncating division. The exact minimum ([`MIN_LIMIT_BYTES`],
    /// 512 MiB) therefore reads back as `0` here; the stored byte
    /// value is what the neighboring bytes label shows.
    pub fn limit_gib(&self) -> u64 {
        self.limit_bytes / GIB_BYTES
    }

    /// Store a limit given in gibibytes, clamped via
    /// [`set_limit_bytes`](Self::set_limit_bytes) (so `0` becomes
    /// [`MIN_LIMIT_BYTES`]) and return the stored byte value.
    pub fn set_limit_gib(&mut self, gib: u64) -> u64 {
        self.set_limit_bytes(gib.saturating_mul(GIB_BYTES))
    }

    /// Whether the cached size exceeds the limit, for the panel's
    /// over-limit warning. Based on the cached snapshot, so refresh
    /// first when an up-to-the-minute answer matters. An unscanned
    /// state (unknown size) is **not** over the limit: unknown is not
    /// evidence of excess, and this `&self` method cannot scan to
    /// find out.
    pub fn over_limit(&self) -> bool {
        matches!(self.size_bytes, Some(bytes) if bytes > self.limit_bytes)
    }

    /// Really clear the cache contents (`dry_run = false`): on
    /// success the cached snapshot drops to zero and `last_message`
    /// describes the freed space; on failure the snapshot is
    /// refreshed from whatever remains and `last_error` records why.
    /// The limit and directory are untouched either way.
    pub fn clear(&mut self) -> Result<ClearReport, String> {
        match clear_cache_contents(&self.dir, false) {
            Ok(report) => {
                self.size_bytes = Some(0);
                self.file_count = Some(0);
                self.extension_stats = Some(Vec::new());
                self.entry_stats = Some(RenderCacheStats {
                    entry_count: 0,
                    total_bytes: 0,
                    limit_bytes: self.limit_bytes,
                });
                self.last_error = None;
                self.last_message = Some(format!(
                    "Cleared {} from the render cache.",
                    format_bytes(report.bytes)
                ));
                Ok(report)
            }
            Err(error) => {
                let message = error.to_string();
                self.refresh_size();
                self.last_message = None;
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Plan evicting the oldest files to fit the cached size within
    /// this state's `limit_bytes`, then execute that plan: a real
    /// run (`dry_run = false`) deletes only the planned regular
    /// files; a dry run deletes nothing. The cached size snapshot
    /// is refreshed from disk either way (a dry run therefore
    /// leaves it describing the un-evicted cache).
    ///
    /// On full success `last_error` is cleared and `last_message`
    /// describes the outcome — the eviction, the dry-run preview,
    /// or that the cache is already within its limit. If any
    /// planned file could not be removed, the snapshot is still
    /// refreshed, `last_message` is cleared, `last_error` records
    /// the partial failure, and `Err` is returned with that same
    /// message (mirroring [`clear`](Self::clear)'s error shape; the
    /// per-file progress remains visible on disk and in the
    /// refreshed snapshot). The limit and directory are untouched.
    pub fn plan_and_maybe_evict(&mut self, dry_run: bool) -> Result<EvictionReport, String> {
        let plan = plan_eviction(&self.dir, self.limit_bytes, current_unix_secs());
        let was_over_limit = plan.over_limit;
        let projected_bytes_after = plan.projected_bytes_after;
        match execute_eviction(&plan, dry_run) {
            Ok(report) if report.errors > 0 => {
                self.refresh_size();
                let message = if dry_run {
                    format!(
                        "Dry run: would evict {} file(s) ({}), but {} planned file(s) could not be removed.",
                        report.files,
                        format_bytes(report.bytes),
                        report.errors
                    )
                } else {
                    format!(
                        "Evicted {} file(s) ({}), but {} file(s) could not be removed.",
                        report.files,
                        format_bytes(report.bytes),
                        report.errors
                    )
                };
                self.last_message = None;
                self.last_error = Some(message.clone());
                Err(message)
            }
            Ok(report) => {
                let refreshed_bytes = self.refresh_size();
                self.last_error = None;
                self.last_message = Some(if !was_over_limit {
                    "Render cache is within its size limit; nothing to evict.".to_string()
                } else if dry_run {
                    format!(
                        "Dry run: would evict {} file(s) ({}) to bring the render cache to {}.",
                        report.files,
                        format_bytes(report.bytes),
                        format_bytes(projected_bytes_after)
                    )
                } else {
                    format!(
                        "Evicted {} file(s) ({}); render cache is now {}.",
                        report.files,
                        format_bytes(report.bytes),
                        format_bytes(refreshed_bytes)
                    )
                });
                Ok(report)
            }
            Err(error) => {
                let message = error.to_string();
                self.refresh_size();
                self.last_message = None;
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }
}

impl Default for RenderCachePanelState {
    /// [`with_default_dir`](Self::with_default_dir): the resolved
    /// cache directory and default limit, with no size scan (lazy,
    /// T848 — the first render or explicit refresh scans).
    fn default() -> Self {
        Self::with_default_dir()
    }
}

// ---------------------------------------------------------------------------
// Settings sync (T2007)
// ---------------------------------------------------------------------------

/// Copy persisted settings values into `state`: the settings-side
/// half of the panel/settings twin-sync (the reverse read is
/// [`settings_values_for_sync`]). The values arrive as plain
/// arguments — `crate::settings::Settings`' `render_cache_dir` /
/// `render_cache_max_bytes` / `render_cache_enabled` — so this
/// module does not depend on the `Settings` type.
///
/// Directory: `Some` values are trimmed and, when non-blank
/// after trimming, stored as the state's `dir`. `None` and blank
/// (`""` / whitespace-only) values resolve to the default
/// directory via [`render_cache_dir`] — the same resolution the
/// settings field's `None` denotes ("no user-supplied directory,
/// so the panel's default applies"), and the helper
/// [`RenderCachePanelState::with_default_dir`] constructs from
/// (this file has no separate `default_cache_dir` helper). This
/// deliberately does **not** keep the current directory: syncing
/// a cleared settings override must move the panel back to the
/// default root, not strand it on a stale custom path. When the
/// resolved directory differs from the current one, the cached
/// size snapshots (`size_bytes` / `file_count` /
/// `extension_stats` / `entry_stats`) are reset to `None` (unknown, lazy as at
/// construction) so the panel rescans the new directory instead
/// of showing the old one's size under the new location; an
/// unchanged directory keeps its snapshot, so repeated syncs
/// with identical settings never invalidate a scan. No
/// filesystem walk or creation happens here either way.
///
/// Limit: stored through
/// [`RenderCachePanelState::set_limit_bytes`], i.e. clamped by
/// [`clamp_limit_bytes`] to
/// [`MIN_LIMIT_BYTES`]..=[`MAX_LIMIT_BYTES`] (so `0` becomes the
/// minimum, never "unlimited" — `enabled` is the off switch).
/// `enabled` is stored verbatim in
/// [`RenderCachePanelState::enabled`].
///
/// App twin-sync follow-up (integrator, `app.rs` — not done
/// here): call this when settings load and whenever the
/// settings window edits the render-cache fields, and write
/// panel edits back with [`settings_values_for_sync`] through
/// the `Settings` setters. Note the reverse direction is lossy
/// for the default case: syncing `None` here resolves to the
/// concrete default path, so reading the state back yields
/// `Some(<default path>)`, not `None`.
pub fn sync_from_settings(
    state: &mut RenderCachePanelState,
    dir: Option<&str>,
    max_bytes: u64,
    enabled: bool,
) {
    let dir = match dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => render_cache_dir(),
    };
    if dir != state.dir {
        state.dir = dir;
        state.size_bytes = None;
        state.file_count = None;
        state.extension_stats = None;
        state.entry_stats = None;
    }
    state.set_limit_bytes(max_bytes);
    state.enabled = enabled;
}

/// Read `state` back in settings shape — the reverse of
/// [`sync_from_settings`], for writing panel edits into
/// `Settings` (`render_cache_dir` / `render_cache_max_bytes` /
/// `render_cache_enabled`, through their setters, which trim
/// and clamp again as belt-and-braces): the directory as
/// `Some(state.dir.to_string_lossy())` when the stored path is
/// non-empty, else `None`; the limit verbatim from
/// [`RenderCachePanelState::limit_bytes`] (already clamped when
/// set through the setter/sync, returned as-is if a caller
/// hand-set the field out of range); and `enabled` verbatim
/// from [`RenderCachePanelState::enabled`].
///
/// Lossy edges, by design: a non-UTF-8 directory path comes back
/// with replacement characters (the settings side stores
/// strings), and a state synced from a `None` settings directory
/// reads back as `Some(<resolved default path>)` — writing that
/// back through `Settings::set_render_cache_dir` materializes
/// the default as an explicit override string.
pub fn settings_values_for_sync(state: &RenderCachePanelState) -> (Option<String>, u64, bool) {
    let dir = if state.dir.as_os_str().is_empty() {
        None
    } else {
        Some(state.dir.to_string_lossy().into_owned())
    };
    (dir, state.limit_bytes, state.enabled)
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the render-cache panel into `ui`: location, size label
/// (with a Refresh button, since the snapshot is cached), the
/// cache-entries line (entry count and payload total against the
/// limit, from the cached [`RenderCachePanelState::entry_stats`]
/// snapshot refreshed with the size), the
/// largest-extensions breakdown lines under the size (when scanned;
/// top five, via [`largest_extensions_label`] over the cached
/// breakdown snapshot `extension_stats`, refreshed with the size
/// snapshot — see [`RenderCachePanelState::extension_breakdown`]
/// for the explicit-walk variant), an editable
/// GiB size-limit field, the over-limit warning, the Clear button
/// (which really clears; see [`RenderCachePanelState::clear`]), the
/// Evict button (which evicts the oldest files to fit the limit;
/// see [`RenderCachePanelState::plan_and_maybe_evict`]), and the
/// Show folder button (which reveals the cache directory in the OS
/// file explorer; see [`reveal_in_file_explorer`]). The outcome of
/// the last clear, eviction, or reveal is shown under the buttons.
///
/// Lazy scan (T848): the first render calls
/// [`RenderCachePanelState::ensure_scanned`] before reading the size
/// label or the over-limit flag, so the one directory walk happens
/// when the panel is actually shown — never at construction/startup,
/// and never again per frame ([`render_render_cache_panel`] inherits
/// this by delegating here).
pub fn render_cache_panel(ui: &mut Ui, state: &mut RenderCachePanelState) {
    state.ensure_scanned();
    ui.label(RichText::new("Render cache").strong());
    ui.label(format!("Location: {}", state.dir.display()));

    ui.horizontal(|ui| {
        ui.label(format!("Size: {}", state.size_label()));
        if ui.button("Refresh").clicked() {
            state.refresh_size();
        }
    });

    // Cache entries under the size, from the cached entry-stats
    // snapshot refreshed alongside the size snapshot — no per-frame
    // walk. `unknown` only on a hand-populated size snapshot with
    // no entry cache (the ensure_scanned above normally populates
    // it via refresh_size, missing/empty dirs scanning as zeros).
    ui.label(format!("Entries: {}", state.entry_stats_label()));

    // Largest extensions under the size, only once scanned (the
    // ensure_scanned above makes that the usual case here), from
    // the cached breakdown snapshot refreshed alongside the size
    // snapshot — no per-frame walk. An empty/missing cache (or a
    // hand-populated size snapshot with no breakdown cache) yields
    // no lines.
    if state.is_scanned() {
        if let Some(stats) = &state.extension_stats {
            let label = largest_extensions_label(stats, 5);
            if !label.is_empty() {
                for line in label.lines() {
                    ui.label(line);
                }
            }
        }
    }

    ui.horizontal(|ui| {
        ui.label("Size limit (GiB):");
        let mut limit_gib = state.limit_gib();
        if ui.add(DragValue::new(&mut limit_gib).speed(1.0)).changed() {
            state.set_limit_gib(limit_gib);
        }
        ui.label(format_bytes(state.limit_bytes));
    });

    if state.over_limit() {
        ui.label(RichText::new("Cache is over its size limit.").color(Color32::RED));
    }

    ui.horizontal(|ui| {
        if ui.button("Clear cache").clicked() {
            let _ = state.clear();
        }
        if ui.button("Evict to size limit").clicked() {
            let _ = state.plan_and_maybe_evict(false);
        }
        if ui.button("Show folder").clicked() {
            match reveal_in_file_explorer(&state.dir) {
                Ok(()) => {
                    let message = format!(
                        "Opened {} in the file explorer.",
                        state.dir.display()
                    );
                    state.last_error = None;
                    state.last_message = Some(message);
                }
                Err(error) => {
                    state.last_message = None;
                    state.last_error = Some(error);
                }
            }
        }
    });

    if let Some(message) = &state.last_message {
        ui.label(message.as_str());
    }
    if let Some(error) = &state.last_error {
        ui.label(RichText::new(error.as_str()).color(Color32::RED));
    }
}

/// Alias of [`render_cache_panel`] under the `render_*_panel` naming
/// used by the sibling panel modules.
pub fn render_render_cache_panel(ui: &mut Ui, state: &mut RenderCachePanelState) {
    render_cache_panel(ui, state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel-render-cache-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn write_file(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(path, contents).expect("write test file");
    }

    /// Symlink creation needs privileges on some Windows setups;
    /// tests treat failure as "guard untestable here" and still
    /// assert the non-link behavior.
    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link).is_ok();
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (target, link);
            false
        }
    }

    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(target, link).is_ok();
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn cache_dir_env_var_names_the_override() {
        assert_eq!(RENDER_CACHE_DIR_ENV, "OPENREEL_RENDER_CACHE_DIR");
        assert_eq!(LOCAL_APP_DATA_ENV, "LOCALAPPDATA");
    }

    #[test]
    fn default_cache_dir_label_is_non_empty_default_display() {
        // T2131: the label is render_cache_dir()'s display string.
        let label = default_cache_dir_label();
        assert!(!label.is_empty());
        assert_eq!(label, render_cache_dir().display().to_string());
    }

    #[test]
    fn cache_dir_is_default_matches_only_the_default_dir() {
        // T2131: true for the default itself, false for any other
        // (here, tempdir) directory. Pure equality — neither path
        // needs to exist.
        assert!(cache_dir_is_default(&render_cache_dir()));
        assert!(!cache_dir_is_default(&temp_dir("default-label")));
    }

    #[test]
    fn resolver_env_override_wins_verbatim() {
        // No OpenEditor/render-cache suffix is appended to the override.
        assert_eq!(
            resolve_render_cache_dir(Some("/scratch/cache"), Some("/appdata"), Some("/xdg"), Some("/home/u")),
            PathBuf::from("/scratch/cache")
        );
        // Blank/whitespace overrides count as unset.
        assert_eq!(
            resolve_render_cache_dir(Some("  "), Some("/appdata"), None, None),
            PathBuf::from("/appdata").join("OpenEditor").join("render-cache")
        );
        assert_eq!(
            resolve_render_cache_dir(Some(""), None, Some("/xdg"), None),
            PathBuf::from("/xdg").join("OpenEditor").join("render-cache")
        );
    }

    #[test]
    fn resolver_defaults_to_local_appdata_openeditor_render_cache() {
        assert_eq!(
            resolve_render_cache_dir(None, Some("/Users/u/AppData/Local"), None, None),
            PathBuf::from("/Users/u/AppData/Local")
                .join("OpenEditor")
                .join("render-cache")
        );
        // LOCALAPPDATA beats the XDG and HOME fallbacks.
        assert_eq!(
            resolve_render_cache_dir(None, Some("/appdata"), Some("/xdg"), Some("/home/u")),
            PathBuf::from("/appdata").join("OpenEditor").join("render-cache")
        );
    }

    #[test]
    fn resolver_fallbacks_when_local_appdata_is_missing() {
        assert_eq!(
            resolve_render_cache_dir(None, None, Some("/xdg-cache"), Some("/home/u")),
            PathBuf::from("/xdg-cache").join("OpenEditor").join("render-cache")
        );
        assert_eq!(
            resolve_render_cache_dir(None, None, None, Some("/home/u")),
            PathBuf::from("/home/u")
                .join(".cache")
                .join("OpenEditor")
                .join("render-cache")
        );
        assert_eq!(
            resolve_render_cache_dir(None, None, None, None),
            PathBuf::from(".cache").join("OpenEditor").join("render-cache")
        );
    }

    #[test]
    fn resolver_ignores_relative_xdg_cache_home() {
        // Audit §5.2 / XDG basedir spec: a relative XDG_CACHE_HOME
        // counts as unset — it must fall through to the next root
        // ($HOME/.cache/...), never silently anchor to the CWD.
        for relative in [
            "relative-cache",
            "./relative-cache",
            "../relative-cache",
            "cache/xdg",
            "  relative-cache  ",
        ] {
            assert_eq!(
                resolve_render_cache_dir(None, None, Some(relative), Some("/home/u")),
                PathBuf::from("/home/u")
                    .join(".cache")
                    .join("OpenEditor")
                    .join("render-cache"),
                "relative XDG_CACHE_HOME {relative:?} falls through to HOME"
            );
        }
        // With no HOME either, the fallthrough lands on the
        // CWD-relative root 5 — still not the relative XDG value.
        assert_eq!(
            resolve_render_cache_dir(None, None, Some("relative-cache"), None),
            PathBuf::from(".cache").join("OpenEditor").join("render-cache")
        );
        // An absolute XDG_CACHE_HOME still wins over HOME (the
        // "/xdg-cache" literal is absolute on unix and
        // root-anchored on Windows, so it counts either way).
        assert_eq!(
            resolve_render_cache_dir(None, None, Some("/xdg-cache"), Some("/home/u")),
            PathBuf::from("/xdg-cache").join("OpenEditor").join("render-cache")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_cache_dir_mode_0700_creates_owner_only_tree_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let base = temp_dir("ensure-mode");
        let app_dir = base.join("OpenEditor");
        let cache = app_dir.join("render-cache");

        ensure_cache_dir_mode_0700(&cache).expect("create cache tree");
        assert!(cache.is_dir());
        // Every directory this call created (the leaf and its
        // newly-created parent) is owner-only: 0o700, subject only
        // to umask, which cannot widen it.
        for dir in [&app_dir, &cache] {
            let mode = std::fs::metadata(dir)
                .expect("stat created dir")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "{} should be 0700", dir.display());
        }
        // Idempotent: a second call on the existing tree is Ok
        // and leaves the mode as it was.
        ensure_cache_dir_mode_0700(&cache).expect("existing cache tree is Ok");
        assert!(cache.is_dir());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(unix))]
    #[test]
    fn ensure_cache_dir_mode_0700_creates_dir_on_non_unix() {
        // Non-unix smoke test: plain create_dir_all semantics (the
        // mode is unix-only; Windows inherits the per-user ACL).
        let base = temp_dir("ensure-mode");
        let cache = base.join("OpenEditor").join("render-cache");

        ensure_cache_dir_mode_0700(&cache).expect("create cache tree");
        assert!(cache.is_dir(), "the cache directory was created");
        // Idempotent, like create_dir_all.
        ensure_cache_dir_mode_0700(&cache).expect("existing cache tree is Ok");
        assert!(cache.is_dir());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dir_size_counts_nested_files_recursively() {
        let base = temp_dir("size");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc"); // 3
        write_file(&cache.join("sub").join("b.bin"), b"defg"); // 4
        write_file(&cache.join("sub").join("deep").join("c.frm"), b"hijkl"); // 5

        assert_eq!(dir_size_bytes(&cache), 12);
        let stats = dir_stats(&cache);
        assert_eq!(stats.bytes, 12);
        assert_eq!(stats.files, 3);
        assert_eq!(stats.total_bytes(), 12);
        assert_eq!(stats.file_count(), 3);
        assert_eq!(cache_stats(&cache), stats);
        assert_eq!(directory_size_bytes(&cache), 12);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dir_size_empty_missing_and_file_root() {
        let base = temp_dir("size-empty");
        let cache = base.join("cache");
        std::fs::create_dir_all(&cache).expect("create empty cache dir");

        assert_eq!(dir_size_bytes(&cache), 0);
        assert_eq!(dir_stats(&cache).files, 0);
        // Missing paths (and a missing parent chain) contribute zero.
        assert_eq!(dir_size_bytes(&base.join("nope")), 0);
        assert_eq!(dir_stats(&base.join("nope").join("deeper")), CacheStats::default());
        // A regular file as the root reports its own length.
        let lone = base.join("lone.frm");
        write_file(&lone, b"1234567");
        assert_eq!(dir_size_bytes(&lone), 7);
        assert_eq!(dir_stats(&lone).files, 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dir_size_does_not_follow_symlinks() {
        let base = temp_dir("size-links");
        let cache = base.join("cache");
        let outside = base.join("outside");
        write_file(&cache.join("real.txt"), b"abc"); // 3 bytes, the only counted file
        write_file(&outside.join("target.txt"), b"target-bytes"); // 12 bytes, outside the cache
        write_file(&outside.join("inner").join("deep.txt"), b"deep-bytes!!"); // 12 more

        let file_link = try_symlink_file(&outside.join("target.txt"), &cache.join("link.txt"));
        let dir_link = try_symlink_dir(&outside, &cache.join("linkdir"));

        let stats = dir_stats(&cache);
        assert_eq!(stats.bytes, 3, "only the real file counts (links: file={file_link}, dir={dir_link})");
        assert_eq!(stats.files, 1);
        if file_link {
            // Even as the root, a symlink is not followed.
            assert_eq!(dir_size_bytes(&cache.join("link.txt")), 0);
        }
        if dir_link {
            assert_eq!(dir_size_bytes(&cache.join("linkdir")), 0);
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_dry_run_reports_without_deleting() {
        let base = temp_dir("clear-dry");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc");
        write_file(&cache.join("sub").join("b.bin"), b"defg");

        // dry_run defaults to true in tests: nothing is removed.
        let report = clear_cache_contents(&cache, true).expect("dry-run clear");
        assert!(report.dry_run);
        assert_eq!(report.bytes, 7);
        assert_eq!(report.files, 2);
        assert_eq!(report.entries_removed, 0);
        let result = clear_render_cache_contents(&cache, true);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), report);

        assert!(cache.join("a.txt").exists(), "dry run must not delete");
        assert!(cache.join("sub").join("b.bin").exists(), "dry run must not delete");
        assert_eq!(dir_size_bytes(&cache), 7);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_removes_contents_but_keeps_the_directory() {
        let base = temp_dir("clear-real");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc");
        write_file(&cache.join("sub").join("deep").join("b.bin"), b"defg");

        let report = clear_cache_contents(&cache, false).expect("real clear");
        assert!(!report.dry_run);
        assert_eq!(report.bytes, 7);
        assert_eq!(report.files, 2);
        assert_eq!(report.entries_removed, 2, "one file + one subdirectory");

        assert!(cache.is_dir(), "the cache directory itself survives");
        assert!(!cache.join("a.txt").exists());
        assert!(!cache.join("sub").exists());
        assert_eq!(dir_size_bytes(&cache), 0);

        // Clearing an already-empty cache is a zero report, not an error.
        let again = clear_cache_contents(&cache, false).expect("second clear");
        assert_eq!(
            again,
            ClearReport { bytes: 0, files: 0, entries_removed: 0, dry_run: false }
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_missing_directory_is_an_all_zero_report() {
        let missing = temp_dir("clear-missing").join("cache");
        for dry_run in [true, false] {
            let report = clear_cache_contents(&missing, dry_run).expect("missing dir clears clean");
            assert_eq!(
                report,
                ClearReport { bytes: 0, files: 0, entries_removed: 0, dry_run }
            );
        }
        assert!(!missing.exists(), "a clear must not create the directory");
    }

    #[test]
    fn clear_refuses_empty_root_and_non_directory_paths() {
        for dry_run in [true, false] {
            let empty = clear_cache_contents(Path::new(""), dry_run)
                .expect_err("empty path is refused");
            assert_eq!(empty.kind(), std::io::ErrorKind::InvalidInput);
            let dot = clear_cache_contents(Path::new("."), dry_run)
                .expect_err("current directory is refused");
            assert_eq!(dot.kind(), std::io::ErrorKind::InvalidInput);
            let root = clear_cache_contents(Path::new("/"), dry_run)
                .expect_err("filesystem root is refused");
            assert_eq!(root.kind(), std::io::ErrorKind::InvalidInput);
        }

        let base = temp_dir("clear-refused");
        let file = base.join("not-a-dir");
        write_file(&file, b"x");
        let error = clear_cache_contents(&file, false).expect_err("a file is not a cache dir");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(file.exists(), "a refused clear touches nothing");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_refuses_a_symlinked_root_and_unlinks_inner_links() {
        let base = temp_dir("clear-links");
        let cache = base.join("cache");
        let outside = base.join("outside");
        write_file(&cache.join("real.txt"), b"abc");
        write_file(&outside.join("keep.txt"), b"keep me");

        let dir_link = try_symlink_dir(&outside, &cache.join("linkdir"));
        let file_link = try_symlink_file(&outside.join("keep.txt"), &cache.join("link.txt"));

        // A symlinked cache root is refused outright (both modes).
        if dir_link {
            let root_link = base.join("cache-link");
            if try_symlink_dir(&cache, &root_link) {
                for dry_run in [true, false] {
                    let error = clear_cache_contents(&root_link, dry_run)
                        .expect_err("symlinked cache root is refused");
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
                }
                assert!(cache.join("real.txt").exists(), "refusal must not delete through the link");
            }
        }

        let report = clear_cache_contents(&cache, false).expect("clear with inner links");
        assert_eq!(report.bytes, 3, "linked target bytes are not counted");
        assert_eq!(report.files, 1);
        assert!(!cache.join("real.txt").exists());
        assert!(outside.join("keep.txt").exists(), "link targets are never touched");
        if file_link {
            assert!(
                std::fs::symlink_metadata(cache.join("link.txt")).is_err(),
                "the file link itself is removed"
            );
        }
        if dir_link {
            assert!(
                std::fs::symlink_metadata(cache.join("linkdir")).is_err(),
                "the directory link itself is removed"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn format_bytes_scales_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(20 * GIB_BYTES), "20.0 GiB");
        assert_eq!(format_bytes(1024 * GIB_BYTES), "1.0 TiB");
        assert!(format_bytes(u64::MAX).ends_with(" PiB"), "huge totals cap at PiB: {}", format_bytes(u64::MAX));
    }

    #[test]
    fn limit_clamps_to_the_shared_range() {
        assert_eq!(MIN_LIMIT_BYTES, 512 * 1024 * 1024);
        assert_eq!(DEFAULT_LIMIT_BYTES, 20 * 1024 * 1024 * 1024);
        assert_eq!(MAX_LIMIT_BYTES, 2 * 1024 * 1024 * 1024 * 1024);
        assert_eq!(MIN_CAP_BYTES, MIN_LIMIT_BYTES);
        assert_eq!(DEFAULT_CAP_BYTES, DEFAULT_LIMIT_BYTES);
        assert_eq!(MAX_CAP_BYTES, MAX_LIMIT_BYTES);

        assert_eq!(clamp_limit_bytes(0), MIN_LIMIT_BYTES);
        assert_eq!(clamp_limit_bytes(1), MIN_LIMIT_BYTES);
        assert_eq!(clamp_limit_bytes(600_000_000), 600_000_000);
        assert_eq!(clamp_limit_bytes(DEFAULT_LIMIT_BYTES), DEFAULT_LIMIT_BYTES);
        assert_eq!(clamp_limit_bytes(u64::MAX), MAX_LIMIT_BYTES);
    }

    #[test]
    fn state_scans_refreshes_limits_and_clears() {
        let base = temp_dir("state");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc");
        write_file(&cache.join("sub").join("b.bin"), b"defg");

        let mut state = RenderCachePanelState::new(&cache);
        assert_eq!(state.dir, cache);
        assert_eq!(state.limit_bytes, DEFAULT_LIMIT_BYTES);
        assert_eq!(state.limit_gib(), 20);
        // T848: construction is lazy — no scan yet, size unknown
        // (not zero), and unknown is not over the limit.
        assert!(!state.is_scanned());
        assert_eq!(state.size_bytes, None);
        assert_eq!(state.file_count, None);
        assert_eq!(state.size_label(), "unknown");
        assert!(!state.over_limit());
        // First explicit scan populates the snapshot (the panel render
        // path does this automatically via ensure_scanned).
        state.ensure_scanned();
        assert!(state.is_scanned());
        assert_eq!(state.size_bytes, Some(7));
        assert_eq!(state.file_count, Some(2));
        assert_eq!(state.size_label(), "7 B (2 files)");
        assert!(!state.over_limit());
        assert_eq!(state.last_message, None);
        assert_eq!(state.last_error, None);

        // The snapshot is cached: new files are invisible until refresh,
        // and a shrunk limit is clamped and can flag over-limit.
        write_file(&cache.join("c.txt"), b"h");
        assert_eq!(state.size_bytes, Some(7), "stale snapshot until refresh");
        assert_eq!(state.refresh_size(), 8);
        assert_eq!(state.size_label(), "8 B (3 files)");
        assert_eq!(state.set_limit_bytes(0), MIN_LIMIT_BYTES);
        assert_eq!(state.set_limit_gib(50), 50 * GIB_BYTES);
        assert_eq!(state.limit_gib(), 50);
        state.size_bytes = Some(MAX_LIMIT_BYTES + 1);
        assert!(state.over_limit());
        state.refresh_size();

        // A custom-limit constructor clamps the same way (and is lazy too).
        let custom = RenderCachePanelState::with_limit_bytes(&cache, 1);
        assert_eq!(custom.limit_bytes, MIN_LIMIT_BYTES);
        assert!(!custom.is_scanned());
        assert_eq!(custom.size_bytes, None);

        let report = state.clear().expect("state clear");
        assert!(!report.dry_run);
        assert_eq!(report.bytes, 8);
        assert_eq!(state.size_bytes, Some(0));
        assert_eq!(state.file_count, Some(0));
        assert_eq!(state.size_label(), "0 B (0 files)");
        assert_eq!(state.last_message.as_deref(), Some("Cleared 8 B from the render cache."));
        assert_eq!(state.last_error, None);
        assert!(!cache.join("a.txt").exists());
        assert!(cache.is_dir());

        // A refused clear (no longer a directory) records an error and
        // still refreshes the snapshot from disk.
        std::fs::remove_dir(&cache).expect("remove now-empty cache dir");
        write_file(&cache, b"z");
        assert!(state.clear().is_err());
        assert!(state.last_error.is_some());
        assert_eq!(state.last_message, None);
        assert_eq!(state.size_bytes, Some(1), "snapshot refreshed to the blocking file");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn constructors_are_lazy_until_ensure_scanned() {
        // T848: no constructor may walk the directory — the populated
        // tempdir's size stays unknown until an explicit first scan.
        let base = temp_dir("lazy");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc"); // 3
        write_file(&cache.join("sub").join("b.bin"), b"defg"); // 4

        let mut state = RenderCachePanelState::new(&cache);
        assert!(!state.is_scanned());
        assert_eq!(state.size_bytes, None);
        assert_eq!(state.file_count, None);
        assert_eq!(state.size_label(), "unknown");
        // Unknown is not over the limit, even under a tiny limit...
        state.limit_bytes = 1;
        assert!(!state.over_limit(), "unscanned size cannot be over");

        // ...but the first ensure_scanned populates and now flags it.
        assert_eq!(state.ensure_scanned(), 7);
        assert!(state.is_scanned());
        assert_eq!(state.size_bytes, Some(7));
        assert_eq!(state.file_count, Some(2));
        assert!(state.over_limit());

        // ensure_scanned is cached: new files stay invisible to it
        // (no per-call rescan) until an explicit refresh.
        write_file(&cache.join("c.txt"), b"h");
        assert_eq!(state.ensure_scanned(), 7, "cached snapshot, no rescan");
        assert_eq!(state.size_bytes, Some(7));
        assert_eq!(state.refresh_size(), 8);
        assert_eq!(state.size_label(), "8 B (3 files)");

        // with_limit_bytes and Default take the same lazy path
        // (Default delegates to with_default_dir -> new).
        let custom = RenderCachePanelState::with_limit_bytes(&cache, 0);
        assert_eq!(custom.limit_bytes, MIN_LIMIT_BYTES);
        assert!(!custom.is_scanned());
        assert_eq!(custom.size_bytes, None);
        let defaulted = RenderCachePanelState::default();
        assert_eq!(defaulted.dir, render_cache_dir());
        assert!(!defaulted.is_scanned());
        assert_eq!(defaulted.size_bytes, None);

        // A missing directory is likewise unscanned at construction,
        // then scans as a real zero (distinct from unknown).
        let missing = RenderCachePanelState::new(base.join("nope"));
        assert!(!missing.is_scanned());
        let mut missing = missing;
        assert_eq!(missing.ensure_scanned(), 0);
        assert_eq!(missing.size_bytes, Some(0));
        assert_eq!(missing.file_count, Some(0));
        assert_eq!(missing.size_label(), "0 B (0 files)");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_on_unscanned_state_populates_zero_snapshot() {
        // T848: clearing needs no prior scan — the clear itself
        // walks/reports, and the success snapshot becomes Some(0).
        let base = temp_dir("lazy-clear");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc");

        let mut state = RenderCachePanelState::new(&cache);
        assert!(!state.is_scanned());
        let report = state.clear().expect("clear unscanned state");
        assert_eq!(report.bytes, 3);
        assert!(state.is_scanned());
        assert_eq!(state.size_bytes, Some(0));
        assert_eq!(state.file_count, Some(0));
        assert_eq!(state.size_label(), "0 B (0 files)");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_from_settings_sets_trimmed_dir_clamped_limit_and_enabled() {
        // T2007 fixtures: plain paths only — sync is pure
        // assignment (no walk, no creation), so the directories
        // need not exist.
        let base = temp_dir("sync-settings");
        let cache = base.join("cache");
        let other = base.join("other-cache");

        // Fresh states default to enabled (the settings default),
        // whatever constructor built them.
        assert!(RenderCachePanelState::new(&cache).enabled);
        assert!(RenderCachePanelState::with_limit_bytes(&cache, 1).enabled);
        assert!(RenderCachePanelState::with_default_dir().enabled);
        assert!(RenderCachePanelState::default().enabled);

        let mut state = RenderCachePanelState::new(&cache);
        // A scanned snapshot belonging to the old directory...
        state.size_bytes = Some(7);
        state.file_count = Some(2);
        state.extension_stats = Some(Vec::new());

        // ...is invalidated when sync moves the directory,
        // the trimmed Some dir is stored, 0 clamps up to the
        // minimum, and enabled is stored verbatim (false).
        let padded = format!("  {}  ", other.display());
        sync_from_settings(&mut state, Some(&padded), 0, false);
        assert_eq!(state.dir, other);
        assert_eq!(state.limit_bytes, MIN_LIMIT_BYTES);
        assert_eq!(state.limit_bytes, clamp_limit_bytes(0));
        assert!(!state.enabled);
        assert_eq!(state.size_bytes, None, "snapshot invalidated on dir change");
        assert_eq!(state.file_count, None);
        assert_eq!(state.extension_stats, None);
        assert!(!other.exists(), "sync never creates the directory");

        // Re-syncing the same directory keeps a fresh snapshot,
        // clamps the top end the same way, and stores true.
        state.size_bytes = Some(3);
        state.file_count = Some(1);
        sync_from_settings(&mut state, Some(&padded), u64::MAX, true);
        assert_eq!(state.dir, other);
        assert_eq!(state.limit_bytes, MAX_LIMIT_BYTES);
        assert!(state.enabled);
        assert_eq!(state.size_bytes, Some(3), "same-dir sync keeps the snapshot");
        assert_eq!(state.file_count, Some(1));

        // An in-range limit passes through clamp_limit_bytes
        // unchanged.
        sync_from_settings(&mut state, Some(&padded), 600_000_000, true);
        assert_eq!(state.limit_bytes, 600_000_000);
    }

    #[test]
    fn sync_from_settings_none_and_blank_resolve_to_default_dir() {
        // T2007: None (the settings field's "no override") and
        // blank Some values both resolve through
        // render_cache_dir() — the helper with_default_dir uses —
        // rather than keeping the current custom directory.
        let base = temp_dir("sync-settings-default");
        let custom = base.join("custom-cache");
        let mut state = RenderCachePanelState::new(&custom);

        for dir in [None, Some(""), Some("   "), Some("\t \n")] {
            sync_from_settings(&mut state, dir, DEFAULT_LIMIT_BYTES, true);
            assert_eq!(state.dir, render_cache_dir(), "dir arg: {dir:?}");
            assert_eq!(
                state.dir,
                RenderCachePanelState::with_default_dir().dir,
                "dir arg: {dir:?}"
            );
            // Reset to the custom path so each iteration proves
            // the default resolution from a non-default start.
            state.dir = custom.clone();
        }
    }

    #[test]
    fn settings_values_for_sync_reverse_reads_state() {
        // T2007 reverse read: (dir string, limit_bytes, enabled).
        let base = temp_dir("sync-values");
        let cache = base.join("cache");
        let mut state = RenderCachePanelState::new(&cache);

        // Defaults: the constructor's dir/limit, enabled true.
        let (dir, limit, enabled) = settings_values_for_sync(&state);
        assert_eq!(dir, Some(cache.to_string_lossy().into_owned()));
        assert_eq!(limit, DEFAULT_LIMIT_BYTES);
        assert!(enabled);

        // After a sync, the reverse read reproduces the synced
        // settings shape (trimmed dir, clamped limit, enabled),
        // and feeding it into a fresh state round-trips.
        // (A temp-dir fixture path, not a literal: PathBuf
        // separators are platform-specific, so a "/tmp/..." literal
        // would not round-trip byte-for-byte on Windows.)
        let other = base.join("other-cache");
        let padded = format!("  {}  ", other.display());
        sync_from_settings(&mut state, Some(&padded), 10 * GIB_BYTES, false);
        let values = settings_values_for_sync(&state);
        let expected_dir = other.to_string_lossy().into_owned();
        assert_eq!(values.0.as_deref(), Some(expected_dir.as_str()));
        assert_eq!(values.1, 10 * GIB_BYTES);
        assert!(!values.2);

        let mut round_tripped = RenderCachePanelState::new(&base);
        sync_from_settings(
            &mut round_tripped,
            values.0.as_deref(),
            values.1,
            values.2,
        );
        assert_eq!(round_tripped.dir, state.dir);
        assert_eq!(round_tripped.limit_bytes, state.limit_bytes);
        assert_eq!(round_tripped.enabled, state.enabled);

        // An empty stored path reads back as None; limit and
        // enabled still read verbatim.
        state.dir = PathBuf::new();
        let (dir, limit, enabled) = settings_values_for_sync(&state);
        assert_eq!(dir, None);
        assert_eq!(limit, 10 * GIB_BYTES);
        assert!(!enabled);

        // Documented lossy edge: syncing None resolves to the
        // concrete default path, so the reverse read is
        // Some(<default>), not None.
        sync_from_settings(&mut state, None, DEFAULT_LIMIT_BYTES, true);
        let (dir, _, _) = settings_values_for_sync(&state);
        assert_eq!(
            dir,
            Some(render_cache_dir().to_string_lossy().into_owned())
        );
    }

    #[test]
    fn eviction_plan_under_limit_is_empty_and_missing_dir_is_zero() {
        let base = temp_dir("evict-under");
        let cache = base.join("cache");
        write_file(&cache.join("a.txt"), b"abc"); // 3
        write_file(&cache.join("sub").join("b.bin"), b"defg"); // 4

        for limit in [7_u64, 100] {
            let plan = plan_eviction(&cache, limit, 1_700_000_000);
            assert_eq!(
                plan,
                CacheEvictionPlan {
                    paths_to_delete: Vec::new(),
                    bytes_to_free: 0,
                    projected_bytes_after: 7,
                    over_limit: false,
                },
                "at/under the limit nothing is selected (limit {limit})"
            );
        }
        // Planning is pure: nothing was deleted.
        assert!(cache.join("a.txt").exists());
        assert!(cache.join("sub").join("b.bin").exists());

        // A missing directory plans as an empty, zero plan.
        assert_eq!(
            plan_eviction(&base.join("nope").join("deeper"), 10, 1_700_000_000),
            CacheEvictionPlan::default()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn eviction_plan_over_limit_selects_oldest_first_exact_paths() {
        let base = temp_dir("evict-oldest");
        let cache = base.join("cache");
        // Created oldest-to-newest (and named alphabetically, so the
        // expectation also holds on filesystems with coarse mtime
        // granularity where the three writes share one timestamp):
        // evicting two of the three 10-byte files fits a 10-byte limit.
        write_file(&cache.join("a-oldest.frm"), b"aaaaaaaaaa");
        write_file(&cache.join("b-middle.frm"), b"bbbbbbbbbb");
        write_file(&cache.join("sub").join("c-newest.frm"), b"cccccccccc");

        let plan = plan_eviction(&cache, 10, 1_700_000_000);
        assert_eq!(
            plan.paths_to_delete,
            vec![cache.join("a-oldest.frm"), cache.join("b-middle.frm")],
            "oldest first, stopping as soon as the projection fits"
        );
        assert_eq!(plan.bytes_to_free, 20);
        assert_eq!(plan.projected_bytes_after, 10);
        assert!(plan.over_limit);
        // Planning alone deletes nothing.
        assert!(cache.join("a-oldest.frm").exists());
        assert!(cache.join("b-middle.frm").exists());
        assert!(cache.join("sub").join("c-newest.frm").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn eviction_plan_sorts_by_mtime_then_size_desc_then_path() {
        // The standard library cannot set file mtimes, so the
        // ordering core is exercised directly with fabricated
        // timestamps (the walk feeding it is covered by the
        // tempdir tests).
        let base = temp_dir("evict-sort");
        let candidate =
            |name: &str, size: u64, mtime_secs: u64, mtime_nanos: u32| EvictionCandidate {
                path: base.join(name),
                size,
                mtime_secs,
                mtime_nanos,
            };
        let plan = build_eviction_plan(
            vec![
                candidate("a-newest.frm", 100, 300, 0),
                candidate("a-old-small.frm", 5, 100, 0),
                candidate("z-old-big.frm", 50, 100, 0),
                candidate("m-old-big.frm", 50, 100, 0),
                candidate("b-newer-nanos.frm", 7, 100, 1),
            ],
            107,
        );
        // Total 212. Order: mtime asc (100-nanos0 group, then
        // 100-nanos1, then 300); within one mtime, size desc —
        // the two 50-byte files before the 5-byte one despite its
        // alphabetically-first path — then path asc (m before z).
        // Accumulating 50 + 50 stays over the limit until the
        // small 5-byte file brings the projection to exactly 107.
        assert_eq!(
            plan.paths_to_delete,
            vec![
                base.join("m-old-big.frm"),
                base.join("z-old-big.frm"),
                base.join("a-old-small.frm"),
            ]
        );
        assert_eq!(plan.bytes_to_free, 105);
        assert_eq!(plan.projected_bytes_after, 107);
        assert!(plan.over_limit);
    }

    #[test]
    fn execute_eviction_dry_run_deletes_nothing() {
        let base = temp_dir("evict-dry");
        let cache = base.join("cache");
        write_file(&cache.join("a.frm"), b"aaaaaaaaaa");
        write_file(&cache.join("b.frm"), b"bbbbbbbbbb");
        write_file(&cache.join("c.frm"), b"cccccccccc");

        let plan = plan_eviction(&cache, 10, 1_700_000_000);
        let report = execute_eviction(&plan, true).expect("dry-run eviction");
        assert_eq!(
            report,
            EvictionReport { bytes: 20, files: 2, errors: 0, dry_run: true }
        );
        assert_eq!(report.bytes, plan.bytes_to_free);
        assert!(cache.join("a.frm").exists(), "dry run must not delete");
        assert!(cache.join("b.frm").exists(), "dry run must not delete");
        assert!(cache.join("c.frm").exists());
        assert_eq!(dir_size_bytes(&cache), 30);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn execute_eviction_deletes_only_planned_files() {
        let base = temp_dir("evict-execute");
        let cache = base.join("cache");
        write_file(&cache.join("a.frm"), b"aaaaaaaaaa");
        write_file(&cache.join("b.frm"), b"bbbbbbbbbb");
        write_file(&cache.join("sub").join("c.frm"), b"cccccccccc");

        let plan = plan_eviction(&cache, 10, 1_700_000_000);
        assert_eq!(plan.paths_to_delete.len(), 2);
        // A file appearing after planning is outside the plan and
        // must survive execution untouched.
        write_file(&cache.join("late.frm"), b"late");

        let report = execute_eviction(&plan, false).expect("real eviction");
        assert_eq!(
            report,
            EvictionReport { bytes: 20, files: 2, errors: 0, dry_run: false }
        );
        assert!(!cache.join("a.frm").exists(), "planned file deleted");
        assert!(!cache.join("b.frm").exists(), "planned file deleted");
        assert!(cache.join("sub").join("c.frm").exists(), "unplanned newest file intact");
        assert!(cache.join("late.frm").exists(), "post-plan file intact");
        assert!(cache.is_dir());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn eviction_plan_and_execute_exclude_symlinks() {
        let base = temp_dir("evict-links");
        let cache = base.join("cache");
        let outside = base.join("outside");
        write_file(&cache.join("a-real.frm"), b"aaaaaaaaaa"); // 10, oldest real file
        write_file(&cache.join("b-real.frm"), b"bbbbbbbbbb"); // 10
        write_file(&outside.join("target.txt"), &[b't'; 100]); // 100, outside
        write_file(&outside.join("inner").join("deep.txt"), &[b'd'; 50]); // 50, outside

        let file_link = try_symlink_file(&outside.join("target.txt"), &cache.join("a-link.frm"));
        let dir_link = try_symlink_dir(&outside, &cache.join("a-linkdir"));

        // Only the two real files count (20 bytes); fitting 10 bytes
        // evicts just the oldest real file. Neither link is selected.
        let plan = plan_eviction(&cache, 10, 1_700_000_000);
        assert_eq!(plan.paths_to_delete, vec![cache.join("a-real.frm")]);
        assert_eq!(plan.bytes_to_free, 10);
        assert_eq!(plan.projected_bytes_after, 10);
        assert!(plan.over_limit);
        if dir_link {
            // A symlinked plan root is not descended into either.
            assert_eq!(
                plan_eviction(&cache.join("a-linkdir"), 0, 1_700_000_000),
                CacheEvictionPlan::default()
            );
        }

        let report = execute_eviction(&plan, false).expect("eviction with links present");
        assert_eq!(report, EvictionReport { bytes: 10, files: 1, errors: 0, dry_run: false });
        assert!(!cache.join("a-real.frm").exists());
        assert!(cache.join("b-real.frm").exists());
        assert!(outside.join("target.txt").exists(), "link targets are never touched");
        assert!(outside.join("inner").join("deep.txt").exists());
        if file_link {
            assert!(
                std::fs::symlink_metadata(cache.join("a-link.frm")).is_ok(),
                "the unplanned link itself is left alone"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn execute_eviction_counts_missing_dirs_and_links_as_errors_without_deleting_them() {
        let base = temp_dir("evict-guards");
        let cache = base.join("cache");
        let outside = base.join("outside");
        write_file(&cache.join("real.frm"), b"real"); // 4 bytes, the one deletable path
        write_file(&cache.join("keep-dir").join("inner.txt"), b"keep");
        write_file(&outside.join("target.txt"), b"keep me");
        let file_link = try_symlink_file(&outside.join("target.txt"), &cache.join("link.frm"));

        // Hand-built plan mixing a real file with a missing path, a
        // directory, and a symlink (a missing path when link
        // creation is unavailable, so the error count is the same).
        let plan = CacheEvictionPlan {
            paths_to_delete: vec![
                cache.join("real.frm"),
                cache.join("missing.frm"),
                cache.join("keep-dir"),
                cache.join("link.frm"),
            ],
            bytes_to_free: 999,
            projected_bytes_after: 0,
            over_limit: true,
        };
        let report = execute_eviction(&plan, false).expect("guarded eviction reports, not fails");
        assert_eq!(report.bytes, 4, "only the real file's bytes were freed");
        assert_eq!(report.files, 1);
        assert_eq!(report.errors, 3, "missing + directory + symlink/missing link");
        assert!(!report.dry_run);
        assert!(!cache.join("real.frm").exists());
        assert!(cache.join("keep-dir").join("inner.txt").exists(), "directories are never deleted");
        assert!(outside.join("target.txt").exists(), "symlink targets are never touched");
        if file_link {
            assert!(
                std::fs::symlink_metadata(cache.join("link.frm")).is_ok(),
                "planned symlinks are refused, not unlinked"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn panel_plan_and_maybe_evict_dry_real_and_under_limit() {
        let base = temp_dir("evict-panel");
        let cache = base.join("cache");
        write_file(&cache.join("a.frm"), b"aaaaaaaaaa");
        write_file(&cache.join("b.frm"), b"bbbbbbbbbb");
        write_file(&cache.join("c.frm"), b"cccccccccc");

        let mut state = RenderCachePanelState::new(&cache);
        // Direct field set (as elsewhere in these tests) to use a
        // tempdir-scale limit instead of the clamped GiB range.
        state.limit_bytes = 10;
        // T848: the constructor no longer scans, so populate the
        // snapshot explicitly (plan_and_maybe_evict would refresh it
        // anyway, but this assertion is about the scanned snapshot).
        state.ensure_scanned();
        assert_eq!(state.size_bytes, Some(30));

        // Dry run: preview in last_message, nothing deleted, the
        // refreshed snapshot still describes the full cache.
        let dry = state.plan_and_maybe_evict(true).expect("dry-run evict");
        assert_eq!(dry, EvictionReport { bytes: 20, files: 2, errors: 0, dry_run: true });
        assert_eq!(
            state.last_message.as_deref(),
            Some("Dry run: would evict 2 file(s) (20 B) to bring the render cache to 10 B.")
        );
        assert_eq!(state.last_error, None);
        assert_eq!(state.size_bytes, Some(30));
        assert!(cache.join("a.frm").exists() && cache.join("b.frm").exists());

        // Real run: the two oldest files go, the snapshot refreshes.
        let real = state.plan_and_maybe_evict(false).expect("real evict");
        assert_eq!(real, EvictionReport { bytes: 20, files: 2, errors: 0, dry_run: false });
        assert_eq!(
            state.last_message.as_deref(),
            Some("Evicted 2 file(s) (20 B); render cache is now 10 B.")
        );
        assert_eq!(state.last_error, None);
        assert_eq!(state.size_bytes, Some(10));
        assert_eq!(state.file_count, Some(1));
        assert!(!cache.join("a.frm").exists() && !cache.join("b.frm").exists());
        assert!(cache.join("c.frm").exists());

        // Now within the limit: a no-op with an explanatory message.
        let noop = state.plan_and_maybe_evict(false).expect("under-limit evict");
        assert_eq!(noop, EvictionReport { bytes: 0, files: 0, errors: 0, dry_run: false });
        assert_eq!(
            state.last_message.as_deref(),
            Some("Render cache is within its size limit; nothing to evict.")
        );
        assert!(cache.join("c.frm").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn panel_renders_size_limit_and_clear_without_panicking() {
        let base = temp_dir("panel");
        let cache = base.join("cache");
        write_file(&cache.join("a.frm"), b"abc");
        let mut state = RenderCachePanelState::new(&cache);
        state.last_message = Some("Cleared 0 B from the render cache.".to_string());

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_cache_panel(ui, &mut state);
                render_render_cache_panel(ui, &mut state);
            });
        });
        // Rendering alone never clears or deletes. (T848: the first
        // render performs the lazy scan, so the snapshot is populated
        // by render time even though construction did not scan.)
        assert!(cache.join("a.frm").exists());
        assert!(state.is_scanned());
        assert_eq!(state.size_bytes, Some(3));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extension_breakdown_groups_counts_sums_and_sorts() {
        let base = temp_dir("ext-mixed");
        let cache = base.join("cache");
        write_file(&cache.join("a.mp4"), b"aaaaaaaaaa"); // 10
        write_file(&cache.join("sub").join("b.MP4"), b"bbbbb"); // 5, uppercase folds into mp4
        write_file(&cache.join("c.png"), b"ccccccc"); // 7
        write_file(&cache.join("d.txt"), b"ddd"); // 3
        write_file(&cache.join("sub").join("deep").join("e.txt"), b"eee"); // 3, txt totals 6/2
        write_file(&cache.join("f.bin"), b"ffffff"); // 6, ties txt on bytes

        // Bytes descending; the bin/txt tie at 6 bytes breaks by
        // extension ascending (bin before txt).
        assert_eq!(
            extension_breakdown(&cache),
            vec![
                ExtensionStats { extension: "mp4".to_string(), bytes: 15, files: 2 },
                ExtensionStats { extension: "png".to_string(), bytes: 7, files: 1 },
                ExtensionStats { extension: "bin".to_string(), bytes: 6, files: 1 },
                ExtensionStats { extension: "txt".to_string(), bytes: 6, files: 2 },
            ]
        );
        // The grouped sums agree with the plain dir_stats walk.
        let stats = dir_stats(&cache);
        assert_eq!(stats.bytes, 34);
        assert_eq!(stats.files, 6);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extension_breakdown_groups_no_extension_files_under_empty() {
        let base = temp_dir("ext-noext");
        let cache = base.join("cache");
        write_file(&cache.join("README"), b"abcd"); // 4, no extension
        write_file(&cache.join("sub").join("LICENSE"), b"ef"); // 2, no extension
        write_file(&cache.join("note.txt"), b"g"); // 1

        assert_eq!(
            extension_breakdown(&cache),
            vec![
                ExtensionStats { extension: String::new(), bytes: 6, files: 2 },
                ExtensionStats { extension: "txt".to_string(), bytes: 1, files: 1 },
            ]
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extension_breakdown_excludes_symlinked_files_and_dirs() {
        let base = temp_dir("ext-links");
        let cache = base.join("cache");
        let outside = base.join("outside");
        write_file(&cache.join("real.mp4"), b"abc"); // 3 bytes, the only counted file
        write_file(&outside.join("target.mp4"), b"target-bytes"); // 12 bytes, outside the cache
        write_file(&outside.join("inner").join("deep.txt"), b"deep-bytes!!"); // 12 more

        let file_link = try_symlink_file(&outside.join("target.mp4"), &cache.join("link.mp4"));
        let dir_link = try_symlink_dir(&outside, &cache.join("linkdir"));

        // Mirror dir_size_does_not_follow_symlinks: the only
        // possible group is the real file's, whether or not link
        // creation worked on this host.
        assert_eq!(
            extension_breakdown(&cache),
            vec![ExtensionStats { extension: "mp4".to_string(), bytes: 3, files: 1 }],
            "only the real file counts (links: file={file_link}, dir={dir_link})"
        );
        if file_link {
            // Even as the root, a symlinked file is skipped (0).
            assert!(extension_breakdown(&cache.join("link.mp4")).is_empty());
        }
        if dir_link {
            // A symlinked directory root is not descended into.
            assert!(extension_breakdown(&cache.join("linkdir")).is_empty());
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extension_breakdown_missing_and_empty_dir_is_empty_and_file_root_groups() {
        let base = temp_dir("ext-empty");
        let cache = base.join("cache");
        std::fs::create_dir_all(&cache).expect("create empty cache dir");

        assert!(extension_breakdown(&cache).is_empty(), "empty dir");
        // Missing paths (and a missing parent chain) contribute nothing.
        assert!(extension_breakdown(&base.join("nope")).is_empty());
        assert!(extension_breakdown(&base.join("nope").join("deeper")).is_empty());
        // A regular file as the root reports its own group,
        // lowercased, mirroring dir_stats' file-root rule.
        let lone = base.join("lone.FRM");
        write_file(&lone, b"1234567");
        assert_eq!(
            extension_breakdown(&lone),
            vec![ExtensionStats { extension: "frm".to_string(), bytes: 7, files: 1 }]
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn largest_extensions_label_formats_and_truncates() {
        let stats = vec![
            ExtensionStats { extension: "mp4".to_string(), bytes: 1_288_490_189, files: 34 },
            ExtensionStats { extension: "png".to_string(), bytes: 2048, files: 2 },
            ExtensionStats { extension: String::new(), bytes: 3, files: 1 },
            ExtensionStats { extension: "txt".to_string(), bytes: 512, files: 1 },
        ];

        assert_eq!(
            largest_extensions_label(&stats, 10),
            "mp4: 1.2 GiB (34)\npng: 2.0 KiB (2)\n(no extension): 3 B (1)\ntxt: 512 B (1)"
        );
        // Truncation keeps the first max_rows lines, in slice order.
        assert_eq!(
            largest_extensions_label(&stats, 2),
            "mp4: 1.2 GiB (34)\npng: 2.0 KiB (2)"
        );
        assert_eq!(largest_extensions_label(&stats, 1), "mp4: 1.2 GiB (34)");
        // Zero rows (and an empty slice) label as "".
        assert_eq!(largest_extensions_label(&stats, 0), "");
        assert_eq!(largest_extensions_label(&[], 5), "");
        assert_eq!(largest_extensions_label(&[], 0), "");
    }

    #[test]
    fn panel_extension_breakdown_walks_regardless_of_scan_state() {
        // T848: the panel method is an explicit walk delegating to
        // the free fn — it works on an unscanned state and does not
        // populate the cached size snapshot.
        let base = temp_dir("ext-panel");
        let cache = base.join("cache");
        write_file(&cache.join("a.mp4"), b"abc"); // 3
        write_file(&cache.join("sub").join("b.png"), b"de"); // 2

        let mut state = RenderCachePanelState::new(&cache);
        assert!(!state.is_scanned());
        assert_eq!(state.extension_stats, None);
        let expected = vec![
            ExtensionStats { extension: "mp4".to_string(), bytes: 3, files: 1 },
            ExtensionStats { extension: "png".to_string(), bytes: 2, files: 1 },
        ];
        assert_eq!(state.extension_breakdown(), expected);
        assert_eq!(state.extension_breakdown(), extension_breakdown(&cache));
        // The explicit walk leaves the lazy snapshots untouched.
        assert!(!state.is_scanned());
        assert_eq!(state.size_bytes, None);
        assert_eq!(state.file_count, None);
        assert_eq!(state.extension_stats, None);
        // refresh_size (the scan path) populates the cached
        // breakdown the panel UI labels from, matching the method.
        assert_eq!(state.refresh_size(), 5);
        assert_eq!(state.extension_stats.as_deref(), Some(expected.as_slice()));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn reveal_missing_path_errors_naming_it_without_spawning() {
        // Only the existence-guard path is exercised against the real
        // fn: the spawn is cfg(not(test))-gated, and the guard also
        // returns before any command is built, so no file manager can
        // be launched from here. Success-path coverage is the pure
        // builder tests below instead.
        let missing = temp_dir("reveal-missing").join("nope").join("cache");
        assert!(!missing.exists(), "precondition: the path is missing");
        let error = reveal_in_file_explorer(&missing)
            .expect_err("a missing path cannot be revealed");
        assert!(
            error.contains(&missing.display().to_string()),
            "the error names the path: {error}"
        );
        assert!(!missing.exists(), "the guard creates/spawns nothing");
    }

    #[cfg(windows)]
    #[test]
    fn reveal_command_windows_uses_explorer_select() {
        // On this host the Windows arm is the compiled one: explorer
        // takes a single "/select,<path>" argument. Asserted against
        // an independent literal, without spawning explorer.
        let dir = Path::new(r"C:\Users\u\AppData\Local\OpenEditor\render-cache");
        assert_eq!(
            reveal_command(dir),
            Some((
                "explorer".to_string(),
                vec![r"/select,C:\Users\u\AppData\Local\OpenEditor\render-cache".to_string()],
            ))
        );
        // A file path selects the file the same way.
        let file = Path::new(r"C:\cache\frame.frm");
        assert_eq!(
            reveal_command(file),
            Some(("explorer".to_string(), vec![r"/select,C:\cache\frame.frm".to_string()]))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reveal_command_macos_uses_open_reveal() {
        let dir = Path::new("/Users/u/Library/Caches/OpenEditor/render-cache");
        assert_eq!(
            reveal_command(dir),
            Some((
                "open".to_string(),
                vec![
                    "-R".to_string(),
                    "/Users/u/Library/Caches/OpenEditor/render-cache".to_string(),
                ],
            ))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reveal_command_linux_opens_dir_itself_and_file_parent() {
        let base = temp_dir("reveal-linux");
        let cache = base.join("cache");
        let file = cache.join("frame.frm");
        write_file(&file, b"x");

        // A directory (the panel's case) opens itself.
        assert_eq!(
            reveal_command(&cache),
            Some(("xdg-open".to_string(), vec![cache.display().to_string()]))
        );
        // An existing file opens its parent directory (xdg-open
        // cannot select a file).
        assert_eq!(
            reveal_command(&file),
            Some(("xdg-open".to_string(), vec![cache.display().to_string()]))
        );
        // A missing path (direct builder callers only; the reveal fn
        // rejects these first) falls back to parent-or-path.
        let missing = cache.join("missing.frm");
        assert_eq!(
            reveal_command(&missing),
            Some(("xdg-open".to_string(), vec![cache.display().to_string()]))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[test]
    fn reveal_command_other_platforms_is_none() {
        assert_eq!(reveal_command(Path::new("cache")), None);
    }

    // --- keyed entries (v2, migration 3.10.10) -----------------------------

    #[test]
    fn render_cache_key_v2_changes_when_source_file_changes() {
        let base = temp_dir("keyv2-source-change");
        let source = base.join("clip.mp4");
        write_file(&source, b"abc");
        let effects = [crate::effects::EffectState::default()];
        let time_bits = 1.5_f64.to_bits();

        let before = render_cache_entry_with_key(
            Path::new("frame.frm"),
            &source,
            &effects,
            320,
            240,
            time_bits,
        )
        .expect("stamp entry for an existing source");
        assert_eq!(before.version, RENDER_CACHE_ENTRY_VERSION);
        assert_eq!(before.source_len_bytes, Some(3));
        assert_eq!(
            render_cache_key_v2(&source, &effects, 320, 240, time_bits),
            before.key_v2,
            "the free key fn and the stamped entry agree"
        );
        assert!(render_cache_entry_matches(
            &before, &source, &effects, 320, 240, time_bits
        ));

        // Append bytes: the length (and usually the mtime) changes,
        // so the source fingerprint — hence the v2 key — must flip,
        // and the previously stamped entry becomes a stale miss.
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&source)
                .expect("open source for append");
            file.write_all(b"def").expect("append bytes to source");
        }
        let after = render_cache_entry_with_key(
            Path::new("frame.frm"),
            &source,
            &effects,
            320,
            240,
            time_bits,
        )
        .expect("stamp entry after source change");
        assert_eq!(after.source_len_bytes, Some(6));
        assert_ne!(before.key_v2, after.key_v2, "mtime/len change flips the key");
        assert!(
            !render_cache_entry_matches(&before, &source, &effects, 320, 240, time_bits),
            "the pre-change entry is stale after the source changed"
        );
        assert!(render_cache_entry_matches(
            &after, &source, &effects, 320, 240, time_bits
        ));

        // Dimensions and exact time bits are key components too.
        assert_ne!(
            after.key_v2,
            render_cache_key_v2(&source, &effects, 640, 240, time_bits)
        );
        assert_ne!(
            after.key_v2,
            render_cache_key_v2(&source, &effects, 320, 240, 2.5_f64.to_bits())
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn render_cache_entry_effects_param_change_is_stale_miss_on_disk_lookup() {
        let base = temp_dir("keyv2-effects-change");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let payload = cache.join("frame.frm");
        write_file(&payload, b"frame");
        let entry_path = cache.join("frame.json");
        let time_bits = 1.5_f64.to_bits();

        let base_effect = crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        };
        let stored = store_render_cache_entry_with_key(
            &entry_path,
            &payload,
            &source,
            &[base_effect.clone()],
            320,
            240,
            time_bits,
        )
        .expect("store stamps and writes the entry");
        assert_eq!(stored.version, RENDER_CACHE_ENTRY_VERSION);
        assert!(stored.key_v2.is_some(), "the store stamps the current key");
        assert_eq!(
            stored.effects_fingerprint,
            Some(crate::effects::effects_fingerprint(&[base_effect.clone()]))
        );

        // Same parameters: an exact hit returning the stored entry.
        let hit = lookup_render_cache_entry_with_key(
            &entry_path,
            &source,
            &[base_effect.clone()],
            320,
            240,
            time_bits,
        );
        assert_eq!(hit.as_ref(), Some(&stored));

        // One effects parameter changes: the fingerprint flips, so
        // the lookup is a miss — and a read-only one: the stale
        // entry stays on disk, evictable, not deleted by lookup.
        let mut brighter = base_effect.clone();
        brighter.brightness = 26.0;
        assert_ne!(
            crate::effects::effects_fingerprint(&[base_effect.clone()]),
            crate::effects::effects_fingerprint(&[brighter.clone()]),
            "precondition: the parameter change flips the fingerprint"
        );
        assert!(!render_cache_entry_matches(
            &stored, &source, &[brighter.clone()], 320, 240, time_bits
        ));
        assert_eq!(
            lookup_render_cache_entry_with_key(
                &entry_path,
                &source,
                &[brighter],
                320,
                240,
                time_bits,
            ),
            None,
            "effects change -> miss"
        );
        assert!(entry_path.exists(), "a stale entry is evictable, not auto-deleted");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_render_cache_entry_without_key_fields_is_miss_not_error() {
        let base = temp_dir("keyv2-legacy");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        // Legacy shape: only the payload path, no version/key fields.
        write_file(&entry_path, b"{\"payload_path\":\"frame.frm\"}\n");
        let time_bits = 1.5_f64.to_bits();

        let parsed: RenderCacheEntry =
            serde_json::from_str(&std::fs::read_to_string(&entry_path).expect("read legacy entry"))
                .expect("legacy entry parses with serde-default key fields");
        assert_eq!(parsed.version, 0, "no version field -> serde default 0");
        assert_eq!(parsed.payload_path, PathBuf::from("frame.frm"));
        assert_eq!(parsed.key_v2, None);
        assert_eq!(parsed.source_path, None);
        assert_eq!(parsed.effects_fingerprint, None);
        assert_eq!(parsed.width, None);
        assert_eq!(parsed.time_sec_bits, None);

        assert!(
            !render_cache_entry_matches(&parsed, &source, &[], 320, 240, time_bits),
            "a legacy entry can never be a hit"
        );
        // Disk lookup on the legacy file: a miss (`None`), not an
        // error/panic — and the file is left in place (evictable).
        assert_eq!(
            lookup_render_cache_entry_with_key(&entry_path, &source, &[], 320, 240, time_bits),
            None
        );
        assert!(entry_path.exists(), "the legacy miss does not delete the entry");

        let _ = std::fs::remove_dir_all(&base);
    }

    // --- preview frame payload store/load (v2) -----------------------------

    fn preview_effect(brightness: f32) -> crate::effects::EffectState {
        crate::effects::EffectState {
            brightness,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }
    }

    #[test]
    fn preview_frame_cache_path_names_entry_by_key_hex_and_payload_sibling() {
        let cache = Path::new("cache");
        let entry = preview_frame_cache_path(cache, 0xabc);
        // 16 lowercase hex digits, zero-padded, `.json` entry.
        assert_eq!(entry, cache.join("0000000000000abc.json"));
        assert_eq!(preview_frame_cache_path(cache, 0xabc), entry, "deterministic");
        assert_ne!(preview_frame_cache_path(cache, 0xabd), entry);
        // The payload is the entry's `.frame` sibling.
        assert_eq!(
            preview_frame_payload_path(&entry),
            cache.join("0000000000000abc.frame")
        );
        assert_eq!(
            preview_frame_payload_path(Path::new("frame.json")),
            PathBuf::from("frame.frame")
        );
        // An extensionless entry gains (not replaces) `.frame`.
        assert_eq!(
            preview_frame_payload_path(Path::new("frame")),
            PathBuf::from("frame.frame")
        );
    }

    #[test]
    fn preview_frame_store_load_roundtrip_exact_bytes() {
        let base = temp_dir("frame-roundtrip");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        // The cache chain does not exist yet: the store creates the
        // payload (and entry) parents via ensure_cache_dir_mode_0700.
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        let payload_path = preview_frame_payload_path(&entry_path);
        assert_eq!(payload_path, cache.join("frame.frame"));
        let effects = [preview_effect(25.0)];
        let rgba: Vec<u8> = (0..16u8).collect(); // 2x2 RGBA, distinct bytes

        store_preview_frame(&entry_path, &payload_path, &source, &effects, 2, 2, 1.5, &rgba)
            .expect("store preview frame");

        assert_eq!(
            std::fs::read(&payload_path).expect("read payload file"),
            rgba,
            "the payload file holds the exact rgba bytes"
        );
        assert!(entry_path.exists(), "the keyed entry sidecar was stamped");
        let entry = lookup_render_cache_entry_with_key(
            &entry_path,
            &source,
            &effects,
            2,
            2,
            1.5_f64.to_bits(),
        )
        .expect("stored entry is a keyed hit");
        assert_eq!(entry.payload_path, payload_path, "payload_path stored in the entry");
        assert_eq!(entry.width, Some(2));
        assert_eq!(entry.height, Some(2));

        assert_eq!(
            load_preview_frame(&entry_path, &source, &effects, 2, 2, 1.5).as_deref(),
            Some(rgba.as_slice()),
            "store/load roundtrip returns the exact bytes"
        );
        // A different exact time is a different key: miss.
        assert_eq!(load_preview_frame(&entry_path, &source, &effects, 2, 2, 2.5), None);

        // A truncated payload fails the exact-length check: miss.
        write_file(&payload_path, b"short");
        assert_eq!(
            load_preview_frame(&entry_path, &source, &effects, 2, 2, 1.5),
            None,
            "wrong-length payload is a miss, not partial bytes"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_frame_load_stale_after_source_append_is_none() {
        let base = temp_dir("frame-stale-source");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        let payload_path = preview_frame_payload_path(&entry_path);
        let effects = [preview_effect(25.0)];
        let rgba = [7_u8; 8]; // 2x1 RGBA

        store_preview_frame(&entry_path, &payload_path, &source, &effects, 2, 1, 0.5, &rgba)
            .expect("store preview frame");
        assert_eq!(
            load_preview_frame(&entry_path, &source, &effects, 2, 1, 0.5).as_deref(),
            Some(rgba.as_slice())
        );

        // Append a byte: length (and usually mtime) changes the
        // source fingerprint, so the stored key no longer matches.
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&source)
                .expect("open source for append");
            file.write_all(b"x").expect("append byte to source");
        }
        assert_eq!(
            load_preview_frame(&entry_path, &source, &effects, 2, 1, 0.5),
            None,
            "stale source -> miss"
        );
        assert!(entry_path.exists(), "a stale entry is evictable, not auto-deleted");
        assert!(payload_path.exists(), "a stale load deletes nothing");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_frame_load_effects_change_is_none() {
        let base = temp_dir("frame-effects-change");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        let payload_path = preview_frame_payload_path(&entry_path);
        let rgba = [9_u8; 16]; // 2x2 RGBA

        store_preview_frame(
            &entry_path,
            &payload_path,
            &source,
            &[preview_effect(25.0)],
            2,
            2,
            1.5,
            &rgba,
        )
        .expect("store preview frame");
        assert!(load_preview_frame(&entry_path, &source, &[preview_effect(25.0)], 2, 2, 1.5)
            .is_some());

        assert_ne!(
            crate::effects::effects_fingerprint(&[preview_effect(25.0)]),
            crate::effects::effects_fingerprint(&[preview_effect(26.0)]),
            "precondition: the parameter change flips the fingerprint"
        );
        assert_eq!(
            load_preview_frame(&entry_path, &source, &[preview_effect(26.0)], 2, 2, 1.5),
            None,
            "effects change -> miss"
        );
        // The miss was the effects, not corruption: the original
        // parameters still hit, and nothing was deleted.
        assert!(load_preview_frame(&entry_path, &source, &[preview_effect(25.0)], 2, 2, 1.5)
            .is_some());
        assert!(entry_path.exists() && payload_path.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_frame_store_rejects_short_rgba_overflow_and_unkeyable_source_without_writing() {
        let base = temp_dir("frame-store-rejects");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        let payload_path = preview_frame_payload_path(&entry_path);
        let effects = [preview_effect(25.0)];

        // Short rgba (3 of the required 2*2*4 = 16): Err naming the
        // lengths/dimensions/payload, and validation precedes any
        // write, so neither file appears.
        let short = store_preview_frame(
            &entry_path,
            &payload_path,
            &source,
            &effects,
            2,
            2,
            1.5,
            &[1, 2, 3],
        )
        .expect_err("short rgba is rejected");
        assert!(short.contains("rgba length 3"), "names the actual length: {short}");
        assert!(
            short.contains("width 2 * height 2 * 4 = 16"),
            "names the expected length: {short}"
        );
        assert!(
            short.contains(&payload_path.display().to_string()),
            "names the payload: {short}"
        );
        assert!(!payload_path.exists(), "rejected store writes no payload");
        assert!(!entry_path.exists(), "rejected store writes no entry");

        // Overflowing dimensions: checked multiplication, named Err.
        let overflow = store_preview_frame(
            &entry_path,
            &payload_path,
            &source,
            &effects,
            u32::MAX,
            u32::MAX,
            1.5,
            &[],
        )
        .expect_err("overflowing dimensions are rejected");
        assert!(overflow.contains("overflow"), "names the overflow: {overflow}");
        assert!(!payload_path.exists() && !entry_path.exists());

        // Unkeyable (missing) source with a correct-length frame:
        // Err naming the source, and no orphan payload/entry.
        let missing_source = base.join("nope.mp4");
        let unkeyable = store_preview_frame(
            &entry_path,
            &payload_path,
            &missing_source,
            &effects,
            2,
            2,
            1.5,
            &[0_u8; 16],
        )
        .expect_err("a missing source cannot be stamped");
        assert!(
            unkeyable.contains(&missing_source.display().to_string()),
            "names the source: {unkeyable}"
        );
        assert!(!payload_path.exists(), "unkeyable store writes no payload");
        assert!(!entry_path.exists(), "unkeyable store writes no entry");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_frame_load_legacy_entry_is_none_even_with_correct_payload() {
        let base = temp_dir("frame-legacy");
        let source = base.join("clip.mp4");
        write_file(&source, b"source-bytes");
        let cache = base.join("cache");
        let entry_path = cache.join("frame.json");
        let payload_path = preview_frame_payload_path(&entry_path);
        // A payload with exactly the right bytes exists at the spot
        // the legacy entry points at — but the legacy entry carries
        // no v2 key, so it can never be a hit.
        write_file(&payload_path, &[5_u8; 16]);
        let legacy = format!(
            "{{\"payload_path\":{}}}\n",
            serde_json::to_string(&payload_path).expect("serialize legacy payload path")
        );
        write_file(&entry_path, legacy.as_bytes());

        assert_eq!(
            load_preview_frame(&entry_path, &source, &[preview_effect(25.0)], 2, 2, 1.5),
            None,
            "legacy entry -> miss, never the payload bytes"
        );
        assert!(entry_path.exists(), "the legacy miss does not delete the entry");
        assert!(payload_path.exists(), "the legacy miss does not delete the payload");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn format_cache_bytes_scales_binary_units_and_trims_point_zero() {
        // Formatting table: exact bytes below 1 KiB, one decimal
        // otherwise, with a trailing ".0" trimmed.
        assert_eq!(format_cache_bytes(0), "0 B");
        assert_eq!(format_cache_bytes(512), "512 B");
        assert_eq!(format_cache_bytes(1023), "1023 B");
        assert_eq!(format_cache_bytes(1024), "1 KiB");
        assert_eq!(format_cache_bytes(1536), "1.5 KiB");
        assert_eq!(format_cache_bytes(1024 * 1024), "1 MiB");
        assert_eq!(format_cache_bytes(1024 * 1024 * 3 / 2), "1.5 MiB");
        assert_eq!(format_cache_bytes(20 * GIB_BYTES), "20 GiB");
        assert_eq!(format_cache_bytes(1024 * GIB_BYTES), "1 TiB");
        // Inherited from format_bytes: the largest unit is PiB.
        assert_eq!(format_cache_bytes(1024 * 1024 * GIB_BYTES), "1 PiB");
    }

    #[test]
    fn cache_stats_for_dir_counts_json_entries_and_sums_payloads() {
        let base = temp_dir("cache-stats");
        let cache = base.join("cache");
        let payload_a = cache.join("a.frame");
        let payload_b = cache.join("b.frame");
        write_file(&payload_a, &vec![0_u8; 1024]);
        write_file(&payload_b, &vec![0_u8; 512]);
        // Fake T1654 sidecars (legacy payload_path-only JSON parses
        // via the serde defaults) at the conventional
        // preview_frame_cache_path locations.
        for (key, payload) in [(1_u64, &payload_a), (2, &payload_b)] {
            let entry = preview_frame_cache_path(&cache, key);
            let json = format!(
                "{{\"payload_path\":{}}}\n",
                serde_json::to_string(payload).expect("serialize payload path")
            );
            write_file(&entry, json.as_bytes());
        }
        // An entry whose payload is gone: counts, contributes 0.
        let missing_payload = cache.join("gone.frame");
        let missing_entry = preview_frame_cache_path(&cache, 3);
        let json = format!(
            "{{\"payload_path\":{}}}\n",
            serde_json::to_string(&missing_payload).expect("serialize payload path")
        );
        write_file(&missing_entry, json.as_bytes());
        // A corrupt .json: counts as an entry, contributes 0.
        write_file(&cache.join("corrupt.json"), b"not json");
        // Ignored: non-json files (even an unreferenced payload) and
        // entries in subdirectories (the scan is top-level only).
        write_file(&cache.join("notes.txt"), &vec![9_u8; 9999]);
        write_file(&cache.join("orphan.frame"), &vec![9_u8; 7777]);
        let nested_payload = cache.join("sub").join("nested.frame");
        write_file(&nested_payload, &vec![9_u8; 8888]);
        let nested_entry = cache.join("sub").join("nested.json");
        let json = format!(
            "{{\"payload_path\":{}}}\n",
            serde_json::to_string(&nested_payload).expect("serialize payload path")
        );
        write_file(&nested_entry, json.as_bytes());

        let stats = cache_stats_for_dir(&cache, 20 * GIB_BYTES);
        assert_eq!(stats.entry_count, 4, "two good + missing-payload + corrupt");
        assert_eq!(stats.total_bytes, 1536, "payloads only, not sidecars");
        assert_eq!(stats.limit_bytes, 20 * GIB_BYTES);
        assert_eq!(cache_stats_label(&stats), "4 entries · 1.5 KiB of 20 GiB");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cache_stats_for_dir_resolves_relative_payload_path_against_dir() {
        let base = temp_dir("cache-stats-relative");
        let cache = base.join("cache");
        write_file(&cache.join("rel.frame"), &vec![0_u8; 100]);
        // Bare relative payload_path: the verbatim lookup misses
        // (no such file relative to the cwd), so the dir fallback
        // is what sizes this entry.
        write_file(&cache.join("rel.json"), b"{\"payload_path\":\"rel.frame\"}\n");

        let stats = cache_stats_for_dir(&cache, 2048);
        assert_eq!(stats.entry_count, 1);
        assert_eq!(stats.total_bytes, 100);
        // The label template never singularizes "entries".
        assert_eq!(cache_stats_label(&stats), "1 entries · 100 B of 2 KiB");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cache_stats_for_dir_missing_and_empty_dirs_are_zero() {
        let base = temp_dir("cache-stats-missing");
        let missing = cache_stats_for_dir(&base.join("nope").join("deeper"), 2048);
        assert_eq!(
            missing,
            RenderCacheStats {
                entry_count: 0,
                total_bytes: 0,
                limit_bytes: 2048,
            },
            "missing dir -> zero counts, limit passed through"
        );
        assert_eq!(cache_stats_label(&missing), "0 entries · 0 B of 2 KiB");

        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).expect("create empty cache dir");
        assert_eq!(cache_stats_for_dir(&empty, 2048), missing);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn entry_stats_snapshot_paints_counts_payload_total_and_limit() {
        // T2368: the entry stats were computed/formatted by
        // cache_stats_for_dir/cache_stats_label but never cached or
        // painted by the panel state. The snapshot now follows the
        // size/extension lifecycle: unknown pre-scan, populated by
        // refresh_size, limit edits update its `of {limit}` segment,
        // a clear zeroes it, and a dir-changing settings sync drops it.
        let base = temp_dir("entry-stats-panel");
        let cache = base.join("cache");
        let payload_a = cache.join("a.frame");
        let payload_b = cache.join("b.frame");
        write_file(&payload_a, &vec![0_u8; 1024]);
        write_file(&payload_b, &vec![0_u8; 512]);
        for (key, payload) in [(1_u64, &payload_a), (2, &payload_b)] {
            let entry = preview_frame_cache_path(&cache, key);
            let json = format!(
                "{{\"payload_path\":{}}}\n",
                serde_json::to_string(payload).expect("serialize payload path")
            );
            write_file(&entry, json.as_bytes());
        }
        // Corrupt sidecar counts as an entry with 0 payload bytes;
        // the stray text file counts in the dir size/file count
        // but in neither entry count nor payload total.
        write_file(&cache.join("corrupt.json"), b"not json");
        write_file(&cache.join("notes.txt"), b"abc");

        let mut state = RenderCachePanelState::new(&cache);
        assert_eq!(state.entry_stats, None, "lazy: no entry scan at construction");
        assert_eq!(state.entry_stats_label(), "unknown", "unscanned is unknown, not fake zeros");
        assert!(!state.is_scanned());

        state.refresh_size();
        assert_eq!(
            state.entry_stats,
            Some(RenderCacheStats {
                entry_count: 3,
                total_bytes: 1536,
                limit_bytes: DEFAULT_LIMIT_BYTES,
            })
        );
        assert_eq!(
            state.entry_stats,
            Some(cache_stats_for_dir(&cache, DEFAULT_LIMIT_BYTES))
        );
        assert_eq!(state.entry_stats_label(), "3 entries · 1.5 KiB of 20 GiB");
        assert_eq!(
            state.entry_stats_label(),
            cache_stats_label(state.entry_stats.as_ref().expect("scanned"))
        );
        // Contrast with the painted dir stats: 6 regular files in
        // the tree (2 payloads + 2 sidecars + corrupt + notes), and
        // the tree total exceeds the payload-only total.
        assert_eq!(state.file_count, Some(6));
        assert!(state.size_bytes.expect("scanned") > 1536);

        // A limit edit through the setter updates the snapshot's
        // `of {limit}` segment without a rescan.
        assert_eq!(state.set_limit_bytes(GIB_BYTES), GIB_BYTES);
        assert_eq!(
            state.entry_stats.as_ref().expect("scanned").limit_bytes,
            GIB_BYTES
        );
        assert_eq!(state.entry_stats_label(), "3 entries · 1.5 KiB of 1 GiB");

        // The snapshot is cached: a new sidecar (counted, payload
        // missing so still 0 bytes) stays invisible until refresh.
        let gone = cache.join("gone.frame");
        let json = format!(
            "{{\"payload_path\":{}}}\n",
            serde_json::to_string(&gone).expect("serialize payload path")
        );
        write_file(&preview_frame_cache_path(&cache, 3), json.as_bytes());
        state.ensure_scanned();
        assert_eq!(state.entry_stats_label(), "3 entries · 1.5 KiB of 1 GiB", "stale snapshot");
        state.refresh_size();
        assert_eq!(state.entry_stats_label(), "4 entries · 1.5 KiB of 1 GiB");

        // A successful clear zeroes the snapshot at the current limit.
        state.clear().expect("clear entry-stats cache");
        assert_eq!(
            state.entry_stats,
            Some(RenderCacheStats {
                entry_count: 0,
                total_bytes: 0,
                limit_bytes: GIB_BYTES,
            })
        );
        assert_eq!(state.entry_stats_label(), "0 entries · 0 B of 1 GiB");
        assert_eq!(state.size_label(), "0 B (0 files)");

        // A dir-changing settings sync invalidates the snapshot
        // (mirroring sync_from_settings_sets_..._and_enabled); the
        // same-dir case is covered by the setter/sync limit path
        // above. The new (missing) dir then scans as real zeros.
        state.entry_stats = Some(RenderCacheStats {
            entry_count: 9,
            total_bytes: 9,
            limit_bytes: GIB_BYTES,
        });
        let other = base.join("other-cache");
        let other_str = other.display().to_string();
        sync_from_settings(&mut state, Some(&other_str), GIB_BYTES, true);
        assert_eq!(state.entry_stats, None, "snapshot invalidated on dir change");
        assert_eq!(state.entry_stats_label(), "unknown");
        assert_eq!(state.ensure_scanned(), 0);
        assert_eq!(
            state.entry_stats,
            Some(RenderCacheStats {
                entry_count: 0,
                total_bytes: 0,
                limit_bytes: GIB_BYTES,
            }),
            "missing dir scans as zeros, distinct from unknown"
        );
        assert_eq!(state.entry_stats_label(), "0 entries · 0 B of 1 GiB");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn panel_render_populates_entry_stats_snapshot() {
        // Mirror panel_renders_size_limit_and_clear_without_panicking:
        // the first render's lazy scan populates the entry snapshot
        // the painted Entries line labels from, and rendering alone
        // never clears anything.
        let base = temp_dir("entry-stats-render");
        let cache = base.join("cache");
        let payload = cache.join("a.frame");
        write_file(&payload, &vec![0_u8; 100]);
        let entry = preview_frame_cache_path(&cache, 1);
        let json = format!(
            "{{\"payload_path\":{}}}\n",
            serde_json::to_string(&payload).expect("serialize payload path")
        );
        write_file(&entry, json.as_bytes());

        let mut state = RenderCachePanelState::new(&cache);
        assert_eq!(state.entry_stats, None);

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_cache_panel(ui, &mut state);
                render_render_cache_panel(ui, &mut state);
            });
        });

        assert!(state.is_scanned());
        assert_eq!(
            state.entry_stats,
            Some(RenderCacheStats {
                entry_count: 1,
                total_bytes: 100,
                limit_bytes: DEFAULT_LIMIT_BYTES,
            })
        );
        assert_eq!(state.entry_stats_label(), "1 entries · 100 B of 20 GiB");
        assert!(payload.exists() && entry.exists(), "rendering never clears");

        let _ = std::fs::remove_dir_all(&base);
    }
}
