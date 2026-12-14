//! Render cache panel (native, T622): where cached render frames live,
//! how big they are, the size limit, and clearing them.
//!
//! Cache directory ([`render_cache_dir`]): `$OPENREEL_RENDER_CACHE_DIR`
//! verbatim when set and non-blank, otherwise
//! `%LOCALAPPDATA%/OpenEditor/render-cache` on Windows. Resolution is
//! manual from environment variables (no `dirs`-style dependency),
//! mirroring `settings::config_dir`; when `LOCALAPPDATA` is unset the
//! fallbacks are `$XDG_CACHE_HOME/OpenEditor/render-cache`, then
//! `$HOME/.cache/OpenEditor/render-cache`, then that same `.cache/...`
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
//! install's Clear button is a harmless no-op.
//!
//! Size limit: the panel state carries `limit_bytes`, clamped to the
//! shared desktop range (512 MiB..=2 TiB, default 20 GiB — mirroring
//! `RENDER_CACHE_MIN_CAP_BYTES` / `RENDER_CACHE_DEFAULT_CAP_BYTES` /
//! `RENDER_CACHE_MAX_CAP_BYTES` in
//! `apps/desktop/src/shared/render-cache.ts` and the Tauri
//! `rendercache_set_cap` handling). Nothing here persists the limit or
//! evicts over-limit frames: persistence (e.g. alongside
//! `crate::settings::Settings`) and LRU eviction stay with the
//! integrator, exactly as the web panel delegates storage to its
//! backend. The panel only edits and reports the value, and flags
//! when the cached size exceeds it.
//!
//! Wire-up (embed in any settings surface):
//!
//! ```ignore
//! // let mut cache_state = render_cache_panel::RenderCachePanelState::with_default_dir();
//! render_cache_panel::render_cache_panel(ui, &mut cache_state);
//! ```

use std::path::{Path, PathBuf};

use egui::{Color32, DragValue, RichText, Ui};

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

/// Pure core of [`render_cache_dir`] over already-read env values
/// (empty or whitespace-only values count as unset), in precedence
/// order:
///
/// 1. `override_dir` (`$OPENREEL_RENDER_CACHE_DIR`) verbatim,
/// 2. `<local_appdata>/OpenEditor/render-cache` (`%LOCALAPPDATA%`),
/// 3. `<xdg_cache_home>/OpenEditor/render-cache`,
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
    if let Some(dir) = clean(xdg_cache_home) {
        return dir.join(APP_DIR_NAME).join(CACHE_DIR_NAME);
    }
    if let Some(dir) = clean(home_dir) {
        return dir.join(".cache").join(APP_DIR_NAME).join(CACHE_DIR_NAME);
    }
    PathBuf::from(".cache")
        .join(APP_DIR_NAME)
        .join(CACHE_DIR_NAME)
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
// Panel state
// ---------------------------------------------------------------------------

/// State owned by the caller and rendered by [`render_cache_panel`]:
/// the cache directory, a cached size snapshot for the size label
/// (recomputed by [`refresh_size`](Self::refresh_size) rather than on
/// every frame — a real cache walk is not free), the editable size
/// limit, and the outcome of the last clear for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderCachePanelState {
    /// Directory whose contents the Clear button removes.
    pub dir: PathBuf,
    /// Size limit in bytes, always within
    /// [`MIN_LIMIT_BYTES`]..=[`MAX_LIMIT_BYTES`] when set through
    /// [`set_limit_bytes`](Self::set_limit_bytes).
    pub limit_bytes: u64,
    /// Cached [`dir_size_bytes`] snapshot shown by the size label;
    /// stale until [`refresh_size`](Self::refresh_size) runs.
    pub size_bytes: u64,
    /// Cached file count matching [`size_bytes`](Self::size_bytes).
    pub file_count: u64,
    /// Confirmation of the last successful clear, if any.
    pub last_message: Option<String>,
    /// Error of the last failed clear, if any.
    pub last_error: Option<String>,
}

/// Short alias for [`RenderCachePanelState`].
pub type RenderCacheState = RenderCachePanelState;

impl RenderCachePanelState {
    /// A state for `dir` with the [`DEFAULT_LIMIT_BYTES`] limit,
    /// scanning the directory once for its initial size snapshot
    /// (a missing directory scans as zero).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let stats = dir_stats(&dir);
        Self {
            dir,
            limit_bytes: DEFAULT_LIMIT_BYTES,
            size_bytes: stats.bytes,
            file_count: stats.files,
            last_message: None,
            last_error: None,
        }
    }

    /// [`new`](Self::new) with a custom limit, clamped via
    /// [`clamp_limit_bytes`].
    pub fn with_limit_bytes(dir: impl Into<PathBuf>, limit_bytes: u64) -> Self {
        let mut state = Self::new(dir);
        state.set_limit_bytes(limit_bytes);
        state
    }

    /// A state for the resolved default directory
    /// ([`render_cache_dir`]).
    pub fn with_default_dir() -> Self {
        Self::new(render_cache_dir())
    }

    /// Recompute the cached size snapshot from disk and return it.
    /// Called on construction, after a clear, and by the panel's
    /// Refresh button — deliberately not once per frame.
    pub fn refresh_size(&mut self) -> u64 {
        let stats = dir_stats(&self.dir);
        self.size_bytes = stats.bytes;
        self.file_count = stats.files;
        self.size_bytes
    }

    /// Size-label text, e.g. `"12 B (3 files)"` / `"1.0 KiB (1 file)"`.
    pub fn size_label(&self) -> String {
        let noun = if self.file_count == 1 { "file" } else { "files" };
        format!("{} ({} {noun})", format_bytes(self.size_bytes), self.file_count)
    }

    /// Store `limit_bytes` clamped to the shared range and return
    /// the stored value.
    pub fn set_limit_bytes(&mut self, limit_bytes: u64) -> u64 {
        self.limit_bytes = clamp_limit_bytes(limit_bytes);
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
    /// first when an up-to-the-minute answer matters.
    pub fn over_limit(&self) -> bool {
        self.size_bytes > self.limit_bytes
    }

    /// Really clear the cache contents (`dry_run = false`): on
    /// success the cached snapshot drops to zero and `last_message`
    /// describes the freed space; on failure the snapshot is
    /// refreshed from whatever remains and `last_error` records why.
    /// The limit and directory are untouched either way.
    pub fn clear(&mut self) -> Result<ClearReport, String> {
        match clear_cache_contents(&self.dir, false) {
            Ok(report) => {
                self.size_bytes = 0;
                self.file_count = 0;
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
}

impl Default for RenderCachePanelState {
    /// [`with_default_dir`](Self::with_default_dir): the resolved
    /// cache directory, default limit, and a fresh size scan.
    fn default() -> Self {
        Self::with_default_dir()
    }
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the render-cache panel into `ui`: location, size label
/// (with a Refresh button, since the snapshot is cached), an editable
/// GiB size-limit field, the over-limit warning, and the Clear button
/// (which really clears; see [`RenderCachePanelState::clear`]). The
/// outcome of the last clear is shown under the button.
pub fn render_cache_panel(ui: &mut Ui, state: &mut RenderCachePanelState) {
    ui.label(RichText::new("Render cache").strong());
    ui.label(format!("Location: {}", state.dir.display()));

    ui.horizontal(|ui| {
        ui.label(format!("Size: {}", state.size_label()));
        if ui.button("Refresh").clicked() {
            state.refresh_size();
        }
    });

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

    if ui.button("Clear cache").clicked() {
        let _ = state.clear();
    }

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
        assert_eq!(state.size_bytes, 7);
        assert_eq!(state.file_count, 2);
        assert_eq!(state.size_label(), "7 B (2 files)");
        assert!(!state.over_limit());
        assert_eq!(state.last_message, None);
        assert_eq!(state.last_error, None);

        // The snapshot is cached: new files are invisible until refresh,
        // and a shrunk limit is clamped and can flag over-limit.
        write_file(&cache.join("c.txt"), b"h");
        assert_eq!(state.size_bytes, 7, "stale snapshot until refresh");
        assert_eq!(state.refresh_size(), 8);
        assert_eq!(state.size_label(), "8 B (3 files)");
        assert_eq!(state.set_limit_bytes(0), MIN_LIMIT_BYTES);
        assert_eq!(state.set_limit_gib(50), 50 * GIB_BYTES);
        assert_eq!(state.limit_gib(), 50);
        state.size_bytes = MAX_LIMIT_BYTES + 1;
        assert!(state.over_limit());
        state.refresh_size();

        // A custom-limit constructor clamps the same way.
        let custom = RenderCachePanelState::with_limit_bytes(&cache, 1);
        assert_eq!(custom.limit_bytes, MIN_LIMIT_BYTES);

        let report = state.clear().expect("state clear");
        assert!(!report.dry_run);
        assert_eq!(report.bytes, 8);
        assert_eq!(state.size_bytes, 0);
        assert_eq!(state.file_count, 0);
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
        assert_eq!(state.size_bytes, 1, "snapshot refreshed to the blocking file");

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
        // Rendering alone never clears or deletes.
        assert!(cache.join("a.frm").exists());
        assert_eq!(state.size_bytes, 3);

        let _ = std::fs::remove_dir_all(&base);
    }
}
