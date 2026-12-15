//! Project file open/save for the native editor.
//!
//! Covers the two halves of file I/O the egui shell needs:
//!
//! * Native open/save dialogs ([`open_project_dialog`],
//!   [`save_project_dialog`], and their directory-seeded variants
//!   [`pick_open_project_with_dir`] / [`pick_save_project_with_dir`]) and
//!   the folder picker ([`pick_folder`]) via `rfd`'s blocking
//!   `FileDialog` API, the project dialogs filtered to OpenReel project
//!   files (`.oreel` / `.openreel` / `.json`). Seeded variants take an
//!   optional initial directory (see [`initial_dir_or_last`]); the
//!   unseeded dialogs delegate with `None`, preserving the previous
//!   platform-default-directory behaviour.
//! * Extension-free load/save ([`load_project`], [`save_project`]). Saving
//!   is atomic: the JSON is fully written (and flushed to disk) to a temp
//!   sibling in the destination directory, then renamed over the target, so
//!   a crash or write failure mid-save never corrupts the previous file.
//!   Before that rename, an existing non-empty target is renamed to its
//!   rolling backup ([`backup_path_for`], `<path>.bak`, replaced on every
//!   overwriting save), so a crash mid-save still leaves the previous save
//!   available via [`load_backup`]. Opt-in numbered multi-backup rotation
//!   ([`numbered_backup_path_for`] / [`rotate_backups`], listed by
//!   [`numbered_backup_paths`] / [`has_numbered_backups`]) is additive:
//!   `save_project` itself still keeps only that single rolling `.bak`.
//! * Typed-model load/save ([`load_project_model`],
//!   [`save_project_model`]) over `crate::model::ProjectFile`, plus
//!   [`default_project_file`] building a minimal new project from a
//!   [`crate::welcome::NewProjectSpec`]. Loading falls back to wrapping a
//!   bare `model::Project` document in a fresh envelope when the file has
//!   no `{version, project}` envelope.
//! * String-error convenience wrappers for UI callers:
//!   [`save_project_as`] (atomic save to a chosen destination, returning
//!   the written path), [`load_project_file`] (typed load),
//!   [`project_display_name`] (trimmed project name, else `"Untitled"`),
//!   [`project_path_display_name`] (path-derived stem, delegating to
//!   [`crate::welcome::recent_display_name`]),
//!   [`project_file_name`] (path-derived full file name, extension
//!   kept, else `"Untitled project"`),
//!   [`format_file_size`] (1024-based human-readable byte count:
//!   `B`/`KiB`/`MiB`/`GiB`, one decimal trimmed) and
//!   [`project_file_size_label`] (that label for a path's metadata
//!   length, or exactly `"unknown size"` when metadata fails),
//!   and [`autosave_path_for`] (the canonical autosave sibling path;
//!   `autosave.rs` owns only scheduling state and defines no path
//!   convention, so this module is the single source for it),
//!   [`project_file_newer_than`] (strict mtime comparison, `false` on
//!   any metadata error), [`project_modified_unix_nanos`]
//!   (`Option<i128>` Unix-epoch nanos, `None` on error/pre-epoch) and
//!   [`project_modified_label`] (UTC `YYYY-MM-DD HH:MM` mtime label,
//!   exactly `"unknown"` on metadata error).
//! * Advisory single-instance project lock ([`lock_path_for`],
//!   [`try_acquire_project_lock`], [`refresh_project_lock`],
//!   [`release_project_lock`], [`read_project_lock`],
//!   [`project_lock_holder`], [`project_is_locked_elsewhere`],
//!   [`lock_is_stale`], over [`ProjectLockInfo`]): per
//!   `PROJECT-LOCK-DESIGN.md` §§2–3, the lock file is the desktop
//!   spelling `.<basename>.lock` beside the project, created
//!   exclusively at open, kept fresh by caller-driven heartbeat
//!   refreshes, and takeover-able once its heartbeat is over
//!   [`PROJECT_LOCK_STALE_S`] old. It is a cooperating-instance
//!   convention only, not an OS-level mandatory lock.
//!   [`ProjectLockGuard::acquire`] wraps that core with a heartbeat
//!   thread ([`PROJECT_LOCK_HEARTBEAT_INTERVAL`]) refreshing the lock,
//!   flagging [`ProjectLockGuard::lost`] if a successor takes over, and
//!   releasing the lock on release/drop.
//! * Non-mutating validation ([`validate_project_file`] /
//!   [`validate_project_path`]) reporting structural problems as
//!   errors and recoverable oddities as warnings in a
//!   [`ProjectValidation`] report; inspecting a project never
//!   modifies it. The validated save wrappers
//!   ([`save_project_model_validated`] /
//!   [`save_project_as_validated`]) run that validation first and
//!   refuse to write at all when it reports errors (warnings alone
//!   never block a save).
//!
//! # Threading caveat (blocking dialogs)
//!
//! `rfd`'s synchronous `FileDialog::pick_file` / `save_file` /
//! `pick_folder` block the calling thread until the user picks a file
//! or folder (or cancels). They are intended
//! to be called directly from the egui `update()` handler in response to a
//! menu/button click, e.g.
//!
//! ```ignore
//! if ui.button("Open…").clicked() {
//!     if let Some(path) = open_project_dialog() { /* load_project(path) */ }
//! }
//! ```
//!
//! Freezing the frame loop for the lifetime of a modal dialog the user just
//! asked for is expected and acceptable there. Do NOT call these helpers
//! from a background/worker thread, from an async runtime, or
//! unconditionally per-frame: the former stalls that thread (and some
//! platform backends expect dialog calls on the main/UI thread), the latter
//! would spawn a fresh dialog every frame. If non-blocking dialogs are ever
//! needed, switch to `rfd`'s `AsyncFileDialog` and poll its future/channel
//! from `update()` instead; the load/save functions here are dialog-free and
//! safe to call from anywhere.
//!
//! # Typed model vs. raw value
//!
//! [`ProjectModel`] is the permissive stand-in: the raw
//! `serde_json::Value` of the file plus trivially extracted
//! `name` / `duration_seconds`. The typed helpers
//! ([`load_project_model`] / [`save_project_model`] /
//! [`default_project_file`]) work with the typed model in
//! `crate::model` (`ProjectFile` / `Project`, declared in `lib.rs`).
//! Prefer the typed pair when the caller holds or needs a typed
//! project; keep the Value-based pair for legacy/partial files the
//! typed model would reject, and treat [`ProjectModel::value`] as the
//! source of truth there.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model;
use crate::welcome::NewProjectSpec;

/// Display name of the project-file filter shown in native dialogs.
pub const PROJECT_FILTER_NAME: &str = "OpenReel Project";

/// Extensions treated as OpenReel project files (dialog filter and the
/// extension appended by [`save_project_dialog`] when the user types a
/// bare file name). Same set the rest of the app accepts: `.oreel`,
/// `.openreel`, `.json`.
pub const PROJECT_EXTENSIONS: &[&str] = &["oreel", "openreel", "json"];

/// Maximum project-file size read by [`load_project`] /
/// [`load_project_model`] (256 MiB, R1 of `JSON-LIMITS-AUDIT.md`).
/// Compat fixtures are 9--52 KB and real keyframe/waveform-heavy
/// projects are tens of MB at most, so this is >10x headroom while
/// keeping a crafted file's parse amplification bounded.
pub const MAX_PROJECT_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Default file name offered by [`save_project_dialog`] when the caller
/// passes an empty name.
pub const DEFAULT_PROJECT_FILE_NAME: &str = "untitled.oreel";

/// Errors returned by [`load_project`] / [`save_project`] and by
/// [`load_project_model`] / [`save_project_model`].
#[derive(Debug)]
pub enum ProjectIoError {
    /// Filesystem failure (read, write, rename, ...).
    Io(io::Error),
    /// The file is not valid JSON, or the value could not be serialized.
    Json(serde_json::Error),
}

/// Convenience alias matching this module's error type.
pub type Result<T> = std::result::Result<T, ProjectIoError>;

impl fmt::Display for ProjectIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectIoError::Io(err) => write!(f, "project file I/O error: {err}"),
            ProjectIoError::Json(err) => write!(f, "project file JSON error: {err}"),
        }
    }
}

impl std::error::Error for ProjectIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProjectIoError::Io(err) => Some(err),
            ProjectIoError::Json(err) => Some(err),
        }
    }
}

impl From<io::Error> for ProjectIoError {
    fn from(err: io::Error) -> Self {
        ProjectIoError::Io(err)
    }
}

impl From<serde_json::Error> for ProjectIoError {
    fn from(err: serde_json::Error) -> Self {
        ProjectIoError::Json(err)
    }
}

/// A loaded project file: the raw JSON value plus the few fields that can
/// be extracted trivially without a typed model (see module docs).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectModel {
    /// Path the project was loaded from.
    pub path: PathBuf,
    /// The full parsed JSON document, exactly as stored on disk.
    pub value: Value,
    /// Project name (`project.name`, or `name` for a bare project object),
    /// when present and non-empty.
    pub name: Option<String>,
    /// Timeline duration in seconds (`project.timeline.duration`, or
    /// `timeline.duration` / `duration` for a bare project object), when
    /// present as a finite, non-negative number.
    pub duration_seconds: Option<f64>,
}

impl ProjectModel {
    /// Build a model from an already-parsed JSON value, extracting
    /// `name` / `duration_seconds` best-effort. Never fails: missing or
    /// wrongly-typed fields simply yield `None`.
    pub fn from_value(path: PathBuf, value: Value) -> Self {
        // Extract before moving `value` into the struct (the extracted
        // fields borrow from it via `project_root`).
        let root = project_root(&value);
        let name = extract_name(root);
        let duration_seconds = extract_duration_seconds(root);
        ProjectModel {
            path,
            value,
            name,
            duration_seconds,
        }
    }
}

/// The project object itself: on-disk files wrap it in a
/// `{ version, …, project: { … } }` envelope, which is unwrapped when the
/// top level has no `mediaLibrary` of its own. Mirrors `project_root` in
/// the Tauri shell (`apps/desktop-tauri/src-tauri/src/commands/project.rs`).
fn project_root(value: &Value) -> &Value {
    if value.get("mediaLibrary").is_none() {
        if let Some(project) = value.get("project") {
            if project.is_object() {
                return project;
            }
        }
    }
    value
}

fn extract_name(root: &Value) -> Option<String> {
    root.get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(|name| name.to_owned())
}

fn extract_duration_seconds(root: &Value) -> Option<f64> {
    let duration = root
        .pointer("/timeline/duration")
        .and_then(Value::as_f64)
        .or_else(|| root.get("duration").and_then(Value::as_f64))?;
    if duration.is_finite() && duration >= 0.0 {
        Some(duration)
    } else {
        None
    }
}

/// Resolve a dialog seeding candidate: `Some(dir)` (owned) when
/// `candidate` is an existing directory, else `None`.
///
/// Pure helper shared by [`pick_folder`],
/// [`pick_open_project_with_dir`], and [`pick_save_project_with_dir`]:
/// a candidate that is `None`, missing, or not a directory (e.g. a
/// regular file) yields `None`, meaning "omit `set_directory` and let
/// the platform pick its default starting directory" — exactly the
/// pre-seeding behaviour. The app layer passes its remembered
/// directory here, e.g. `settings.last_open_dir` as
/// `initial_dir_or_last(last.as_deref().map(Path::new))`, and threads
/// the result into the `initial_dir` parameter of the seeded pickers.
pub fn initial_dir_or_last(candidate: Option<&Path>) -> Option<PathBuf> {
    candidate
        .filter(|path| path.is_dir())
        .map(|path| path.to_path_buf())
}

/// Show the native folder picker with the given `title`, seeded at
/// `initial_dir` when it resolves via [`initial_dir_or_last`] (an
/// existing directory) and otherwise left at the platform default.
/// Returns the chosen folder, or `None` if the user cancelled. No file
/// filter is applied — any folder may be chosen.
///
/// Titles here are the caller's string; current call sites in this
/// file pass hardcoded English titles, matching the existing dialog
/// titles in this module. Localizing those titles is a follow-up in
/// the app layer (which can pass a localized `title` here).
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn pick_folder(title: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    // PR-A (Android P0): rfd 0.15 has no Android backend (its backends
    // are cfg-gated to linux/macos/windows/wasm), so the dialog call is
    // gated out on Android and this returns `None` — the same value a
    // cancelled dialog yields — until a SAF picker lands (P1). The
    // desktop path below is unchanged.
    #[cfg(target_os = "android")]
    {
        let _ = (title, initial_dir);
        None
    }
    #[cfg(not(target_os = "android"))]
    {
        // rfd 0.15's blocking FileDialog returns Option<PathBuf> directly
        // (FileHandle is the AsyncFileDialog API).
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = initial_dir_or_last(initial_dir) {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_folder()
    }
}

/// Show the native open dialog for a project file, with no directory
/// seeding (the platform default starting directory). Returns the
/// chosen path, or `None` if the user cancelled.
///
/// This is the original, unseeded entry point; it delegates to
/// [`pick_open_project_with_dir`] with `None`, so its behaviour is
/// unchanged. The title is hardcoded English here, matching the
/// existing dialog sites in this module (localization is a follow-up
/// in the app layer, which can pass a localized title to
/// [`pick_open_project_with_dir`]).
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn open_project_dialog() -> Option<PathBuf> {
    pick_open_project_with_dir("Open OpenReel Project", None)
}

/// Show the native open dialog for a project file with `title`, seeded
/// at `initial_dir` when it resolves via [`initial_dir_or_last`] (an
/// existing directory) and otherwise left at the platform default.
/// Returns the chosen path, or `None` if the user cancelled.
///
/// Mirrors [`open_project_dialog`]'s filter ([`PROJECT_FILTER_NAME`] /
/// [`PROJECT_EXTENSIONS`]) and blocking-picker behaviour; only the
/// title and starting directory are caller-controlled. Titles passed
/// by current callers in this file are hardcoded English, matching the
/// existing dialog sites (localization follow-up in the app layer).
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn pick_open_project_with_dir(title: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    // PR-A (Android P0): rfd 0.15 has no Android backend (its backends
    // are cfg-gated to linux/macos/windows/wasm), so the dialog call is
    // gated out on Android and this returns `None` — the same value a
    // cancelled dialog yields — until a SAF picker lands (P1). The
    // desktop path below is unchanged.
    #[cfg(target_os = "android")]
    {
        let _ = (title, initial_dir);
        None
    }
    #[cfg(not(target_os = "android"))]
    {
        // rfd 0.15's blocking FileDialog returns Option<PathBuf> directly
        // (FileHandle is the AsyncFileDialog API).
        let mut dialog = rfd::FileDialog::new()
            .add_filter(PROJECT_FILTER_NAME, PROJECT_EXTENSIONS)
            .set_title(title);
        if let Some(dir) = initial_dir_or_last(initial_dir) {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_file()
    }
}

/// Show the native save dialog for a project file, pre-filled with
/// `default_name` (its extension is preserved; `.oreel` is appended when
/// the chosen name has none), with no directory seeding (the platform
/// default starting directory). Returns the chosen path, or `None` if the
/// user cancelled. An empty `default_name` falls back to
/// [`DEFAULT_PROJECT_FILE_NAME`].
///
/// This is the original, unseeded entry point; it delegates to
/// [`pick_save_project_with_dir`] with `None`, so its behaviour is
/// unchanged. The title is hardcoded English here, matching the
/// existing dialog sites in this module (localization is a follow-up
/// in the app layer, which can pass a localized title to
/// [`pick_save_project_with_dir`]).
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn save_project_dialog(default_name: &str) -> Option<PathBuf> {
    pick_save_project_with_dir("Save OpenReel Project", default_name, None)
}

/// Show the native save dialog for a project file with `title`,
/// pre-filled with `default_name` (its extension is preserved;
/// `.oreel` is appended when the chosen name has none; an empty
/// `default_name` falls back to [`DEFAULT_PROJECT_FILE_NAME`]),
/// seeded at `initial_dir` when it resolves via
/// [`initial_dir_or_last`] (an existing directory) and otherwise left
/// at the platform default. Returns the chosen path, or `None` if the
/// user cancelled.
///
/// Mirrors [`save_project_dialog`]'s filter ([`PROJECT_FILTER_NAME`] /
/// [`PROJECT_EXTENSIONS`]) and blocking-picker behaviour; only the
/// title and starting directory are caller-controlled. Titles passed
/// by current callers in this file are hardcoded English, matching the
/// existing dialog sites (localization follow-up in the app layer).
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn pick_save_project_with_dir(
    title: &str,
    default_name: &str,
    initial_dir: Option<&Path>,
) -> Option<PathBuf> {
    // PR-A (Android P0): rfd 0.15 has no Android backend, so the dialog
    // call is gated out on Android and this returns `None` — the same
    // value a cancelled dialog yields — until a SAF picker lands (P1).
    // The desktop path below is unchanged.
    #[cfg(target_os = "android")]
    {
        let _ = (title, default_name, initial_dir);
        None
    }
    #[cfg(not(target_os = "android"))]
    {
        let default_name = if default_name.trim().is_empty() {
            DEFAULT_PROJECT_FILE_NAME
        } else {
            default_name
        };
        let mut dialog = rfd::FileDialog::new()
            .add_filter(PROJECT_FILTER_NAME, PROJECT_EXTENSIONS)
            .set_title(title)
            .set_file_name(default_name);
        if let Some(dir) = initial_dir_or_last(initial_dir) {
            dialog = dialog.set_directory(dir);
        }
        dialog
            .save_file()
            .map(|path| ensure_project_extension(&path))
    }
}

/// Append the default project extension when a dialog-returned path has
/// none (some platforms do this for the user, others don't).
/// Desktop-only: its sole caller is the cfg-gated save dialog above.
#[cfg(not(target_os = "android"))]
fn ensure_project_extension(path: &Path) -> PathBuf {
    if path.extension().is_none() {
        path.with_extension("oreel")
    } else {
        path.to_path_buf()
    }
}

/// Read the whole file at `path`, refusing files larger than `cap`
/// bytes (R1 of `JSON-LIMITS-AUDIT.md`).
///
/// Reads via `File::open` + `Read::take(cap + 1)`, so at most
/// `cap + 1` bytes are ever read even if the file grows between any
/// metadata check and the read (TOCTOU-safe; the `+1` distinguishes
/// "exactly `cap`" from "over `cap`"). A file over `cap` fails with
/// [`ProjectIoError::Io`] wrapping an [`io::ErrorKind::InvalidData`]
/// error (`"project file exceeds 256 MiB limit: <path>"` at the
/// production cap, [`MAX_PROJECT_FILE_BYTES`]); other open/read
/// failures map to [`ProjectIoError::Io`] as usual.
pub fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(ProjectIoError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("project file exceeds 256 MiB limit: {}", path.display()),
        )));
    }
    Ok(bytes)
}

/// Load and parse the project file at `path` (any of the accepted project
/// extensions; content is parsed as JSON regardless of extension).
///
/// This raw `Value` loader is deliberately version-agnostic: it does
/// NOT run [`model::ensure_current_schema`], so files written by a
/// newer schema version can still be inspected and recovered (e.g.
/// via [`load_backup`]) by tooling that only needs the raw document.
/// Only the typed loader ([`load_project_model`]) enforces the
/// current schema version, because it must interpret the document
/// as the current typed model. For the same reason this loader does
/// NOT run [`model::sanitize_project`] either: the returned raw
/// `Value` is the document verbatim, corrupt times included, so
/// callers needing the repaired typed model must use
/// [`load_project_model`] instead.
///
/// The read is capped at [`MAX_PROJECT_FILE_BYTES`] via
/// [`read_capped`]; a larger file fails with [`ProjectIoError::Io`]
/// (`InvalidData`) before any parsing.
pub fn load_project(path: impl AsRef<Path>) -> Result<ProjectModel> {
    let path = path.as_ref().to_path_buf();
    // Capped read (R1), then UTF-8 decoding with the same semantics
    // `fs::read_to_string` had: invalid UTF-8 is an `Io` error with
    // kind `InvalidData`, not a JSON error.
    let bytes = read_capped(&path, MAX_PROJECT_FILE_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|err| {
        ProjectIoError::Io(io::Error::new(io::ErrorKind::InvalidData, err))
    })?;
    let value: Value = serde_json::from_str(&text)?;
    Ok(ProjectModel::from_value(path, value))
}

/// Rolling-backup sibling path for `path`: `".bak"` appended to the
/// *full* file name — `movie.oreel` -> `movie.oreel.bak`, `w5.openreel.json`
/// -> `w5.openreel.json.bak`, extensionless `movie` -> `movie.bak`.
///
/// This deliberately does NOT use `Path::with_extension`, which would
/// replace the final extension wholesale (`movie.oreel` -> `movie.bak`,
/// `w5.openreel.json` -> `w5.openreel.bak`) and could collide with a
/// different project's backup. Appending to the whole path string puts
/// `.bak` after the full file name regardless of its extensions.
pub fn backup_path_for(path: &Path) -> PathBuf {
    let mut os_path = path.as_os_str().to_owned();
    os_path.push(".bak");
    PathBuf::from(os_path)
}

/// Load the rolling backup ([`backup_path_for`]) for `path`: a thin
/// wrapper over [`load_project`] for recovery UX (e.g. after a save went
/// wrong, reopen the `<path>.bak` left by the previous overwriting save).
/// The returned model's `path` is the backup path itself. Errors are the
/// usual [`ProjectIoError`]s (missing backup -> [`ProjectIoError::Io`]).
pub fn load_backup(path: &Path) -> Result<ProjectModel> {
    load_project(backup_path_for(path))
}

/// Numbered rolling-backup sibling path for `path` at `index`:
/// `".bak{index}"` appended to the *full* file name, mirroring
/// [`backup_path_for`]'s append-`.bak` convention (never
/// `Path::with_extension`, for the same collision reasons) —
/// `movie.oreel` index 1 -> `movie.oreel.bak1`, index 2 ->
/// `movie.oreel.bak2`; `w5.openreel.json` index 2 ->
/// `w5.openreel.json.bak2`; extensionless `movie` index 1 ->
/// `movie.bak1`. Index 0 formats literally to `.bak0`; rotation
/// ([`rotate_backups`]) uses indices `1..=keep`, with index 1 the
/// newest numbered backup and the unnumbered [`backup_path_for`]
/// `.bak` as its source.
///
/// Named `numbered_backup_path_for`, not an overloaded
/// `backup_path_for(path, index)`: [`backup_path_for`] already names
/// the unnumbered rolling backup with established callers, and Rust
/// has no overloading, so the numbered variant is additive only.
pub fn numbered_backup_path_for(path: &Path, index: u32) -> PathBuf {
    let mut os_path = path.as_os_str().to_owned();
    os_path.push(format!(".bak{index}"));
    PathBuf::from(os_path)
}

/// Indices of numbered backups (`<path>.bak{index}`) present beside
/// `path`, ascending, deduplicated. A missing parent directory
/// yields an empty list. Non-UTF-8 names and names whose suffix
/// after `.bak` is not a plain number are ignored.
fn existing_numbered_backup_indices(
    path: &Path,
) -> std::result::Result<Vec<u32>, String> {
    let file_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => name,
        None => return Ok(Vec::new()),
    };
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let prefix = format!("{file_name}.bak");
    let entries = match fs::read_dir(&parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(format!(
                "failed to list backups in {}: {err}",
                parent.display()
            ))
        }
    };
    let mut indices = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            format!("failed to list backups in {}: {err}", parent.display())
        })?;
        let name = entry.file_name();
        let name = match name.to_str() {
            Some(name) => name,
            None => continue,
        };
        let rest = match name.strip_prefix(prefix.as_str()) {
            Some(rest) => rest,
            None => continue,
        };
        if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if let Ok(index) = rest.parse::<u32>() {
            indices.push(index);
        }
    }
    indices.sort_unstable();
    indices.dedup();
    Ok(indices)
}

/// Existing numbered backups (`<project_path>.bak{index}`) beside
/// `project_path`, sorted by index ascending — the listing counterpart
/// to [`numbered_backup_path_for`].
///
/// Reuses the same scan as [`rotate_backups`]
/// (`existing_numbered_backup_indices`), so only siblings whose suffix
/// after `.bak` is a plain number count: the unnumbered
/// [`backup_path_for`] `.bak`, other projects' backups, and
/// non-numeric suffixes are ignored. A missing parent directory (or
/// any other scan failure) yields an empty list rather than panicking;
/// this listing never creates directories or touches any file. Note
/// the ascending order differs from [`rotate_backups`]'s
/// newest-first return value.
pub fn numbered_backup_paths(project_path: &Path) -> Vec<PathBuf> {
    existing_numbered_backup_indices(project_path)
        .unwrap_or_default()
        .into_iter()
        .map(|index| numbered_backup_path_for(project_path, index))
        .collect()
}

/// Whether any numbered backup (`<path>.bak{index}`, see
/// [`numbered_backup_paths`]) exists beside `path`: `true` iff that
/// listing is non-empty. A missing parent directory yields `false`.
pub fn has_numbered_backups(path: &Path) -> bool {
    !numbered_backup_paths(path).is_empty()
}

/// Rotate `path`'s rolling backups, keeping at most `keep` numbered
/// copies: the unnumbered [`backup_path_for`] `.bak` (newest) becomes
/// `.bak1`, each existing `.bak{n}` shifts to `.bak{n + 1}`, and
/// backups at or beyond the limit are deleted. Missing steps (no
/// `.bak`, gaps in the numbered sequence, no parent directory) are
/// skipped, so rotating with no backups at all is `Ok(vec![])`.
/// Returns the kept numbered paths newest-first (`.bak1` first).
///
/// `keep == 0` deletes every backup — the unnumbered `.bak` and all
/// numbered `.bak{n}` beside `path` — returns an empty list, and
/// never touches `path` itself.
///
/// Additive helper only: [`save_project`] still maintains the single
/// rolling `.bak` exactly as before; callers opt into multi-backup
/// rotation by calling this explicitly. Renames use `fs::rename`;
/// failures other than a vanished source are reported as `Err(String)`
/// (a failed midway rotation may leave earlier steps applied).
pub fn rotate_backups(
    project_path: &Path,
    keep: usize,
) -> std::result::Result<Vec<PathBuf>, String> {
    let unnumbered = backup_path_for(project_path);
    let indices = existing_numbered_backup_indices(project_path)?;

    if keep == 0 {
        for index in indices.iter().rev() {
            let backup = numbered_backup_path_for(project_path, *index);
            match fs::remove_file(&backup) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(format!(
                        "failed to delete backup {}: {err}",
                        backup.display()
                    ))
                }
            }
        }
        match fs::remove_file(&unnumbered) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "failed to delete backup {}: {err}",
                    unnumbered.display()
                ))
            }
        }
        return Ok(Vec::new());
    }

    // Delete at/beyond the limit first (descending), freeing `.bak{keep}`
    // as the shift destination below.
    for index in indices.iter().rev() {
        if (*index as usize) < keep {
            continue;
        }
        let backup = numbered_backup_path_for(project_path, *index);
        match fs::remove_file(&backup) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "failed to delete backup {}: {err}",
                    backup.display()
                ))
            }
        }
    }

    // Shift existing numbered backups up by one, descending so each
    // destination was just vacated (or deleted / never existed).
    for index in indices.iter().rev() {
        if *index == 0 || (*index as usize) >= keep {
            continue;
        }
        let dest_index = match (*index).checked_add(1) {
            Some(dest_index) => dest_index,
            None => {
                return Err(format!(
                    "backup index overflow rotating {}",
                    project_path.display()
                ))
            }
        };
        let source = numbered_backup_path_for(project_path, *index);
        let dest = numbered_backup_path_for(project_path, dest_index);
        match fs::rename(&source, &dest) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "failed to rotate backup {} -> {}: {err}",
                    source.display(),
                    dest.display()
                ))
            }
        }
    }

    // Newest unnumbered `.bak` becomes `.bak1`.
    let first = numbered_backup_path_for(project_path, 1);
    match fs::rename(&unnumbered, &first) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "failed to rotate backup {} -> {}: {err}",
                unnumbered.display(),
                first.display()
            ))
        }
    }

    let kept_indices = existing_numbered_backup_indices(project_path)?;
    let kept: Vec<PathBuf> = kept_indices
        .into_iter()
        .filter(|index| *index >= 1 && (*index as usize) <= keep)
        .map(|index| numbered_backup_path_for(project_path, index))
        .collect();
    Ok(kept)
}

/// Save `value` as pretty-printed JSON to `path`, atomically: serialize
/// first, write + flush + `sync_all` a uniquely-named temp sibling in the
/// same directory, then rename it over `path` (with a backup-and-restore
/// fallback on Windows, where `rename` refuses to overwrite). The previous
/// file is left intact if any step fails, and no temp files are left
/// behind on success. Missing parent directories are created.
///
/// # Rolling backup
///
/// When the save overwrites an existing non-empty target file, the
/// current target is first *renamed* to [`backup_path_for`]
/// (`<path>.bak`, replacing any previous `.bak`) *after* the temp
/// sibling is written and synced but *before* the temp is renamed over
/// `path` — a same-directory move, so the previous content is at the
/// `.bak` atomically and `path` is free for the final rename (no
/// Windows swap fallback is needed on this path). A crash after the
/// backup move but before the final rename likewise leaves the
/// previous save at the `.bak`. The target is moved, not copied:
/// re-reading it with `fs::copy` immediately before renaming it made
/// the rename fail with AccessDenied (os error 5) on Windows CI (a
/// just-touched file briefly held without delete-sharing; see
/// `rename_with_retry`, which also retries such transient denials).
/// A brand-new save (no existing target, or an existing but empty
/// target) creates no `.bak` and goes straight to the rename (with
/// the Windows swap fallback).
///
/// Failure policy: a backup-move failure is FATAL — the save aborts
/// with [`ProjectIoError::Io`], the temp sibling is cleaned up, and
/// the existing target is left untouched (a failed rename moves
/// nothing). If the final temp rename then fails, the previous
/// content is restored from the `.bak` (renamed back, copy as a last
/// resort) before the error is returned, so the previous save always
/// survives at the target and/or the `.bak` — never neither.
/// Deliberately not best-effort before the rename: the `.bak` is the
/// only recovery copy of the file being overwritten, so silently
/// proceeding without it would lose the safety this save is supposed
/// to guarantee.
///
/// The given `path` is used exactly as-is (no extension munging); callers
/// wanting the dialog behaviour should go through [`save_project_dialog`].
pub fn save_project(path: impl AsRef<Path>, value: &Value) -> Result<()> {
    let path = path.as_ref();
    // Serialize before touching the filesystem, so a serialization error
    // cannot disturb an existing save.
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&parent)?;

    // Write to a unique temp sibling in the same directory (same
    // filesystem, so the final rename cannot fail with EXDEV).
    let temp_path = unique_sibling(path, "tmp");
    let mut temp_file = create_new_file(&temp_path)?;
    let write_result = write_and_sync(&mut temp_file, text.as_bytes());
    // Close the handle before renaming: Windows dislikes renaming (or
    // replacing) files that are still open.
    drop(temp_file);
    if let Err(err) = write_result {
        remove_file_quietly(&temp_path);
        return Err(err.into());
    }

    // Rolling backup, before any rename over `path`: rename the
    // current (non-empty) target to `<path>.bak` now that the new
    // content is safely synced in the temp sibling, so a crash during
    // the rename below leaves the previous save recoverable from the
    // `.bak` (`backup_path_for`/`load_backup` semantics unchanged).
    // Moving — not `fs::copy`-ing — the target both replaces any
    // previous `.bak` atomically and avoids re-reading the target
    // immediately before renaming it, which on Windows made the
    // replace-rename of the just-read target fail with AccessDenied
    // (os error 5) in CI; all renames here also retry transient
    // AccessDenied-class failures briefly (`rename_with_retry`). A
    // backup-move failure aborts the save with the temp cleaned up
    // and the target untouched (a failed rename moves nothing; see
    // the doc comment on this function).
    let target_has_content = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata.len() > 0,
        Ok(_) => {
            remove_file_quietly(&temp_path);
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("save target is not a regular file: {}", path.display()),
            )
            .into());
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => {
            remove_file_quietly(&temp_path);
            return Err(err.into());
        }
    };
    if target_has_content {
        let backup_path = backup_path_for(path);
        if let Err(err) = rename_with_retry(path, &backup_path) {
            remove_file_quietly(&temp_path);
            return Err(err.into());
        }
        sync_parent_dir(&parent);
        match rename_with_retry(&temp_path, path) {
            Ok(()) => {
                sync_parent_dir(&parent);
                return Ok(());
            }
            Err(err) => {
                // Restore the previous save from the `.bak` (rename
                // back, copy as a last resort) so it survives at the
                // target and/or the `.bak` — never neither.
                if rename_with_retry(&backup_path, path).is_err() {
                    let _ = fs::copy(&backup_path, path);
                }
                remove_file_quietly(&temp_path);
                return Err(err.into());
            }
        }
    }

    match rename_with_retry(&temp_path, path) {
        Ok(()) => sync_parent_dir(&parent),
        Err(first_err) if !path.exists() => {
            remove_file_quietly(&temp_path);
            return Err(first_err.into());
        }
        Err(_) => {
            // Windows `rename` will not overwrite an existing destination.
            // Swap via a unique backup sibling instead (distinct from the
            // rolling `.bak`), restoring the original if the second
            // rename fails. There is a brief window where the destination
            // does not exist, which is unavoidable without
            // MoveFileEx(REPLACE_EXISTING); the original content survives
            // in the swap file until the swap completes.
            let swap_path = unique_sibling(path, "bak");
            if let Err(err) = rename_with_retry(path, &swap_path) {
                remove_file_quietly(&temp_path);
                return Err(err.into());
            }
            match rename_with_retry(&temp_path, path) {
                Ok(()) => {
                    remove_file_quietly(&swap_path);
                    sync_parent_dir(&parent);
                }
                Err(err) => {
                    let _ = rename_with_retry(&swap_path, path);
                    remove_file_quietly(&temp_path);
                    return Err(err.into());
                }
            }
        }
    }
    Ok(())
}

/// Load the project file at `path` as a typed
/// [`model::ProjectFile`]: the read is capped at
/// [`MAX_PROJECT_FILE_BYTES`] via [`read_capped`], envelope documents
/// are typed-parsed from the already-parsed gate `Value` with
/// `serde_json::from_value`, and the bare path below parses the
/// bytes directly with `serde_json::from_slice`. Files holding a
/// bare `model::Project` document (no `{version, project}` envelope)
/// are accepted too and wrapped in a fresh envelope at
/// [`model::SCHEMA_VERSION`]. Filesystem failures map to
/// [`ProjectIoError::Io`]; when neither shape parses, the envelope
/// parse error is returned as [`ProjectIoError::Json`] (the envelope
/// is the primary on-disk format, so its diagnostic is the more
/// useful one).
///
/// Envelope documents — detected exactly as `project_root` detects
/// them (no top-level `mediaLibrary`, and a top-level `"project"`
/// object) — are gated through [`model::ensure_current_schema`]
/// *before* the typed parse:
/// an envelope whose version is not [`model::SCHEMA_VERSION`] (newer,
/// older, or missing/invalid) fails as [`ProjectIoError::Json`] with
/// the `unsupported schema version ...` message instead of being
/// silently accepted by the version-agnostic `ProjectFile`
/// deserialization. Bare `Project` documents are exempt: they carry
/// no version, so the gate would reject them, and they keep the
/// wrap-at-current behaviour above. Bytes that do not parse as JSON
/// skip the gate (it needs a parsed `Value`) and fail in the typed
/// parse exactly as before. The raw loader ([`load_project`]) is
/// not gated; see its docs for why.
///
/// Whatever shape parses is then repaired in place via
/// [`model::sanitize_project`] before it is returned — on envelope
/// documents that is `&mut file.project`, on bare documents the
/// `Project` before `wrap_bare` wrapping — so corrupt timeline
/// times (negative/non-finite durations and starts, inverted
/// subtitle pairs) and non-finite gains are floored/fixed at load.
/// Already-valid projects are unchanged by the repair. The raw
/// loader ([`load_project`]) is not sanitized; see its docs.
pub fn load_project_model(path: impl AsRef<Path>) -> Result<model::ProjectFile> {
    let bytes = read_capped(path.as_ref(), MAX_PROJECT_FILE_BYTES)?;

    let wrap_bare = |project: model::Project| model::ProjectFile {
        version: model::SCHEMA_VERSION.to_owned(),
        minimum_reader_version: None,
        capabilities: None,
        project,
        extra: BTreeMap::new(),
    };

    // Schema gate (envelopes only; see above). Detection copies
    // `project_root`'s envelope test exactly (lines above): no
    // top-level `mediaLibrary`, and `"project"` present as an
    // object. A rejection stops the load here (no bare-`Project`
    // fallback, whose error would hide the version diagnostic); a
    // pass (currently always the input unchanged) is typed-parsed
    // straight from the gated `Value` via `from_value` (R2) — the
    // same `Value` the gate approved, with no `to_vec` +
    // `from_slice` round-trip and no second parse of the bytes.
    // A `from_value` failure keeps the old fallback shape: try the
    // bare `Project` parse on the original bytes, else return the
    // envelope error as `Json`. Non-JSON and bare documents fall
    // through to the unchanged byte path below.
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(value)
            if value.get("mediaLibrary").is_none()
                && value.get("project").is_some_and(Value::is_object) =>
        {
            use serde::ser::Error as _;
            let value = model::ensure_current_schema(value).map_err(|err| {
                ProjectIoError::Json(serde_json::Error::custom(err))
            })?;
            return match serde_json::from_value::<model::ProjectFile>(value) {
                Ok(mut file) => {
                    model::sanitize_project(&mut file.project);
                    Ok(file)
                }
                Err(envelope_err) => match serde_json::from_slice::<model::Project>(&bytes) {
                    Ok(mut project) => {
                        model::sanitize_project(&mut project);
                        Ok(wrap_bare(project))
                    }
                    Err(_) => Err(envelope_err.into()),
                },
            };
        }
        _ => {}
    }
    match serde_json::from_slice::<model::ProjectFile>(&bytes) {
        Ok(mut file) => {
            model::sanitize_project(&mut file.project);
            Ok(file)
        }
        Err(envelope_err) => match serde_json::from_slice::<model::Project>(&bytes) {
            Ok(mut project) => {
                model::sanitize_project(&mut project);
                Ok(wrap_bare(project))
            }
            Err(_) => Err(envelope_err.into()),
        },
    }
}

/// Save `file` to `path` atomically: serialize it to a JSON value first
/// (so a serialization error cannot disturb an existing save), then
/// delegate to [`save_project`]'s atomic write/rename.
pub fn save_project_model(path: impl AsRef<Path>, file: &model::ProjectFile) -> Result<()> {
    let value = serde_json::to_value(file)?;
    save_project(path, &value)
}

/// Save `file` to `path` ("Save As") and return the path written.
///
/// Reuses the exact atomic path of [`save_project_model`] /
/// [`save_project`] — serialize first, then write + flush + `sync_all`
/// a unique temp sibling in the destination directory and rename it
/// over `path` (with the Windows backup-and-restore fallback) — so a
/// failed Save As never disturbs an existing file at `path` and leaves
/// no temp litter on success. When overwriting an existing non-empty
/// file at `path`, the rolling [`backup_path_for`] `.bak` of its previous
/// content is intentionally left behind (see [`save_project`]). `path` is
/// used exactly as given (no extension munging; see [`save_project`]);
/// missing parent directories are created.
///
/// This is the `String`-error convenience form for UI callers that
/// want to show the failure directly: filesystem/serialization
/// failures from the typed save are mapped through
/// [`ProjectIoError`]'s `Display`. Callers that need the structured
/// error should use [`save_project_model`] instead.
pub fn save_project_as(
    file: &model::ProjectFile,
    path: &Path,
) -> std::result::Result<PathBuf, String> {
    save_project_model(path, file).map_err(|err| err.to_string())?;
    Ok(path.to_path_buf())
}

/// Load the project file at `path` as a typed [`model::ProjectFile`].
///
/// `String`-error convenience wrapper over [`load_project_model`]
/// (same envelope-or-bare-`Project` acceptance); failures are mapped
/// through [`ProjectIoError`]'s `Display`. Callers that need the
/// structured error should use [`load_project_model`] instead.
pub fn load_project_file(path: &Path) -> std::result::Result<model::ProjectFile, String> {
    load_project_model(path).map_err(|err| err.to_string())
}

/// Human-readable display name for `file`: `project.name` trimmed of
/// surrounding whitespace, or `"Untitled"` when the name is empty or
/// all whitespace. (A freshly created project from
/// [`default_project_file`] carries the non-blank name
/// `"Untitled Project"`, which is returned as-is; the `"Untitled"`
/// fallback here is for loaded/hand-built files with a blank name.)
/// File-stem fallbacks, if wanted, are the caller's job — this helper
/// looks at the project name only.
pub fn project_display_name(file: &model::ProjectFile) -> String {
    let trimmed = file.project.name.trim();
    if trimmed.is_empty() {
        "Untitled".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Human-readable display name derived from a project file `path`:
/// the path-based counterpart to [`project_display_name`] (which
/// takes a loaded [`model::ProjectFile`] and reads its `name` field).
///
/// This function adds no fallback semantics of its own — it delegates
/// entirely to [`crate::welcome::recent_display_name`]. All trimming,
/// file-stem derivation (only the trailing extension is removed),
/// dotfile handling, and the no-file-name fallback are therefore
/// exactly `welcome`'s, as documented there.
pub fn project_path_display_name(path: &Path) -> String {
    crate::welcome::recent_display_name(path)
}

/// Full file name derived from a project file `path`: the lossy,
/// trimmed [`Path::file_name`], with the extension kept verbatim.
///
/// This is distinct from its two sibling display-name helpers:
///
/// * [`project_display_name`] takes a loaded [`model::ProjectFile`]
///   and reads the project's `name` field (fallback `"Untitled"`) —
///   it never looks at a path at all.
/// * [`project_path_display_name`] takes a `&Path` but derives the
///   file *stem*, stripping the trailing extension
///   (`projects/my.film.oreel` -> `my.film`), via
///   [`crate::welcome::recent_display_name`].
/// * [`project_file_name`] (this helper) also takes a `&Path`, but
///   returns the whole final component including extension
///   (`projects/my.film.oreel` -> `my.film.oreel`), for callers that
///   need to show or compare the actual file name on disk.
///
/// When `path` has no file name (`None`, e.g. a root or empty path)
/// or the file name is empty after trimming, this falls back to
/// [`crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME`] — the same
/// fallback [`project_path_display_name`] ultimately uses, reused
/// here rather than duplicating the literal. Pure: no filesystem
/// access, and non-UTF-8 components are replaced lossily rather
/// than panicking.
pub fn project_file_name(path: &Path) -> String {
    if let Some(file_name) = path.file_name() {
        let file_name = file_name.to_string_lossy();
        let file_name = file_name.trim();
        if !file_name.is_empty() {
            return file_name.to_string();
        }
    }
    crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME.to_string()
}

/// Format a byte count as a human-readable, 1024-based size label.
///
/// Units are `B`, `KiB`, `MiB`, and `GiB` (1024-based: 1 KiB = 1024 B,
/// 1 MiB = 1024 KiB, 1 GiB = 1024 MiB), capped at `GiB` — larger counts
/// stay in GiB (1 TiB formats as `"1024 GiB"`) rather than gaining a
/// `TiB` unit. Values under 1024 are shown as a plain integer byte
/// count with no decimal (`0` -> `"0 B"`, `1023` -> `"1023 B"`).
/// Larger values are shown with exactly one decimal place, rounded to
/// the nearest tenth, with a trailing `".0"` trimmed (`1024` ->
/// `"1 KiB"`, `1536` -> `"1.5 KiB"`, `10240` -> `"10 KiB"`,
/// `1048576` -> `"1 MiB"`, `1073741824` -> `"1 GiB"`).
pub fn format_file_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["KiB", "MiB", "GiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let formatted = format!("{value:.1}");
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} {}", UNITS[unit])
}

/// Human-readable size label for the file at `path`: the byte length
/// from [`fs::metadata`] formatted via [`format_file_size`] (so an
/// empty file is `"0 B"` and a 1536-byte file is `"1.5 KiB"`).
///
/// On any metadata error (missing file, permission failure, ...) this
/// returns exactly `"unknown size"` — no path, error text, or fallback
/// size is mixed in — so callers can show the label verbatim.
pub fn project_file_size_label(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(metadata) => format_file_size(metadata.len()),
        Err(_) => "unknown size".to_owned(),
    }
}

/// Whether the file at `path` was modified strictly after the file at
/// `other`, comparing both files' [`fs::Metadata::modified`] times.
///
/// Returns `true` only when both metadata lookups succeed, both
/// `modified()` times are available, and `path`'s time is strictly
/// greater than `other`'s — equal times and self-comparisons are
/// `false`. Any error (missing file, permission failure, platform
/// without a modification time, ...) yields `false`; this helper
/// never panics. Callers needing the error itself should query
/// [`fs::metadata`] directly.
pub fn project_file_newer_than(path: &Path, other: &Path) -> bool {
    let modified = |candidate: &Path| fs::metadata(candidate).and_then(|m| m.modified());
    match (modified(path), modified(other)) {
        (Ok(path_modified), Ok(other_modified)) => path_modified > other_modified,
        _ => false,
    }
}

/// Modification time of the file at `path` as nanoseconds since the
/// Unix epoch (`1970-01-01T00:00:00Z`), as a signed `i128`.
///
/// Returns `Some(nanos)` only when [`fs::metadata`] succeeds,
/// `modified()` is available, the time is at or after the epoch, and
/// the count fits in `i128`. Returns `None` on any metadata /
/// `modified()` error and for a pre-epoch modification time —
/// pre-epoch times are deliberately reported as `None`, not as a
/// negative count. This helper never panics.
pub fn project_modified_unix_nanos(path: &Path) -> Option<i128> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    i128::try_from(duration.as_nanos()).ok()
}

/// Human-readable modification-time label for the file at `path`:
/// its [`fs::Metadata::modified`] time formatted in UTC as
/// `YYYY-MM-DD HH:MM` (24-hour, zero-padded, seconds dropped — e.g.
/// Unix `1_700_000_000` -> `"2023-11-14 22:13"`).
///
/// The timestamp is converted to Unix seconds via the existing
/// private [`unix_secs_from_system_time`] helper, then to a civil
/// date/time by [`format_unix_secs_utc_label`]'s local
/// civil-from-days implementation — this crate has no `chrono`
/// dependency (see `Cargo.toml`), so none is added here.
///
/// On any metadata error (missing file, permission failure, ...) —
/// or when `modified()` is unavailable — this returns exactly
/// `"unknown"`, with no path or error text mixed in, so callers can
/// show the label verbatim. This helper never panics.
pub fn project_modified_label(path: &Path) -> String {
    match fs::metadata(path).and_then(|metadata| metadata.modified()) {
        Ok(modified) => {
            format_unix_secs_utc_label(unix_secs_from_system_time(modified))
        }
        Err(_) => "unknown".to_owned(),
    }
}

/// Format Unix `secs` (negative before the epoch) in UTC as
/// `YYYY-MM-DD HH:MM`.
///
/// Local civil-from-days conversion (Howard Hinnant's algorithm,
/// `civil_from_days`): shifting the epoch to 0000-03-01 makes the
/// leap-day the last day of the shifted year, so the arithmetic
/// below needs no month-length table and no iteration. Intermediate
/// math is `i128`, so even the `i64`-saturating extremes produced by
/// [`unix_secs_from_system_time`] cannot overflow. Pre-epoch values
/// use Euclidean (floor) division, so `-1` correctly yields
/// `"1969-12-31 23:59"`. Years outside `0000..=9999` print with
/// their natural/sign-extended width via `{year:04}`.
fn format_unix_secs_utc_label(secs: i64) -> String {
    let secs = i128::from(secs);
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;

    // civil_from_days: `z` counts days from 0000-03-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // day of era, [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of shifted year, [0, 365]
    let mp = (5 * doy + 2) / 153; // month index, Mar = 0 .. Feb = 11
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    // Jan/Feb belong to the next civil year in the shifted reckoning.
    let year = if month <= 2 { year + 1 } else { year };

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Report produced by [`validate_project_file`] /
/// [`validate_project_path`]: every problem found, split by severity.
/// Validation never mutates the project it inspects (it takes
/// `&ProjectFile`), and a project with only warnings is still valid.
///
/// Severity policy, applied consistently by the checks below:
///
/// * **Errors** are structural impossibilities — states the typed
///   model cannot meaningfully render or resolve: non-positive
///   composition size / frame rate, duplicate track ids, clips whose
///   `media_id` is absent from the media library, clips with a
///   non-positive or non-finite duration, and clips placed before
///   the timeline origin (negative or non-finite `start_time`).
/// * **Warnings** are oddities a reader can recover from or that are
///   resolved at playback: clips overlapping on the same track, and
///   a `timeline.duration` that falls short of the latest clip end
///   (the stored duration is a derived value, so a stale one does
///   not make the project unusable).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectValidation {
    /// Structural problems (see the severity policy above); empty
    /// means the project is usable.
    pub errors: Vec<String>,
    /// Recoverable oddities that do not invalidate the project.
    pub warnings: Vec<String>,
}

impl ProjectValidation {
    /// Whether the project is usable: no errors were found.
    /// Warnings alone do not invalidate a project.
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Validate a typed project without mutating it, reporting every
/// problem found (see [`ProjectValidation`] for the severity policy).
///
/// Checks, all over the main timeline (`project.timeline`; nested
/// `sequences` timelines are out of scope):
///
/// * **Error** — `settings.width` / `settings.height` not `> 0`.
/// * **Error** — `settings.frame_rate` not finite or not `> 0`.
/// * **Error** — a track id used by more than one track (one error
///   per duplicated id, naming the tracks involved).
/// * **Error** — a clip whose `media_id` is not the id of any item
///   in `media_library.items`.
/// * **Error** — a clip whose `duration` is not finite or not `> 0`.
/// * **Error** — a clip whose `start_time` is not finite or `< 0`:
///   the timeline has no time before its origin, so such a placement
///   is structurally impossible (unlike the warning-level oddities
///   below, it cannot be recovered by re-deriving a stored value).
/// * **Warning** — clips overlapping on the same track (one warning
///   per clip that starts before the latest end of an earlier clip
///   on its track; clips that merely touch end-to-start do not
///   overlap). The warning carries the track id/name and both clip
///   ids. Only clips with a finite, non-negative start and a finite,
///   positive duration participate (the others already drew errors).
/// * **Warning** — `timeline.duration` is shorter than the maximum
///   end (`start_time + duration`) over all participating clips
///   above, or is `NaN`. The warning reports both values.
///
/// Every message names the project, track, clip, or media ids (and
/// track names) involved, plus the offending value where relevant.
pub fn validate_project_file(file: &model::ProjectFile) -> ProjectValidation {
    let project = &file.project;
    let mut validation = ProjectValidation::default();
    let project_label = format!("project \"{}\" (id \"{}\")", project.name, project.id);

    let settings = &project.settings;
    if settings.width <= 0 {
        validation.errors.push(format!(
            "{project_label}: settings.width must be > 0, got {}",
            settings.width
        ));
    }
    if settings.height <= 0 {
        validation.errors.push(format!(
            "{project_label}: settings.height must be > 0, got {}",
            settings.height
        ));
    }
    if !settings.frame_rate.is_finite() || settings.frame_rate <= 0.0 {
        validation.errors.push(format!(
            "{project_label}: settings.frame_rate must be > 0 and finite, got {}",
            settings.frame_rate
        ));
    }

    // Duplicate track ids: one error per duplicated id, naming the
    // tracks sharing it. `BTreeMap` keeps the reports sorted by id.
    let mut track_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for track in &project.timeline.tracks {
        *track_counts.entry(track.id.as_str()).or_default() += 1;
    }
    for (track_id, count) in &track_counts {
        if *count > 1 {
            let names: Vec<String> = project
                .timeline
                .tracks
                .iter()
                .filter(|track| track.id == *track_id)
                .map(|track| format!("\"{}\"", track.name))
                .collect();
            validation.errors.push(format!(
                "{project_label}: timeline: duplicate track id \"{track_id}\" appears {count} \
                 times (tracks {})",
                names.join(", ")
            ));
        }
    }

    let media_ids: HashSet<&str> = project
        .media_library
        .items
        .iter()
        .map(|item| item.id.as_str())
        .collect();

    // Maximum clip end over clips that can be placed on the timeline
    // at all (finite, non-negative start; finite, positive duration;
    // finite end). Invalid clips already produced errors above and
    // must not also skew the timeline-duration warning.
    let mut max_clip_end: Option<f64> = None;

    for track in &project.timeline.tracks {
        let track_label = format!("track \"{}\" (id \"{}\")", track.name, track.id);
        for clip in &track.clips {
            let clip_label = format!("clip \"{}\"", clip.id);
            if !media_ids.contains(clip.media_id.as_str()) {
                validation.errors.push(format!(
                    "{project_label}: {track_label}: {clip_label}: references missing \
                     media_id \"{}\" (not found in media library)",
                    clip.media_id
                ));
            }
            let duration_ok = clip.duration.is_finite() && clip.duration > 0.0;
            if !duration_ok {
                validation.errors.push(format!(
                    "{project_label}: {track_label}: {clip_label}: duration must be > 0 \
                     and finite, got {}",
                    clip.duration
                ));
            }
            let start_ok = clip.start_time.is_finite() && clip.start_time >= 0.0;
            if !start_ok {
                validation.errors.push(format!(
                    "{project_label}: {track_label}: {clip_label}: start_time must be \
                     >= 0 and finite, got {}",
                    clip.start_time
                ));
            }
            if start_ok && duration_ok {
                let end = clip.start_time + clip.duration;
                if end.is_finite() {
                    max_clip_end = Some(max_clip_end.map_or(end, |max| max.max(end)));
                }
            }
        }

        // Overlaps within this track: walk placeable clips in start
        // order and warn on each clip that starts before the latest
        // end seen so far (tracked alongside the clip owning it, so
        // a long clip overlapping several later ones is reported
        // against each). End-to-start touching is not an overlap.
        let mut placeable: Vec<&model::Clip> = track
            .clips
            .iter()
            .filter(|clip| {
                clip.start_time.is_finite()
                    && clip.start_time >= 0.0
                    && clip.duration.is_finite()
                    && clip.duration > 0.0
                    && (clip.start_time + clip.duration).is_finite()
            })
            .collect();
        placeable.sort_by(|a, b| {
            a.start_time
                .partial_cmp(&b.start_time)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut latest_end: Option<f64> = None;
        let mut latest_clip: Option<&model::Clip> = None;
        for clip in placeable {
            let end = clip.start_time + clip.duration;
            if let (Some(previous_end), Some(previous_clip)) = (latest_end, latest_clip) {
                if clip.start_time < previous_end {
                    validation.warnings.push(format!(
                        "{project_label}: {track_label}: clip \"{}\" (start_time {}, \
                         duration {}) overlaps clip \"{}\" (start_time {}, duration {}) \
                         on the same track",
                        clip.id,
                        clip.start_time,
                        clip.duration,
                        previous_clip.id,
                        previous_clip.start_time,
                        previous_clip.duration,
                    ));
                }
            }
            if latest_end.is_none_or(|max| end > max) {
                latest_end = Some(end);
                latest_clip = Some(clip);
            }
        }
    }

    if let Some(max_end) = max_clip_end {
        let timeline_duration = project.timeline.duration;
        if timeline_duration.is_nan() {
            validation.warnings.push(format!(
                "{project_label}: timeline: duration is NaN, but clips end at \
                 {max_end} (maximum clip end)"
            ));
        } else if timeline_duration < max_end {
            validation.warnings.push(format!(
                "{project_label}: timeline: duration {timeline_duration} is less than \
                 the maximum clip end {max_end}"
            ));
        }
    }

    validation
}

/// Load the project at `path` as a typed
/// [`model::ProjectFile`] (see [`load_project_file`]) and
/// [`validate_project_file`] it, without modifying the file or the
/// loaded model in any persistent way.
///
/// A load failure (missing file, invalid JSON, unsupported schema
/// version, ...) is an `Err` carrying the loader's message; a
/// successfully loaded but invalid project is an `Ok` report whose
/// [`ProjectValidation::errors`] describe the problems — validation
/// findings are data, not load errors.
pub fn validate_project_path(path: &Path) -> std::result::Result<ProjectValidation, String> {
    let file = load_project_file(path)?;
    Ok(validate_project_file(&file))
}

/// The single `Err` message for a failed validation: the first error,
/// plus `(+N more)` when further errors were found. `None` when the
/// report has no errors (warnings alone never fail a save).
fn project_validation_failure(validation: &ProjectValidation) -> Option<String> {
    let first = validation.errors.first()?;
    let extra = validation.errors.len() - 1;
    if extra > 0 {
        Some(format!("project validation failed: {first} (+{extra} more)"))
    } else {
        Some(format!("project validation failed: {first}"))
    }
}

/// Save `file` to `path` only if it passes [`validate_project_file`]
/// with no errors.
///
/// Validation runs first, before any filesystem access for writing:
/// when the report's errors are non-empty this returns
/// `Err("project validation failed: {first error} (+N more)")` (the
/// `(+N more)` suffix appears only when there are further errors)
/// **without writing anything** — no file is created at `path`, an
/// existing file at `path` is left untouched (content and mtime
/// preserved, and no rolling `.bak`/temp files are produced), and the
/// underlying atomic save is never entered.
///
/// Warnings do **not** block the save: a project whose validation has
/// only warnings (e.g. clips overlapping on the same track, or a
/// `timeline.duration` shorter than the latest clip end) is written
/// exactly as a clean project is; the warnings are simply not
/// surfaced by this `String`-error wrapper. Callers that need them
/// should call [`validate_project_file`] themselves.
///
/// When validation passes (warnings allowed), this delegates to
/// [`save_project_model`], mapping any filesystem/serialization
/// failure through [`ProjectIoError`]'s `Display` into the `Err`
/// string.
pub fn save_project_model_validated(
    path: &Path,
    file: &model::ProjectFile,
) -> std::result::Result<(), String> {
    if let Some(message) = project_validation_failure(&validate_project_file(file)) {
        return Err(message);
    }
    save_project_model(path, file).map_err(|err| err.to_string())
}

/// Save-As form of [`save_project_model_validated`]: save `file` to
/// `path`, returning the path written, only if it passes
/// [`validate_project_file`] with no errors.
///
/// Mirrors [`save_project_as`]'s argument order and return value
/// (`(file, path) -> Result<PathBuf, String>`) as a drop-in validated
/// replacement for it (which in turn delegates to
/// [`save_project_model`] / [`save_project`]'s atomic write/rename,
/// including the rolling `.bak` on overwrite). Validation runs
/// first, before any filesystem access for writing: on errors it
/// returns the same
/// `Err("project validation failed: {first error} (+N more)")` as
/// [`save_project_model_validated`] **without writing** (no file
/// created, an existing file at `path` untouched, no `.bak`/temp
/// litter). Warnings alone do not block the save (see
/// [`save_project_model_validated`]).
pub fn save_project_as_validated(
    file: &model::ProjectFile,
    path: &Path,
) -> std::result::Result<PathBuf, String> {
    if let Some(message) = project_validation_failure(&validate_project_file(file)) {
        return Err(message);
    }
    save_project_as(file, path)
}

/// Canonical autosave sibling path for `project_path`:
/// `<parent>/<stem>.autosave.oreel` — e.g. `movie.oreel` autosaves to
/// `movie.autosave.oreel` beside it, `w5.openreel.json` to
/// `w5.openreel.autosave.oreel`, and an extensionless `movie` to
/// `movie.autosave.oreel`. The final extension (if any) is replaced
/// wholesale; paths with no usable file stem use `project` as the stem.
///
/// `crate::autosave` owns only autosave *scheduling* (`AutosaveState`)
/// and defines no path convention, so this function is the single
/// source for the autosave location: anything that writes or looks
/// for an autosave file must derive the path through here so the two
/// sides always agree.
pub fn autosave_path_for(project_path: &Path) -> PathBuf {
    let stem = project_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("project");
    let file_name = format!("{stem}.autosave.oreel");
    if project_path.file_name().is_some() {
        project_path.with_file_name(file_name)
    } else {
        match project_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
            _ => PathBuf::from(file_name),
        }
    }
}

/// The parent directory of `path`, when it has a non-empty one.
///
/// Pure path computation: this never touches the filesystem. It
/// returns `None` when `path.parent()` is `None` (e.g. `""` or a
/// root) or when the parent is empty — a bare file name such as
/// `"movie.oreel"` has parent `Some("")` in `std`, which is filtered
/// out here because an empty parent denotes the current directory
/// rather than a directory to create or check. Otherwise the parent
/// is returned as an owned [`PathBuf`].
pub fn parent_dir_of(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.to_path_buf())
}

/// Create the parent directory of `path` (including any missing
/// ancestors) so a file can be written at `path`.
///
/// When `path` has no parent or an empty parent — a bare file name
/// in the current working directory, e.g. `"movie.oreel"` — this is
/// a no-op returning `Ok(())`: the current directory already exists
/// and there is nothing to create (see [`parent_dir_of`], which
/// filters the empty parent out). Otherwise the parent is created
/// with `fs::create_dir_all`; on failure the returned error names
/// the parent path that could not be created.
pub fn ensure_parent_dir(path: &Path) -> std::result::Result<(), String> {
    let Some(parent) = parent_dir_of(path) else {
        return Ok(());
    };
    fs::create_dir_all(&parent).map_err(|err| {
        format!(
            "failed to create parent directory {}: {err}",
            parent.display()
        )
    })
}

/// Seconds without a heartbeat before a project-lock holder is
/// considered stale and its lock may be taken over (`PROJECT-LOCK-DESIGN.md`
/// §3.1: heartbeat every 30 s, so this is 4 missed beats).
pub const PROJECT_LOCK_STALE_S: i64 = 120;

/// Default interval between project-lock heartbeat beats spawned by
/// [`ProjectLockGuard::acquire`] (design §3.1: every 30 s, so the
/// 120 s stale threshold in [`PROJECT_LOCK_STALE_S`] tolerates 4
/// missed beats).
pub const PROJECT_LOCK_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// On-disk body and in-memory identity of a project-lock holder: who
/// holds the lock beside a project file, since when, and when it last
/// beat. Serialized as JSON with the field names below (the brief's
/// 4-field shape plus `heartbeat_unix`); all fields are required for a
/// lock body to parse (see [`read_project_lock`]).
///
/// Ownership checks ([`refresh_project_lock`] / [`release_project_lock`])
/// key on the `(pid, started_at_unix)` pair only, so a refresh or
/// release can never rewrite or delete a successor's lock: after a
/// takeover the file names the successor's pair. `heartbeat_unix` is
/// caller-maintained: acquire writes the supplied body as-is, and a
/// heartbeat beat refreshes by passing a body whose `heartbeat_unix`
/// is the beat time (identity fields unchanged).
///
/// `pid == 0` is reserved: real holders pass `std::process::id()`
/// (non-zero), so a `HeldBy` carrying `pid == 0` from
/// [`try_acquire_project_lock`] is the synthetic holder for a young but
/// unreadable lock file (see there), never a real process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLockInfo {
    /// Process id of the holding instance.
    pub pid: u32,
    /// Host name of the holding machine (display only; staleness here
    /// is heartbeat-based, never host-based).
    pub hostname: String,
    /// Unix seconds when the holding process started (ownership key,
    /// paired with `pid`).
    pub started_at_unix: i64,
    /// Holding app's version string (display/diagnostics only).
    pub app_version: String,
    /// Unix seconds of the holder's last heartbeat beat.
    pub heartbeat_unix: i64,
}

/// Failure to acquire a project lock (see [`try_acquire_project_lock`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockAcquireError {
    /// Another instance holds the lock. Carries the holder's info:
    /// either parsed from the existing lock file (fresh heartbeat), or
    /// a synthetic holder with `pid == 0`, empty
    /// `hostname`/`app_version`, and
    /// `started_at_unix == heartbeat_unix == <lock file mtime>` when
    /// the existing lock file is young but unreadable/corrupt (a
    /// writer may be mid-write; see [`try_acquire_project_lock`]).
    HeldBy(ProjectLockInfo),
    /// Filesystem (or serialization) failure, as a message. The lock
    /// path's parent directory must already exist: there is no
    /// permission to create it, so a missing parent is an `Io` here.
    Io(String),
}

impl fmt::Display for LockAcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockAcquireError::HeldBy(info) => write!(
                f,
                "project is locked by pid {} on {} (started {}, heartbeat {})",
                info.pid, info.hostname, info.started_at_unix, info.heartbeat_unix
            ),
            LockAcquireError::Io(message) => write!(f, "project lock error: {message}"),
        }
    }
}

impl std::error::Error for LockAcquireError {}

/// Lock-file sibling path for `project_path`: `.<basename>.lock` in
/// the same directory — `movie.oreel` -> `.movie.oreel.lock`,
/// `w5.openreel.json` -> `.w5.openreel.json.lock`, extensionless
/// `movie` -> `.movie.lock`, bare `movie.oreel` -> `.movie.oreel.lock`.
///
/// Spelling decision (design §2.1, option B — desktop parity): the
/// leading dot plus the *full* basename (not `Path::file_stem`, so
/// `movie.oreel` and `movie.json` never share a lock) matches Electron
/// (`lockPathFor` in `apps/desktop/src/main/project-lock.ts`) and Tauri
/// (`lock_path_for` in `apps/desktop-tauri/.../commands/fs.rs`), so
/// instances of any shell conflict on the same physical file. Writing
/// the brief-literal `movie.oreel.lock` instead would make native
/// locks invisible to the other shells. Paths with no usable file
/// name (empty, `..`, trailing root) fall back to the stem `project`
/// (`.project.lock` beside the parent, mirroring
/// [`autosave_path_for`]'s fallback), since this signature returns a
/// plain `PathBuf` and cannot report "unresolvable".
pub fn lock_path_for(project_path: &Path) -> PathBuf {
    let mut file_name = OsString::from(".");
    match project_path.file_name() {
        Some(name) => file_name.push(name),
        None => file_name.push("project"),
    }
    file_name.push(".lock");
    if project_path.file_name().is_some() {
        project_path.with_file_name(file_name)
    } else {
        match project_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
            _ => PathBuf::from(file_name),
        }
    }
}

/// Whether the holder described by `info` is stale at `now_unix`: its
/// last heartbeat is more than [`PROJECT_LOCK_STALE_S`] seconds in the
/// past (age `> 120`; exactly 120 s is still held). Pure and
/// saturating: extreme timestamps never panic or wrap.
///
/// A heartbeat in the *future* is never stale — the age saturates to
/// 0 (design §3.1: "stealing on future dates" is worse than waiting;
/// a fast-clock holder's lock blocks takeover until real time passes
/// its heartbeat + 120 s, §10.3 there). There is deliberately no
/// "future by more than 300 s is stale" rule.
pub fn lock_is_stale(info: &ProjectLockInfo, now_unix: i64) -> bool {
    now_unix.saturating_sub(info.heartbeat_unix) > PROJECT_LOCK_STALE_S
}

/// Parse a lock-file body into [`ProjectLockInfo`]: the single parser
/// behind [`read_project_lock`] and [`project_lock_holder`], so both
/// agree exactly on what a well-formed lock body is.
fn parse_project_lock_info(
    text: &str,
) -> std::result::Result<ProjectLockInfo, serde_json::Error> {
    serde_json::from_str(text)
}

/// Read and parse the lock file at `lock_path`. Returns `None` on any
/// failure — missing file, unreadable, non-UTF8, invalid JSON, or JSON
/// whose fields are missing/wrongly typed for [`ProjectLockInfo`].
/// Never panics on I/O.
pub fn read_project_lock(lock_path: &Path) -> Option<ProjectLockInfo> {
    let text = fs::read_to_string(lock_path).ok()?;
    parse_project_lock_info(&text).ok()
}

/// Pure-read probe of whoever currently holds `path`'s project lock:
/// resolves [`lock_path_for`], reads that file if it exists, and parses
/// it with the same parser as [`read_project_lock`]
/// (`parse_project_lock_info`).
///
/// Unlike [`read_project_lock`] — which takes a lock path and collapses
/// every failure to `None` — this takes the *project* path and
/// distinguishes the cases:
///
/// * missing lock file (including a missing parent directory) ->
///   `Ok(None)`: nobody holds the lock;
/// * present and well-formed -> `Ok(Some(holder))`, whatever the
///   holder's heartbeat age: staleness is *not* filtered here (use
///   [`lock_is_stale`]); [`try_acquire_project_lock`] remains the
///   authority on takeover;
/// * present but malformed (invalid JSON, or missing/wrongly-typed
///   fields for [`ProjectLockInfo`]) -> `Err` naming both the project
///   `path` and the lock path;
/// * any other read failure (unreadable, non-UTF8, a directory at the
///   lock path, ...) -> `Err` likewise naming both paths.
///
/// This is a pure read: it creates, modifies, and deletes nothing,
/// takes no lock, and never removes a stale holder. Callers wanting to
/// *become* the holder go through [`try_acquire_project_lock`] /
/// [`ProjectLockGuard::acquire`] instead.
pub fn project_lock_holder(
    path: &Path,
) -> std::result::Result<Option<ProjectLockInfo>, String> {
    let lock_path = lock_path_for(path);
    let text = match fs::read_to_string(&lock_path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "failed to read project lock for {} ({}): {err}",
                path.display(),
                lock_path.display()
            ))
        }
    };
    match parse_project_lock_info(&text) {
        Ok(info) => Ok(Some(info)),
        Err(err) => Err(format!(
            "malformed project lock for {} ({}): {err}",
            path.display(),
            lock_path.display()
        )),
    }
}

/// Whether `path` is locked by a holder other than `my_pid`: `true`
/// exactly when [`project_lock_holder`] returns `Ok(Some(holder))`
/// with `holder.pid != my_pid`.
///
/// Staleness is deliberately not considered (this helper has no clock
/// input): a parseable lock naming another pid counts as locked
/// elsewhere however old its heartbeat is — [`lock_is_stale`] /
/// [`try_acquire_project_lock`] decide takeover. Missing, malformed,
/// or unreadable locks are `false` (matching this module's other
/// `bool` probes, which are `false` on error), and the check is a
/// pure read via [`project_lock_holder`].
pub fn project_is_locked_elsewhere(path: &Path, my_pid: u32) -> bool {
    match project_lock_holder(path) {
        Ok(Some(holder)) => holder.pid != my_pid,
        _ => false,
    }
}

/// Acquire the project lock for `project_path` exclusively for the
/// holder described by `info`, returning the lock path written
/// ([`lock_path_for`]). Advisory only: cooperating OpenReel instances
/// honour it, other tools ignore it. This core spawns no heartbeat
/// thread — [`ProjectLockGuard::acquire`] wraps it with one, and
/// stateless callers beat via [`refresh_project_lock`] themselves.
///
/// `now_unix` is injected (production: current Unix seconds) so
/// staleness decisions are deterministically testable; it is compared
/// against the *existing* holder's `heartbeat_unix` (and, for an
/// unreadable existing lock, the lock file's mtime). `info` is
/// written as-is, so callers should pass their current heartbeat.
///
/// Algorithm:
///
/// * `create_new` (O_EXCL) the lock file and write `info` as JSON in
///   one write. Success -> `Ok(lock_path)`. A write failure removes
///   the partial file we just created before reporting the error.
/// * `AlreadyExists` -> read the existing lock:
///   * readable and fresh ([`lock_is_stale`] false, future heartbeats
///     included) -> `Err(HeldBy(existing))`, file untouched. This
///     includes a re-entrant acquire with the same `info` (the core
///     is stateless; beat with [`refresh_project_lock`] instead).
///   * readable and stale -> remove it and retry the exclusive
///     create exactly once. Losing that race to a third instance
///     reports `HeldBy` the new holder (or `Io` contention when the
///     new file is unreadable at that instant).
///   * unreadable/corrupt ([`read_project_lock`] is `None`): the
///     file's mtime decides, per design §3.1's unreadable rule. Age
///     by mtime over [`PROJECT_LOCK_STALE_S`] -> stale, same
///     remove + retry-once takeover. Age `<= 120` (future mtimes
///     included) -> `Err(HeldBy(synthetic))` with `pid == 0`, empty
///     `hostname`/`app_version`, and `started_at_unix ==
///     heartbeat_unix == mtime`; file untouched. This grace covers a
///     holder caught mid-write (create or heartbeat truncate-rewrite).
///     If the file instead vanished between the failed create and
///     the read (holder released just then), the retry create
///     proceeds. A lock path that exists but is not a regular file
///     (e.g. a directory) is `Err(Io(..))`.
/// * Any other I/O failure (missing/read-only parent directory,
///   permission, ...) -> `Err(Io(message))`. The parent directory is
///   *not* created.
///
/// Never panics on I/O or serialization failure.
pub fn try_acquire_project_lock(
    project_path: &Path,
    info: &ProjectLockInfo,
    now_unix: i64,
) -> std::result::Result<PathBuf, LockAcquireError> {
    let lock_path = lock_path_for(project_path);
    let text =
        serde_json::to_string(info).map_err(|err| LockAcquireError::Io(err.to_string()))?;
    for attempt in 0..2 {
        match create_new_lock_file(&lock_path, &text) {
            Ok(()) => return Ok(lock_path),
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists => {
                return Err(LockAcquireError::Io(err.to_string()));
            }
            Err(_) => {}
        }
        if attempt == 1 {
            // Lost the takeover retry to a racer: report whoever
            // holds it now (or contention when unreadable right now).
            return Err(match read_project_lock(&lock_path) {
                Some(existing) => LockAcquireError::HeldBy(existing),
                None => LockAcquireError::Io(format!(
                    "project lock contention at {}",
                    lock_path.display()
                )),
            });
        }
        match read_project_lock(&lock_path) {
            Some(existing) if !lock_is_stale(&existing, now_unix) => {
                return Err(LockAcquireError::HeldBy(existing));
            }
            Some(_) => {}
            None => match fs::metadata(&lock_path) {
                Ok(metadata) if !metadata.is_file() => {
                    return Err(LockAcquireError::Io(format!(
                        "project lock path is not a regular file: {}",
                        lock_path.display()
                    )));
                }
                Ok(metadata) => match metadata.modified() {
                    Ok(modified) => {
                        let mtime_unix = unix_secs_from_system_time(modified);
                        if now_unix.saturating_sub(mtime_unix) <= PROJECT_LOCK_STALE_S {
                            return Err(LockAcquireError::HeldBy(ProjectLockInfo {
                                pid: 0,
                                hostname: String::new(),
                                started_at_unix: mtime_unix,
                                app_version: String::new(),
                                heartbeat_unix: mtime_unix,
                            }));
                        }
                        // Older than the stale threshold: fall through
                        // to the remove + retry below.
                    }
                    Err(err) => return Err(LockAcquireError::Io(err.to_string())),
                },
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    // Vanished between create and read (just released):
                    // fall through to the retry create below.
                }
                Err(err) => return Err(LockAcquireError::Io(err.to_string())),
            },
        }
        // Stale holder (readable or unreadable-by-mtime) or vanished:
        // remove and retry the exclusive create once (loop attempt 1).
        if let Err(err) = fs::remove_file(&lock_path) {
            if err.kind() != io::ErrorKind::NotFound {
                return Err(LockAcquireError::Io(err.to_string()));
            }
        }
    }
    Err(LockAcquireError::Io(format!(
        "project lock contention at {}",
        lock_path.display()
    )))
}

/// Heartbeat-refresh the lock at `lock_path` with `info`: rewrite the
/// file with `info` as JSON (callers pass their identity fields
/// unchanged with a fresh `heartbeat_unix`) and return `true`.
///
/// Safety: the existing file is read first and rewritten only when
/// its `(pid, started_at_unix)` pair equals `info`'s. On mismatch —
/// a successor's lock after a takeover, a foreign pid/started, or a
/// missing/corrupt file — returns `false` and leaves the file (or its
/// absence) untouched, so a beaten-down holder stands down instead of
/// fighting its successor. I/O and serialization failures also return
/// `false`. The rewrite truncates-then-writes like the desktop
/// heartbeat; concurrent acquirers tolerate the momentary empty file
/// via the young-unreadable rule in [`try_acquire_project_lock`].
pub fn refresh_project_lock(lock_path: &Path, info: &ProjectLockInfo) -> bool {
    let existing = match read_project_lock(lock_path) {
        Some(existing) => existing,
        None => return false,
    };
    if existing.pid != info.pid || existing.started_at_unix != info.started_at_unix {
        return false;
    }
    let text = match serde_json::to_string(info) {
        Ok(text) => text,
        Err(_) => return false,
    };
    fs::write(lock_path, text.as_bytes()).is_ok()
}

/// Release the lock at `lock_path`: delete the file and return `true`
/// only when its `(pid, started_at_unix)` pair equals the supplied
/// pair (the caller's own identity from acquire time).
///
/// On mismatch — a successor's lock after a takeover, a foreign
/// file, or a missing/corrupt lock — returns `false` and deletes
/// nothing, so quitting never removes another holder's lock. Any
/// I/O failure on the delete itself also returns `false`.
pub fn release_project_lock(lock_path: &Path, pid: u32, started_at_unix: i64) -> bool {
    let existing = match read_project_lock(lock_path) {
        Some(existing) => existing,
        None => return false,
    };
    if existing.pid != pid || existing.started_at_unix != started_at_unix {
        return false;
    }
    fs::remove_file(lock_path).is_ok()
}

/// Current Unix time in seconds (negative if the system clock is
/// before the epoch), saturating at the `i64` extremes (via the
/// `unix_secs_from_system_time` helper). Production clock for lock
/// acquisition/heartbeat beats; [`try_acquire_project_lock`] still
/// takes its `now_unix` injected for deterministic staleness tests.
pub(crate) fn now_unix() -> i64 {
    unix_secs_from_system_time(SystemTime::now())
}

/// Host name for a new lock holder, from the standard environment only
/// (`COMPUTERNAME`, then `HOSTNAME`), falling back to `"unknown"` when
/// neither is set to a non-empty value. Display only — staleness is
/// heartbeat-based, never host-based (see [`ProjectLockInfo::hostname`]).
fn lock_hostname() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| {
            let value = std::env::var(key).ok()?;
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// Owned project lock: the acquired lock file plus the heartbeat thread
/// keeping it fresh, released on [`release`](ProjectLockGuard::release)
/// or on drop.
///
/// Obtained via [`ProjectLockGuard::acquire`], which builds the
/// [`ProjectLockInfo`] from this process (`pid`, hostname from the
/// environment, `started_at_unix` and `heartbeat_unix` both the acquire
/// time) and acquires through [`try_acquire_project_lock`]. A thread
/// named `"openreel-project-lock"` then beats every
/// [`PROJECT_LOCK_HEARTBEAT_INTERVAL`] via [`refresh_project_lock`] with
/// `heartbeat_unix` updated to the beat time (identity fields
/// unchanged; the thread owns its own copy of the info).
/// `refresh_project_lock` only rewrites when the on-disk
/// `(pid, started_at_unix)` pair still matches, so a beat that finds a
/// missing/replaced lock sets the lost flag (see
/// [`lost`](ProjectLockGuard::lost)) and the thread exits instead of
/// fighting a successor.
///
/// The thread sleeps in `recv_timeout` on a stop channel, so
/// [`release`](ProjectLockGuard::release)/drop wake it immediately
/// rather than waiting out the beat interval. `release` stops and
/// joins the thread, then deletes the lock file through
/// [`release_project_lock`], returning whether that delete happened
/// (`false` when the lock was already lost). Dropping without
/// releasing does the same best-effort (stop + join + guarded delete)
/// and never panics.
pub struct ProjectLockGuard {
    lock_path: PathBuf,
    info: ProjectLockInfo,
    stop: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
    stop_tx: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
    released: bool,
}

/// Handles from [`spawn_heartbeat`]: the stop flag/channel and join
/// handle for the heartbeat thread, plus its lost-lock flag. Crate
/// internal: [`ProjectLockGuard`] is the public owner of these.
pub(crate) struct ProjectLockHeartbeat {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) lost: Arc<AtomicBool>,
    pub(crate) stop_tx: mpsc::Sender<()>,
    pub(crate) handle: JoinHandle<()>,
}

/// Spawn the `"openreel-project-lock"` heartbeat thread for an already
/// acquired lock at `lock_path` held by `info`, beating every
/// `interval` (see [`ProjectLockGuard`] for beat/lost/stop semantics).
/// The thread owns its copy of `info`, updating only `heartbeat_unix`
/// per beat. Stopping is via the returned flag/channel: dropping
/// `stop_tx` (or sending on it) wakes the thread from its
/// `recv_timeout(interval)` sleep immediately, and it then exits
/// without beating again. A failed [`refresh_project_lock`] (lock file
/// missing, corrupt, or replaced by a successor) sets `lost` and exits.
///
/// `pub(crate)` with `interval` factored out so tests can beat at
/// millisecond scale instead of the production
/// [`PROJECT_LOCK_HEARTBEAT_INTERVAL`]; [`ProjectLockGuard::acquire`]
/// uses that constant.
pub(crate) fn spawn_heartbeat(
    lock_path: PathBuf,
    info: ProjectLockInfo,
    interval: Duration,
) -> io::Result<ProjectLockHeartbeat> {
    let stop = Arc::new(AtomicBool::new(false));
    let lost = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let thread_stop = Arc::clone(&stop);
    let thread_lost = Arc::clone(&lost);
    let handle = std::thread::Builder::new()
        .name("openreel-project-lock".to_string())
        .spawn(move || {
            let mut current = info;
            loop {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                match stop_rx.recv_timeout(interval) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if thread_stop.load(Ordering::SeqCst) {
                            break;
                        }
                        current.heartbeat_unix = now_unix();
                        if !refresh_project_lock(&lock_path, &current) {
                            thread_lost.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            }
        })?;
    Ok(ProjectLockHeartbeat {
        stop,
        lost,
        stop_tx,
        handle,
    })
}

impl ProjectLockGuard {
    /// Acquire the project lock for `project_path` for this process and
    /// spawn its heartbeat thread (see the struct docs). The holder
    /// info is built here: `pid` is this process's id, `hostname` comes
    /// from `COMPUTERNAME`/`HOSTNAME` (else `"unknown"`),
    /// `started_at_unix`/`heartbeat_unix` are both the current Unix
    /// time (`now_unix`), and `app_version` is the caller's string.
    ///
    /// Errors are exactly [`try_acquire_project_lock`]'s: a fresh
    /// existing lock is `Err(`[`LockAcquireError::HeldBy`]`)` carrying
    /// its holder, other failures are [`LockAcquireError::Io`] (the
    /// project path's parent must already exist). If the heartbeat
    /// thread cannot be spawned, the just-acquired lock file is
    /// removed again and the failure is reported as
    /// [`LockAcquireError::Io`], so an `Ok` guard always has a beating
    /// (or cleanly stopped) thread. Never panics on I/O failure.
    pub fn acquire(
        project_path: &Path,
        app_version: &str,
    ) -> std::result::Result<ProjectLockGuard, LockAcquireError> {
        let now = now_unix();
        let info = ProjectLockInfo {
            pid: std::process::id(),
            hostname: lock_hostname(),
            started_at_unix: now,
            app_version: app_version.to_string(),
            heartbeat_unix: now,
        };
        let lock_path = try_acquire_project_lock(project_path, &info, now)?;
        let heartbeat =
            spawn_heartbeat(lock_path.clone(), info.clone(), PROJECT_LOCK_HEARTBEAT_INTERVAL);
        match heartbeat {
            Ok(heartbeat) => Ok(ProjectLockGuard {
                lock_path,
                info,
                stop: heartbeat.stop,
                lost: heartbeat.lost,
                stop_tx: Some(heartbeat.stop_tx),
                handle: Some(heartbeat.handle),
                released: false,
            }),
            Err(err) => {
                // No heartbeat thread: do not leave an unbeaten lock.
                let _ = release_project_lock(&lock_path, info.pid, info.started_at_unix);
                Err(LockAcquireError::Io(format!(
                    "failed to spawn project lock heartbeat thread: {err}"
                )))
            }
        }
    }

    /// The holder identity written to the lock file at acquire time
    /// (`heartbeat_unix` is the acquire time; later beats update only
    /// the on-disk copy in the heartbeat thread).
    pub fn info(&self) -> &ProjectLockInfo {
        &self.info
    }

    /// Path of the owned lock file ([`lock_path_for`] of the project).
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Whether the heartbeat thread has lost the lock: a beat found
    /// the lock file missing/corrupt or replaced by a successor (see
    /// [`refresh_project_lock`]), set the lost flag, and exited. Once
    /// `true` it stays `true`; `false` while the thread is beating or
    /// after a clean stop via release/drop.
    pub fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// Stop the heartbeat thread (waking it immediately), join it, and
    /// release the lock file. Returns whether the lock file was
    /// deleted by this call (`false` if it was already lost to a
    /// successor/gone, in which case nothing is deleted). Consumes the
    /// guard; the subsequent drop is a no-op.
    pub fn release(mut self) -> bool {
        self.stop_and_join();
        let released =
            release_project_lock(&self.lock_path, self.info.pid, self.info.started_at_unix);
        self.released = true;
        released
    }

    /// Signal the heartbeat thread to stop and join it, waking its
    /// `recv_timeout` sleep by dropping the stop sender. Idempotent
    /// and never panics (a panicked thread's `join` error is ignored).
    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        drop(self.stop_tx.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProjectLockGuard {
    /// Best-effort release when dropped without
    /// [`release`](ProjectLockGuard::release) being called: stop +
    /// join the heartbeat thread and delete the lock only if the
    /// on-disk `(pid, started_at_unix)` pair is still ours. Never
    /// panics.
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.stop_and_join();
        let _ = release_project_lock(&self.lock_path, self.info.pid, self.info.started_at_unix);
    }
}

/// Create `lock_path` exclusively (`create_new`) and write `text` in
/// one write. On a write failure the just-created partial file is
/// removed best-effort before the error is returned, so a failed
/// acquire leaves no corrupt lock of our own behind.
fn create_new_lock_file(lock_path: &Path, text: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)?;
    if let Err(err) = file.write_all(text.as_bytes()) {
        let _ = fs::remove_file(lock_path);
        return Err(err);
    }
    Ok(())
}

/// Unix seconds for `time` (negative before the epoch), saturating at
/// the `i64` extremes instead of panicking.
fn unix_secs_from_system_time(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(err) => i64::try_from(err.duration().as_secs())
            .map_or(i64::MIN, |secs| secs.checked_neg().unwrap_or(i64::MIN)),
    }
}

/// A minimal valid [`model::ProjectFile`] for a new project with the
/// given welcome-screen `spec`: settings take `spec.width` /
/// `spec.height` / `spec.fps` plus the usual 48 kHz stereo audio
/// defaults, the media library is empty, and the timeline holds one
/// empty video track (`"Video 1"`) and one empty audio track
/// (`"Audio 1"`), mirroring `welcome::DefaultProjectState`. Project
/// and track ids are freshly generated on every call; `created_at` /
/// `modified_at` are the current epoch milliseconds.
pub fn default_project_file(spec: NewProjectSpec) -> model::ProjectFile {
    let now_ms = epoch_millis_now();
    let project = model::Project {
            linked_compositions: None,
        multicam_sources: Vec::new(),
        masks: Vec::new(),
        id: fresh_id("project"),
        name: "Untitled Project".to_string(),
        created_at: now_ms,
        modified_at: now_ms,
        settings: model::ProjectSettings {
            width: i64::from(spec.width),
            height: i64::from(spec.height),
            frame_rate: f64::from(spec.fps),
            sample_rate: 48_000,
            channels: 2,
            channel_layout: None,
            working_color_space: None,
            sequence_color_space: None,
            color_management: None,
            aces_output: None,
            ocio: None,
            graphics_white_nits: None,
            start_timecode: None,
            pixel_aspect_ratio: None,
            field_order: None,
            vr: None,
            extra: BTreeMap::new(),
        },
        media_library: model::MediaLibrary {
            items: Vec::new(),
            ingest_preset: None,
            desktop_ingest: None,
            extra: BTreeMap::new(),
        },
        timeline: model::Timeline {
            tracks: vec![
                empty_track(fresh_id("track-video"), model::TrackType::Video, "Video 1"),
                empty_track(fresh_id("track-audio"), model::TrackType::Audio, "Audio 1"),
            ],
            subtitles: Vec::new(),
            duration: 0.0,
            markers: Vec::new(),
            beat_markers: None,
            beat_analysis: None,
            background_fill_mode: None,
            layout_background_color: None,
            master_audio_rack: None,
            master_plugin_rack: None,
            audio_buses: None,
            mixer_snapshots: None,
            extra: BTreeMap::new(),
        },
        text_clips: None,
        shape_clips: None,
        svg_clips: None,
        sticker_clips: None,
        sequences: None,
        active_sequence_id: None,
        open_sequence_ids: None,
        compound_clips: None,
        nested_instances: None,
        motion_compositions: None,
        motion_instances: None,
        generated_shaders: None,
        graphic_instances: None,
        bins: None,
        smart_bins: None,
        capabilities: None,
        minimum_reader_version: None,
        extra: BTreeMap::new(),
    };
    model::ProjectFile {
        version: model::SCHEMA_VERSION.to_owned(),
        minimum_reader_version: None,
        capabilities: None,
        project,
        extra: BTreeMap::new(),
    }
}

/// One empty track ("standard" mode, no clips/transitions/racks) for
/// [`default_project_file`].
fn empty_track(id: String, track_type: model::TrackType, name: &str) -> model::Track {
    model::Track {
        id,
        track_type,
        mode: Some("standard".to_string()),
        role: None,
        name: name.to_owned(),
        clips: Vec::new(),
        transitions: Vec::new(),
        locked: false,
        hidden: false,
        muted: false,
        solo: false,
        sync_lock: None,
        solo_safe: None,
        group_id: None,
        audio_rack: None,
        plugin_rack: None,
        output: None,
        automation: None,
        automation_mode: None,
        sends: None,
        surround_pan: None,
        extra: BTreeMap::new(),
    }
}

static PROJECT_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A process-unique id like `"project-<pid>-<nanos>-<counter>"` (this
/// crate has no uuid dependency; ids only need to be unique strings).
///
/// `pub(crate)` so other crate modules mint ids through this single
/// implementation instead of duplicating it — e.g. the markers
/// integrator calls `crate::project_io::fresh_id("marker")` (T1203).
/// Uniqueness rests on pid + wall-clock nanos + a process-wide atomic
/// counter: unique within a process even within one clock tick, and
/// across processes via the pid. Not cryptographic and not a secret.
pub(crate) fn fresh_id(prefix: &str) -> String {
    let counter = PROJECT_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{}-{nanos}-{counter}", std::process::id())
}

/// Current epoch milliseconds for `created_at` / `modified_at`
/// (`0` if the system clock is somehow before the epoch).
fn epoch_millis_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Retries for [`rename_with_retry`] on transient denials (see
/// [`is_transient_access_denied`]): up to this many retries with a
/// linearly growing delay (`RENAME_RETRY_DELAY_MS` * 1, 2, ...),
/// ~0.9 s worst case.
const RENAME_MAX_RETRIES: u32 = 8;
const RENAME_RETRY_DELAY_MS: u64 = 25;

/// Whether a rename/remove failure is a transient Windows denial
/// worth a brief retry: the file was just touched by this or another
/// process (e.g. an antivirus/indexer holding it without
/// delete-sharing), so `MoveFileEx` reports AccessDenied (os error
/// 5), SharingViolation (32), or LockViolation (33) until that handle
/// closes. Rust maps os error 5 to `PermissionDenied`; 32/33 arrive
/// as raw OS errors, hence the explicit codes.
fn is_transient_access_denied(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
    ) || matches!(err.raw_os_error(), Some(5) | Some(32) | Some(33))
}

/// `fs::rename` with a short bounded retry on transient
/// AccessDenied-class failures (see [`is_transient_access_denied`]),
/// so a briefly-held file does not fail the whole save. Any other
/// error is returned immediately, and a failed rename leaves both
/// paths unchanged.
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut failures = 0u32;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                failures += 1;
                if failures > RENAME_MAX_RETRIES || !is_transient_access_denied(&err) {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(
                    RENAME_RETRY_DELAY_MS * u64::from(failures),
                ));
            }
        }
    }
}

/// Best-effort `fs::remove_file` with the same brief retry (used for
/// temp/swap cleanup so transient sharing violations do not leave
/// litter behind); the final result is ignored, as before.
fn remove_file_quietly(path: &Path) {
    let mut failures = 0u32;
    loop {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(err) => {
                failures += 1;
                if failures > 3 || !is_transient_access_denied(&err) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(
                    RENAME_RETRY_DELAY_MS * u64::from(failures),
                ));
            }
        }
    }
}

/// Write all bytes to `file`, flush, and sync it to disk.
fn write_and_sync(file: &mut fs::File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()
}

/// Create `path` exclusively, retrying with fresh unique siblings if a
/// stale temp file from an earlier crash is in the way.
fn create_new_file(path: &Path) -> Result<fs::File> {
    // `unique_sibling` already mixes pid + counter, so collisions should
    // be vanishingly rare; a small bounded retry covers a leftover file
    // from a crashed previous run reusing both.
    let mut candidate = path.to_path_buf();
    for _ in 0..16 {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok(file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                candidate = unique_sibling(path, "tmp");
            }
            Err(err) => return Err(err.into()),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique temporary project file",
    )
    .into())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique hidden sibling path like `.<stem>.<tag>-<pid>-<counter>` next
/// to `path`, used for temp files and the Windows rename backup.
fn unique_sibling(path: &Path, tag: &str) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("project");
    let file_name = format!(".{stem}.{tag}-{}-{counter}", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Best-effort fsync of the containing directory so the rename itself is
/// durable (Unix only; Windows has no equivalent std API).
fn sync_parent_dir(parent: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = parent;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProjectFile, TrackType};
    use crate::welcome::NewProjectSpec;
    use serde_json::json;

    // Real compat fixture (envelope schema 1.2.0), same relative path
    // style as the model tests: this file sits in src/ next to model.rs,
    // so ../../../ goes src/ -> crate -> apps/ -> repo root.
    const W5_JSON: &str =
        include_str!("../../../apps/web/src/test/fixtures/compat/w5.openreel.json");

    /// Unique empty directory under the OS temp dir for one test.
    fn temp_test_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "openreel-native-editor-{tag}-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_load_round_trip_extracts_envelope_fields_and_replaces_atomically() {
        let unique = format!(
            "openreel-native-editor-t505-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();

        // Envelope shape, as written by the web/desktop app.
        let path = dir.join("sample.oreel");
        let value = json!({
            "version": 1,
            "project": {
                "name": "T505 Sample",
                "timeline": { "duration": 12.5, "tracks": [] }
            }
        });
        save_project(&path, &value).unwrap();
        assert!(path.exists());
        // Atomic save leaves no temp/backup litter behind.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let loaded = load_project(&path).unwrap();
        assert_eq!(loaded.value, value);
        assert_eq!(loaded.name.as_deref(), Some("T505 Sample"));
        assert_eq!(loaded.duration_seconds, Some(12.5));
        assert_eq!(loaded.path.as_path(), path.as_path());

        // Second save over the same path exercises the replace-existing
        // path (the Windows rename fallback); content must be the new
        // value, still with no temp litter — the one extra entry is the
        // intentional rolling `.bak` of the first save.
        let value2 = json!({
            "project": {
                "name": "T505 Sample v2",
                "timeline": { "duration": 3 }
            }
        });
        save_project(&path, &value2).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2); // target + rolling `.bak`
        let loaded2 = load_project(&path).unwrap();
        assert_eq!(loaded2.value, value2);
        assert_eq!(loaded2.name.as_deref(), Some("T505 Sample v2"));
        assert_eq!(loaded2.duration_seconds, Some(3.0));

        // Bare project object (no envelope) extracts the same fields.
        let bare_path = dir.join("bare.json");
        let bare = json!({ "name": "Bare", "timeline": { "duration": 1.25 } });
        save_project(&bare_path, &bare).unwrap();
        let loaded_bare = load_project(&bare_path).unwrap();
        assert_eq!(loaded_bare.name.as_deref(), Some("Bare"));
        assert_eq!(loaded_bare.duration_seconds, Some(1.25));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_is_an_error() {
        let path = std::env::temp_dir().join(format!(
            "openreel-native-editor-t505-missing-{}.oreel",
            std::process::id()
        ));
        assert!(load_project(&path).is_err());
    }

    #[test]
    fn read_capped_accepts_exact_cap_and_rejects_over_cap() {
        // T963/R1: `read_capped` is tested directly with a small cap
        // (an integration oversize test would need a >256 MiB file).
        assert_eq!(MAX_PROJECT_FILE_BYTES, 256 * 1024 * 1024);
        let dir = temp_test_dir("t963-read-capped");
        let path = dir.join("capped.bin");
        fs::write(&path, b"123456789").unwrap(); // 9 bytes

        // Exactly at the cap and under it: Ok, bytes unchanged.
        assert_eq!(read_capped(&path, 9).unwrap(), b"123456789".to_vec());
        assert_eq!(read_capped(&path, 100).unwrap(), b"123456789".to_vec());

        // Over the cap: `Io(InvalidData)` naming the limit and path.
        let err = read_capped(&path, 8).unwrap_err();
        match &err {
            ProjectIoError::Io(io_err) => {
                assert_eq!(io_err.kind(), std::io::ErrorKind::InvalidData);
            }
            other => panic!("over-cap read must be ProjectIoError::Io, got: {other:?}"),
        }
        let message = err.to_string();
        assert!(
            message.contains("project file exceeds 256 MiB limit:")
                && message.contains(&path.display().to_string()),
            "unexpected over-cap error: {message}"
        );

        // Missing file is still a plain `Io` error.
        assert!(matches!(
            read_capped(&dir.join("missing.bin"), 8),
            Err(ProjectIoError::Io(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_invalid_utf8_stays_io_error_not_json() {
        // T963: `load_project` went `read_to_string` -> capped bytes
        // + `String::from_utf8`; invalid UTF-8 must keep the old
        // `read_to_string` class (`Io`/`InvalidData`), not `Json`.
        let dir = temp_test_dir("t963-invalid-utf8");
        let path = dir.join("bad-utf8.oreel");
        fs::write(&path, [0xff_u8, 0xfe, 0x7b]).unwrap();
        match load_project(&path) {
            Err(ProjectIoError::Io(io_err)) => {
                assert_eq!(io_err.kind(), std::io::ErrorKind::InvalidData);
            }
            other => panic!("invalid UTF-8 must be ProjectIoError::Io, got: {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_project_file_round_trips_through_save_and_load_model() {
        let dir = temp_test_dir("t528-default");

        // Vertical spec (1080x1920 @ 30 fps) maps into the settings,
        // with 48 kHz stereo audio defaults.
        let file = default_project_file(NewProjectSpec::vertical());
        assert_eq!(file.version, model::SCHEMA_VERSION);
        assert_eq!(file.project.settings.width, 1080);
        assert_eq!(file.project.settings.height, 1920);
        assert_eq!(file.project.settings.frame_rate, 30.0);
        assert_eq!(file.project.settings.sample_rate, 48_000);
        assert_eq!(file.project.settings.channels, 2);
        assert!(!file.project.id.is_empty());
        assert!(file.project.media_library.items.is_empty());

        // One empty video track and one empty audio track.
        let tracks = &file.project.timeline.tracks;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_type, TrackType::Video);
        assert_eq!(tracks[0].name, "Video 1");
        assert!(tracks[0].clips.is_empty());
        assert_eq!(tracks[1].track_type, TrackType::Audio);
        assert_eq!(tracks[1].name, "Audio 1");
        assert!(tracks[1].clips.is_empty());
        assert_eq!(file.project.timeline.duration, 0.0);

        // Every call gets fresh ids.
        let other = default_project_file(NewProjectSpec::vertical());
        assert_ne!(other.project.id, file.project.id);
        assert_ne!(other.project.timeline.tracks[0].id, tracks[0].id);

        // Typed save -> typed load round-trips exactly, atomically
        // (no temp/backup litter left behind).
        let path = dir.join("untitled.oreel");
        save_project_model(&path, &file).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let loaded = load_project_model(&path).unwrap();
        assert_eq!(loaded, file);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_model_wraps_bare_project_and_rejects_bad_files() {
        let dir = temp_test_dir("t528-bare");

        // Bare `Project` document (no envelope): wrapped at the
        // current schema version, project content unchanged.
        let bare = default_project_file(NewProjectSpec::horizontal()).project;
        let bare_path = dir.join("bare.json");
        fs::write(&bare_path, serde_json::to_vec(&bare).unwrap()).unwrap();
        let loaded = load_project_model(&bare_path).unwrap();
        assert_eq!(loaded.version, model::SCHEMA_VERSION);
        assert_eq!(loaded.project, bare);

        // Missing file, invalid JSON, and valid JSON in neither shape
        // are all errors.
        assert!(load_project_model(dir.join("missing.oreel")).is_err());
        let bad_path = dir.join("bad.oreel");
        fs::write(&bad_path, b"not json").unwrap();
        assert!(load_project_model(&bad_path).is_err());
        let wrong_path = dir.join("wrong.json");
        fs::write(&wrong_path, br#"{"hello": 1}"#).unwrap();
        assert!(load_project_model(&wrong_path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn w5_fixture_parses_and_loads_as_project_file() {
        // Direct parse of the include_str fixture (same path style as
        // the model tests).
        let parsed: ProjectFile =
            serde_json::from_slice(W5_JSON.as_bytes()).expect("w5 fixture must parse");
        assert_eq!(parsed.version, "1.2.0");
        assert_eq!(parsed.project.name, "Compat w5");
        assert_eq!(parsed.project.settings.width, 1280);
        assert_eq!(parsed.project.timeline.tracks.len(), 5);

        // The same bytes through the file loader, then a typed
        // save/load round-trip of the loaded model.
        let dir = temp_test_dir("t528-w5");
        let path = dir.join("w5.openreel.json");
        fs::write(&path, W5_JSON).unwrap();
        let loaded = load_project_model(&path).unwrap();
        assert_eq!(loaded, parsed);

        let roundtrip_path = dir.join("w5-roundtrip.oreel");
        save_project_model(&roundtrip_path, &loaded).unwrap();
        assert_eq!(load_project_model(&roundtrip_path).unwrap(), parsed);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_model_rejects_newer_envelope_version() {
        let dir = temp_test_dir("t837-newer-version");

        // Envelope at a future version: the typed loader must reject
        // it via `ensure_current_schema` BEFORE the typed parse,
        // which would otherwise happily accept any `version` string.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.version = "9.0.0".to_string();
        let path = dir.join("future.oreel");
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

        let err = load_project_model(&path).unwrap_err();
        assert!(
            matches!(&err, ProjectIoError::Json(_)),
            "unsupported envelope must fail as ProjectIoError::Json, got: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains("unsupported") && message.contains("9.0.0"),
            "unexpected error: {message}"
        );
        // The String-error wrapper surfaces the same rejection.
        let wrapped = load_project_file(&path).unwrap_err();
        assert!(
            wrapped.contains("unsupported"),
            "unexpected error: {wrapped}"
        );

        // The raw Value loader stays version-agnostic by design (see
        // `load_project` docs): it still reads the future file fine.
        let raw = load_project(&path).unwrap();
        assert_eq!(raw.value["version"].as_str(), Some("9.0.0"));
        assert_eq!(raw.name.as_deref(), Some("Untitled Project"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_model_loads_current_envelope_version() {
        let dir = temp_test_dir("t837-current-version");

        // Envelope at the current schema version passes the gate
        // unchanged and loads exactly (the w5 fixture above covers
        // the same pass-through at 1.2.0 through real file bytes).
        let file = default_project_file(NewProjectSpec::horizontal());
        assert_eq!(file.version, model::SCHEMA_VERSION);
        let path = dir.join("current.oreel");
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        assert_eq!(load_project_model(&path).unwrap(), file);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_model_wraps_bare_project_without_version_gate() {
        let dir = temp_test_dir("t837-bare-no-gate");

        // Bare `Project` document (no envelope, hence no version):
        // the gate must NOT run (it would reject the missing
        // version); the document is wrapped at the current schema
        // version with its content unchanged.
        let bare = default_project_file(NewProjectSpec::horizontal()).project;
        let bare_bytes = serde_json::to_vec(&bare).unwrap();
        // Pin the fixture shape: neither envelope key is present, so
        // the gate's `"project"` detection does not fire.
        let bare_value: Value = serde_json::from_slice(&bare_bytes).unwrap();
        assert!(bare_value.get("project").is_none());
        assert!(bare_value.get("version").is_none());

        let path = dir.join("bare.json");
        fs::write(&path, &bare_bytes).unwrap();
        let loaded = load_project_model(&path).unwrap();
        assert_eq!(loaded.version, model::SCHEMA_VERSION);
        assert_eq!(loaded.project, bare);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_model_sanitizes_corrupt_times_on_envelope_and_bare_paths() {
        let dir = temp_test_dir("t1321-corrupt-times");

        // Corrupt-times fixture. JSON cannot spell NaN/infinity (or
        // non-finite gains), so the corruption here is the finite
        // kind JSON can spell, written to disk as serde JSON exactly
        // like the envelope/bare fixtures above: timeline duration
        // -5, a clip with start -1 and duration -5, and a subtitle
        // with end < start.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.timeline.duration = -5.0;
        let mut clip: model::Clip = serde_json::from_str(
            r#"{"id":"clip-corrupt","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
        )
        .expect("minimal clip JSON must parse");
        clip.start_time = -1.0;
        clip.duration = -5.0;
        clip.in_point = -1.0;
        clip.out_point = -2.0;
        file.project.timeline.tracks[0].clips.push(clip);
        let subtitle: model::Subtitle = serde_json::from_str(
            r#"{"id":"sub-corrupt","text":"Hi","startTime":5,"endTime":2}"#,
        )
        .expect("minimal subtitle JSON must parse");
        file.project.timeline.subtitles.push(subtitle);

        // Envelope path: `load_project_model` sanitizes `file.project`
        // before returning (negative timeline duration -> 0.0, clip
        // start -> 0.0, clip duration floored to the minimum,
        // inverted subtitle end -> start + minimum).
        let path = dir.join("corrupt.oreel");
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let loaded = load_project_model(&path).unwrap();
        assert_eq!(loaded.project.timeline.duration, 0.0);
        let clip = &loaded.project.timeline.tracks[0].clips[0];
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.duration, model::MIN_CLIP_DURATION_SEC);
        assert_eq!((clip.in_point, clip.out_point), (0.0, 0.0));
        let subtitle = &loaded.project.timeline.subtitles[0];
        assert_eq!(subtitle.start_time, 5.0);
        assert_eq!(subtitle.end_time, 5.0 + model::MIN_CLIP_DURATION_SEC);

        // Bare path: the same corrupt project without an envelope is
        // sanitized before `wrap_bare` wraps it at the current
        // schema version.
        let bare_path = dir.join("corrupt-bare.json");
        fs::write(&bare_path, serde_json::to_vec(&file.project).unwrap()).unwrap();
        let loaded_bare = load_project_model(&bare_path).unwrap();
        assert_eq!(loaded_bare.version, model::SCHEMA_VERSION);
        assert_eq!(loaded_bare.project.timeline.duration, 0.0);
        let clip = &loaded_bare.project.timeline.tracks[0].clips[0];
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.duration, model::MIN_CLIP_DURATION_SEC);
        let subtitle = &loaded_bare.project.timeline.subtitles[0];
        assert_eq!(subtitle.end_time, 5.0 + model::MIN_CLIP_DURATION_SEC);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_project_as_round_trips_and_load_project_file_matches_typed_loader() {
        let dir = temp_test_dir("t733-save-as");

        // Save As into a not-yet-existing nested directory: the
        // returned path is the destination exactly as given, the
        // typed loader reads back exactly what was written, and the
        // atomic save leaves no temp/backup litter behind.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.name = "Save As Sample".to_string();
        let dest_dir = dir.join("nested");
        let path = dest_dir.join("movie.oreel");
        let written = save_project_as(&file, &path).unwrap();
        assert_eq!(written, path);
        assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 1);
        assert_eq!(load_project_file(&path).unwrap(), file);
        assert_eq!(load_project_model(&path).unwrap(), file);

        // Saving As over an existing file replaces it atomically
        // (existing-file rename path), still with no temp litter — the
        // one extra entry is the intentional rolling `.bak`.
        let mut updated = file.clone();
        updated.project.name = "Save As Sample v2".to_string();
        assert_eq!(save_project_as(&updated, &path).unwrap(), path);
        assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 2); // target + rolling `.bak`
        assert_eq!(load_project_file(&path).unwrap(), updated);

        // The String-error wrapper surfaces failures as text (the
        // ProjectIoError Display prefix) rather than the typed error.
        let err = load_project_file(&dir.join("missing.oreel")).unwrap_err();
        assert!(
            err.contains("project file I/O error"),
            "unexpected load error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rolling_backup_on_overwrite_preserves_previous_save() {
        // Naming: `.bak` appended to the FULL file name, never a
        // `with_extension` replacement of the final extension.
        let dir_prefix = Path::new("some").join("dir");
        assert_eq!(
            backup_path_for(&dir_prefix.join("movie.oreel")),
            dir_prefix.join("movie.oreel.bak")
        );
        assert_eq!(
            backup_path_for(&dir_prefix.join("w5.openreel.json")),
            dir_prefix.join("w5.openreel.json.bak")
        );
        assert_eq!(
            backup_path_for(&dir_prefix.join("movie")),
            dir_prefix.join("movie.bak")
        );
        assert_eq!(
            backup_path_for(Path::new("movie.oreel")),
            PathBuf::from("movie.oreel.bak")
        );

        let dir = temp_test_dir("t768-rolling-bak");
        let path = dir.join("movie.oreel");
        let bak = backup_path_for(&path);
        let v1 = json!({ "project": { "name": "First", "timeline": { "duration": 1 } } });
        let v2 = json!({ "project": { "name": "Second", "timeline": { "duration": 2 } } });
        let v3 = json!({ "project": { "name": "Third", "timeline": { "duration": 3 } } });

        // First save: no existing target, so no backup is created.
        save_project(&path, &v1).unwrap();
        assert!(!bak.exists(), "first save must not create a .bak");

        // Second save: `.bak` holds the FIRST save's content, and
        // `load_backup` round-trips it (path points at the `.bak`).
        save_project(&path, &v2).unwrap();
        assert!(bak.exists());
        assert_eq!(load_project(&bak).unwrap().value, v1);
        let recovered = load_backup(&path).unwrap();
        assert_eq!(recovered.value, v1);
        assert_eq!(recovered.name.as_deref(), Some("First"));
        assert_eq!(recovered.path.as_path(), bak.as_path());
        assert_eq!(load_project(&path).unwrap().value, v2);

        // Third save: the `.bak` rolls forward to the SECOND save.
        save_project(&path, &v3).unwrap();
        assert_eq!(load_backup(&path).unwrap().value, v2);
        assert_eq!(load_project(&path).unwrap().value, v3);

        // Extensionless target: backup is `<name>.bak` beside it, with
        // the same first-save/second-save behaviour.
        let bare = dir.join("movie");
        let bare_bak = backup_path_for(&bare);
        assert_eq!(bare_bak, dir.join("movie.bak"));
        save_project(&bare, &v1).unwrap();
        assert!(!bare_bak.exists());
        save_project(&bare, &v2).unwrap();
        assert_eq!(load_backup(&bare).unwrap().value, v1);
        assert_eq!(load_project(&bare).unwrap().value, v2);

        // Existing but EMPTY target: nothing worth recovering, so the
        // save creates no `.bak`.
        let empty_path = dir.join("empty.oreel");
        fs::write(&empty_path, b"").unwrap();
        save_project(&empty_path, &v1).unwrap();
        assert!(!backup_path_for(&empty_path).exists());
        assert_eq!(load_project(&empty_path).unwrap().value, v1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_failure_aborts_save_and_leaves_target_intact() {
        let dir = temp_test_dir("t768-bak-failure");
        let path = dir.join("movie.oreel");
        let v1 = json!({ "project": { "name": "First", "timeline": { "duration": 1 } } });
        let v2 = json!({ "project": { "name": "Second", "timeline": { "duration": 2 } } });
        save_project(&path, &v1).unwrap();

        // Block the rolling backup by occupying `<path>.bak` with a
        // directory: the copy must fail, the save must abort as an Io
        // error, and the existing target must be left untouched with no
        // temp litter (only the target and the blocking directory).
        fs::create_dir(backup_path_for(&path)).unwrap();
        let result = save_project(&path, &v2);
        assert!(
            matches!(result, Err(ProjectIoError::Io(_))),
            "backup failure must abort with ProjectIoError::Io"
        );
        assert_eq!(load_project(&path).unwrap().value, v1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_backups_keep_two_shifts_newest_and_prunes_beyond_keep() {
        // Naming mirrors `backup_path_for`: the suffix is appended to
        // the FULL file name, never a `with_extension` replacement.
        let dir_prefix = Path::new("some").join("dir");
        assert_eq!(
            numbered_backup_path_for(&dir_prefix.join("movie.oreel"), 1),
            dir_prefix.join("movie.oreel.bak1")
        );
        assert_eq!(
            numbered_backup_path_for(&dir_prefix.join("w5.openreel.json"), 2),
            dir_prefix.join("w5.openreel.json.bak2")
        );
        assert_eq!(
            numbered_backup_path_for(&dir_prefix.join("movie"), 1),
            dir_prefix.join("movie.bak1")
        );

        let dir = temp_test_dir("t1789-rotate-backups");
        let path = dir.join("movie.oreel");
        fs::write(&path, "current").unwrap();
        let newest = backup_path_for(&path);
        let bak1 = numbered_backup_path_for(&path, 1);
        let bak2 = numbered_backup_path_for(&path, 2);
        let bak3 = numbered_backup_path_for(&path, 3);
        fs::write(&newest, "newest-backup").unwrap();
        fs::write(&bak1, "backup-1").unwrap();
        fs::write(&bak2, "backup-2").unwrap();
        fs::write(&bak3, "backup-3").unwrap();

        let kept = rotate_backups(&path, 2).unwrap();

        // Exact resulting set, newest-first: the old unnumbered `.bak`
        // is now `.bak1`, old `.bak1` is now `.bak2`; old `.bak2` /
        // `.bak3` are pruned, and the project file itself is untouched.
        assert_eq!(kept, vec![bak1.clone(), bak2.clone()]);
        assert_eq!(fs::read_to_string(&bak1).unwrap(), "newest-backup");
        assert_eq!(fs::read_to_string(&bak2).unwrap(), "backup-1");
        assert!(!newest.exists());
        assert!(!bak3.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "current");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_backups_missing_all_is_ok_empty() {
        let dir = temp_test_dir("t1789-rotate-backups-missing");
        let path = dir.join("movie.oreel");

        // No project file and no backups of any kind.
        assert_eq!(rotate_backups(&path, 2).unwrap(), Vec::<PathBuf>::new());
        assert!(rotate_backups(&path, 0).unwrap().is_empty());
        // Parent directory does not even exist yet.
        let absent_path = dir.join("nope").join("movie.oreel");
        assert!(rotate_backups(&absent_path, 2).unwrap().is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_backups_keep_zero_deletes_all_backups() {
        let dir = temp_test_dir("t1789-rotate-backups-zero");
        let path = dir.join("movie.oreel");
        fs::write(&path, "current").unwrap();
        let newest = backup_path_for(&path);
        let bak1 = numbered_backup_path_for(&path, 1);
        let bak2 = numbered_backup_path_for(&path, 2);
        fs::write(&newest, "newest-backup").unwrap();
        fs::write(&bak1, "backup-1").unwrap();
        fs::write(&bak2, "backup-2").unwrap();

        assert!(rotate_backups(&path, 0).unwrap().is_empty());
        assert!(!newest.exists());
        assert!(!bak1.exists());
        assert!(!bak2.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "current");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbered_backup_paths_lists_existing_backups_sorted_by_index() {
        let dir = temp_test_dir("t2067-numbered-backup-paths");
        let path = dir.join("movie.oreel");
        fs::write(&path, "current").unwrap();
        let bak1 = numbered_backup_path_for(&path, 1);
        let bak2 = numbered_backup_path_for(&path, 2);
        let bak10 = numbered_backup_path_for(&path, 10);
        // Create out of order (and include a two-digit index) so the
        // assertion below can only pass on a numeric ascending sort,
        // not on directory or lexicographic order.
        fs::write(&bak10, "backup-10").unwrap();
        fs::write(&bak2, "backup-2").unwrap();
        fs::write(&bak1, "backup-1").unwrap();
        // Distractors the scan must ignore: the unnumbered rolling
        // backup, another project's numbered backup, and a
        // non-numeric `.bak` suffix.
        fs::write(backup_path_for(&path), "newest-backup").unwrap();
        fs::write(dir.join("other.oreel.bak1"), "other").unwrap();
        fs::write(dir.join("movie.oreel.bakX"), "not-a-backup").unwrap();

        assert_eq!(numbered_backup_paths(&path), vec![bak1, bak2, bak10]);
        assert!(has_numbered_backups(&path));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbered_backup_paths_empty_when_no_backups_or_parent_missing() {
        let dir = temp_test_dir("t2067-numbered-backup-paths-empty");
        let path = dir.join("movie.oreel");
        fs::write(&path, "current").unwrap();
        // Only the unnumbered rolling backup: not a numbered backup.
        fs::write(backup_path_for(&path), "newest-backup").unwrap();

        assert_eq!(numbered_backup_paths(&path), Vec::<PathBuf>::new());
        assert!(!has_numbered_backups(&path));

        // Missing parent directory: empty, and listing creates nothing.
        let absent_path = dir.join("nope").join("movie.oreel");
        assert_eq!(numbered_backup_paths(&absent_path), Vec::<PathBuf>::new());
        assert!(!has_numbered_backups(&absent_path));
        assert!(!dir.join("nope").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_display_name_trims_and_falls_back_to_untitled() {
        let mut file = default_project_file(NewProjectSpec::horizontal());

        // The default project's own name is non-blank and wins as-is.
        assert_eq!(file.project.name, "Untitled Project");
        assert_eq!(project_display_name(&file), "Untitled Project");

        file.project.name = "  My Film  ".to_string();
        assert_eq!(project_display_name(&file), "My Film");

        file.project.name = "Untitled".to_string();
        assert_eq!(project_display_name(&file), "Untitled");

        for blank in ["", "   ", " \t\n "] {
            file.project.name = blank.to_string();
            assert_eq!(
                project_display_name(&file),
                "Untitled",
                "blank name {blank:?} must fall back"
            );
        }
    }

    #[test]
    fn project_path_display_name_delegates_to_welcome_recent_display_name() {
        // Equivalence table: `project_path_display_name` must match a
        // direct `crate::welcome::recent_display_name` call on every
        // path, and the literal anchors pin `welcome`'s documented
        // semantics (stem trimming, dotfile/root fallbacks).
        let cases: &[(&str, &str)] = &[
            ("projects/my-film.oreel", "my-film"),
            ("projects/my.film.oreel", "my.film"),
            ("projects/notes.txt", "notes"),
            ("projects/archive.tar.gz", "archive.tar"),
            ("projects/no-extension", "no-extension"),
            ("projects/  padded name.oreel", "padded name"),
            ("projects/café-日本語.oreel", "café-日本語"),
            ("projects/🎬 film.oreel", "🎬 film"),
            (".hidden", ".hidden"),
            (".hidden.oreel", ".hidden"),
            (".oreel", ".oreel"),
            ("/", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
            ("", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
        ];
        for (raw, expected) in cases {
            let path = Path::new(raw);
            assert_eq!(
                project_path_display_name(path),
                crate::welcome::recent_display_name(path),
                "path {raw:?} must delegate to welcome::recent_display_name"
            );
            assert_eq!(
                project_path_display_name(path),
                *expected,
                "path {raw:?} must match welcome's documented semantics"
            );
        }
    }

    #[test]
    fn project_file_name_keeps_full_file_name_and_extension() {
        // Paths table: `project_file_name` returns the lossy, trimmed
        // full file name — extension kept — unlike the stem-derived
        // `project_path_display_name` pinned just above (e.g.
        // `my.film.oreel` here vs `my.film` there). Paths with no
        // usable file name fall back to welcome's untitled constant.
        let cases: &[(&str, &str)] = &[
            ("projects/my-film.oreel", "my-film.oreel"),
            ("projects/my.film.oreel", "my.film.oreel"),
            ("projects/notes.txt", "notes.txt"),
            ("projects/archive.tar.gz", "archive.tar.gz"),
            ("projects/no-extension", "no-extension"),
            ("projects/  padded name.oreel", "padded name.oreel"),
            ("projects/café-日本語.oreel", "café-日本語.oreel"),
            ("projects/🎬 film.oreel", "🎬 film.oreel"),
            ("my-film.oreel", "my-film.oreel"),
            (".hidden", ".hidden"),
            (".hidden.oreel", ".hidden.oreel"),
            (".oreel", ".oreel"),
            ("projects/   ", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
            ("..", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
            ("/", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
            ("", crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                project_file_name(Path::new(raw)),
                *expected,
                "path {raw:?} must yield its full trimmed file name"
            );
        }
        // Anchor the fallback literal itself (not just the constant),
        // matching `welcome`'s documented `UNTITLED_PROJECT_DISPLAY_NAME`.
        assert_eq!(crate::welcome::UNTITLED_PROJECT_DISPLAY_NAME, "Untitled project");
        assert_eq!(project_file_name(Path::new("/")), "Untitled project");
    }

    #[test]
    fn autosave_path_for_is_the_stem_autosave_oreel_sibling() {
        // autosave.rs defines no path convention (scheduling only), so
        // project_io::autosave_path_for is the canonical source:
        // sibling "<stem>.autosave.oreel", final extension replaced.
        let dir = Path::new("some").join("dir");

        let project = dir.join("movie.oreel");
        let autosave = autosave_path_for(&project);
        assert_eq!(autosave, dir.join("movie.autosave.oreel"));
        assert_eq!(autosave.parent(), project.parent());

        // Extensionless and double-extension (`.openreel.json`
        // fixture style) names keep everything before the final
        // extension as the stem.
        assert_eq!(
            autosave_path_for(&dir.join("movie")),
            dir.join("movie.autosave.oreel")
        );
        assert_eq!(
            autosave_path_for(&dir.join("w5.openreel.json")),
            dir.join("w5.openreel.autosave.oreel")
        );

        // Bare relative file names stay bare (no synthetic `./`).
        assert_eq!(
            autosave_path_for(Path::new("movie.oreel")),
            PathBuf::from("movie.autosave.oreel")
        );
    }

    #[test]
    fn parent_dir_of_and_ensure_parent_dir_handle_no_parent_paths() {
        // `parent_dir_of` is pure and filters the empty parent of a
        // bare file name (and a missing parent) down to `None`.
        assert_eq!(parent_dir_of(Path::new("movie.oreel")), None);
        assert_eq!(parent_dir_of(Path::new("")), None);
        assert_eq!(
            parent_dir_of(Path::new("some").join("dir").join("movie.oreel").as_path()),
            Some(Path::new("some").join("dir"))
        );

        // A file in the current working directory has nothing to
        // create, so ensuring its parent is an `Ok` no-op.
        assert_eq!(
            ensure_parent_dir(Path::new("movie.oreel")),
            Ok(()),
            "bare file name in the cwd must be an Ok no-op"
        );
        assert_eq!(ensure_parent_dir(Path::new("")), Ok(()));
    }

    #[test]
    fn ensure_parent_dir_creates_missing_nested_parents() {
        let dir = temp_test_dir("t1990-ensure-parent-nested");
        let nested = dir.join("a").join("b").join("c");
        let target = nested.join("movie.oreel");
        assert!(!nested.exists());

        ensure_parent_dir(&target).unwrap();
        assert!(nested.is_dir(), "nested parents must be created");
        assert_eq!(parent_dir_of(&target), Some(nested.clone()));

        // Idempotent: an existing parent stays an `Ok`.
        ensure_parent_dir(&target).unwrap();
        assert!(nested.is_dir());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_parent_dir_parent_is_file_errors_naming_parent() {
        let dir = temp_test_dir("t1990-ensure-parent-is-file");
        let blocker = dir.join("blocker");
        fs::write(&blocker, b"not a directory").unwrap();
        let target = blocker.join("movie.oreel");

        let err = ensure_parent_dir(&target).unwrap_err();
        assert!(
            err.contains(&blocker.display().to_string()),
            "error {err:?} must name the parent path {}",
            blocker.display()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    // --- validate_project_file / validate_project_path (T877) ---

    /// Minimal typed media item for validation fixtures (fields
    /// spelled out like `app::model_media_item`; the metadata is the
    /// all-default `MediaMetadata`, which validation does not read).
    fn validation_media_item(id: &str) -> model::MediaItem {
        use std::collections::BTreeMap;

        model::MediaItem {
            id: id.to_string(),
            name: format!("{id}.mov"),
            media_type: model::MediaType::Video,
            file_handle: None,
            blob: None,
            metadata: model::MediaMetadata::default(),
            thumbnail_url: None,
            waveform_data: None,
            channel_preset: None,
            channel_layout: None,
            filmstrip_thumbnails: None,
            is_placeholder: None,
            original_url: None,
            native_source: None,
            source_file: None,
            copied_from: None,
            is_pending: None,
            kieai_error: None,
            kieai_task_id: None,
            markers: None,
            color_interpretation: None,
            interpretation: None,
            vr_properties: None,
            thumbnail_pixel_aspect: None,
            raw: None,
            bin_id: None,
            label: None,
            comment: None,
            description: None,
            scene: None,
            shot: None,
            take: None,
            good_take: None,
            keywords: None,
            log_comment: None,
            reel: None,
            xmp_source: None,
            imported_at: None,
            subclip: None,
            proxy: None,
            extra: BTreeMap::new(),
        }
    }

    /// Minimal typed clip for validation fixtures (fields spelled out
    /// like `inspector::sample_model_clip`; validation reads only
    /// `id` / `media_id` / `start_time` / `duration`).
    fn validation_clip(
        id: &str,
        media_id: &str,
        track_id: &str,
        start_time: f64,
        duration: f64,
    ) -> model::Clip {
        use std::collections::BTreeMap;

        model::Clip {
            id: id.to_string(),
            media_id: media_id.to_string(),
            track_id: track_id.to_string(),
            start_time,
            duration,
            in_point: 0.0,
            out_point: duration,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: model::Transform {
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                scale: model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 },
                rotation: 0.0,
                anchor: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                opacity: 1.0,
                border_radius: None,
                fit_mode: None,
                rotate_3d: None,
                perspective: None,
                transform_style: None,
                crop: None,
                extra: BTreeMap::new(),
            },
            blend_mode: None,
            blend_opacity: None,
            color_grading: None,
            volume: 1.0,
            surround_pan: None,
            channel_map: None,
            fade: None,
            automation: None,
            keyframes: Vec::new(),
            speed: None,
            reversed: None,
            smooth_slow_mo: None,
            time_interpolation: None,
            interpolation_quality: None,
            stabilization: None,
            emphasis_animation: None,
            chroma_key: None,
            object_removal: None,
            speed_keyframes: None,
            freeze_frames: None,
            pitch_correction: None,
            color_interpretation: None,
            ocio_input_space: None,
            audio_type: None,
            audio_track_index: None,
            label: None,
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::new(),
        }
    }

    /// Push a clip onto `file`'s track at `track_index` and return
    /// that track's id. The timeline duration is lifted clear of any
    /// clip end so the stale-duration warning stays out of fixtures
    /// that are not about it (those tests override it afterwards).
    fn push_validation_clip(
        file: &mut ProjectFile,
        track_index: usize,
        clip_id: &str,
        media_id: &str,
        start_time: f64,
        duration: f64,
    ) -> String {
        let track_id = file.project.timeline.tracks[track_index].id.clone();
        file.project.timeline.tracks[track_index]
            .clips
            .push(validation_clip(
                clip_id,
                media_id,
                &track_id,
                start_time,
                duration,
            ));
        file.project.timeline.duration = 3600.0;
        track_id
    }

    fn push_validation_media(file: &mut ProjectFile, media_id: &str) {
        file.project
            .media_library
            .items
            .push(validation_media_item(media_id));
    }

    /// Whether some message contains every needle.
    fn validation_has(messages: &[String], needles: &[&str]) -> bool {
        messages
            .iter()
            .any(|message| needles.iter().all(|needle| message.contains(needle)))
    }

    #[test]
    fn validate_default_project_file_has_no_errors_and_does_not_mutate() {
        let file = default_project_file(NewProjectSpec::horizontal());
        let before = file.clone();

        let validation = validate_project_file(&file);
        assert!(
            validation.errors.is_empty(),
            "default project must be valid, got: {:?}",
            validation.errors
        );
        assert!(validation.is_valid());
        assert!(
            validation.warnings.is_empty(),
            "default project has no clips, so no warnings either: {:?}",
            validation.warnings
        );
        // Validation is read-only.
        assert_eq!(file, before);

        // `is_valid` is exactly "no errors": warnings alone pass.
        assert!(ProjectValidation::default().is_valid());
        assert!(
            ProjectValidation {
                errors: Vec::new(),
                warnings: vec!["oddity".to_string()],
            }
            .is_valid()
        );
        assert!(
            !ProjectValidation {
                errors: vec!["broken".to_string()],
                warnings: Vec::new(),
            }
            .is_valid()
        );
    }

    #[test]
    fn validate_settings_width_height_and_frame_rate_must_be_positive() {
        // Width 0: one error naming the project and the bad value.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.settings.width = 0;
        let validation = validate_project_file(&file);
        assert_eq!(validation.errors.len(), 1, "{:?}", validation.errors);
        assert!(validation_has(
            &validation.errors,
            &[
                "settings.width",
                "got 0",
                "Untitled Project",
                file.project.id.as_str(),
            ],
        ));
        assert!(!validation.is_valid());

        // Height below zero: same shape.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.settings.height = -5;
        let validation = validate_project_file(&file);
        assert_eq!(validation.errors.len(), 1, "{:?}", validation.errors);
        assert!(validation_has(&validation.errors, &["settings.height", "got -5"]));
        assert!(!validation.is_valid());

        // Frame rate: zero, negative, NaN, and infinite all fail.
        for bad_frame_rate in [0.0, -30.0, f64::NAN, f64::INFINITY] {
            let mut file = default_project_file(NewProjectSpec::horizontal());
            file.project.settings.frame_rate = bad_frame_rate;
            let validation = validate_project_file(&file);
            assert!(
                validation_has(&validation.errors, &["settings.frame_rate"]),
                "frame_rate {bad_frame_rate} must be an error, got: {:?}",
                validation.errors
            );
            assert!(!validation.is_valid());
        }
    }

    #[test]
    fn validate_duplicate_track_ids_is_an_error() {
        let mut file = default_project_file(NewProjectSpec::horizontal());
        let duplicated_id = file.project.timeline.tracks[0].id.clone();
        // Point the audio track at the video track's id.
        file.project.timeline.tracks[1].id = duplicated_id.clone();

        let validation = validate_project_file(&file);
        assert_eq!(validation.errors.len(), 1, "{:?}", validation.errors);
        assert!(validation_has(
            &validation.errors,
            &[
                "duplicate track id",
                duplicated_id.as_str(),
                "Video 1",
                "Audio 1",
            ],
        ));
        assert!(!validation.is_valid());
    }

    #[test]
    fn validate_clip_referencing_missing_media_is_an_error() {
        // The default media library is empty, so any media_id dangles.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        let track_id = push_validation_clip(&mut file, 0, "clip-orphan", "media-absent", 0.0, 2.0);

        let validation = validate_project_file(&file);
        assert_eq!(validation.errors.len(), 1, "{:?}", validation.errors);
        assert!(validation_has(
            &validation.errors,
            &[
                "clip-orphan",
                "media-absent",
                "Video 1",
                track_id.as_str(),
            ],
        ));
        assert!(!validation.is_valid());

        // Adding the referenced item to the library resolves it:
        // the media check is a lookup, not a blanket rejection.
        push_validation_media(&mut file, "media-absent");
        let validation = validate_project_file(&file);
        assert!(
            validation.errors.is_empty(),
            "referenced media resolves the error: {:?}",
            validation.errors
        );
        assert!(validation.is_valid());
    }

    #[test]
    fn validate_clip_duration_must_be_positive_and_finite() {
        for bad_duration in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            let mut file = default_project_file(NewProjectSpec::horizontal());
            push_validation_media(&mut file, "media-1");
            push_validation_clip(&mut file, 0, "clip-bad-duration", "media-1", 0.0, bad_duration);

            let validation = validate_project_file(&file);
            assert_eq!(
                validation.errors.len(),
                1,
                "duration {bad_duration}: {:?}",
                validation.errors
            );
            assert!(validation_has(&validation.errors, &["clip-bad-duration", "duration"]));
            assert!(!validation.is_valid());
        }
    }

    #[test]
    fn validate_clip_negative_or_nonfinite_start_is_an_error() {
        // Per the documented severity policy a clip placed before
        // the timeline origin (or nowhere finite at all) is a
        // structural impossibility, hence an error — unlike the
        // warning-level overlap / stale-duration oddities.
        for bad_start in [-1.0, f64::NAN, f64::INFINITY] {
            let mut file = default_project_file(NewProjectSpec::horizontal());
            push_validation_media(&mut file, "media-1");
            push_validation_clip(&mut file, 0, "clip-bad-start", "media-1", bad_start, 2.0);

            let validation = validate_project_file(&file);
            assert_eq!(
                validation.errors.len(),
                1,
                "start_time {bad_start}: {:?}",
                validation.errors
            );
            assert!(validation_has(&validation.errors, &["clip-bad-start", "start_time"]));
            assert!(!validation.is_valid());
            assert!(
                validation.warnings.is_empty(),
                "unplaceable clips must not also skew the warnings: {:?}",
                validation.warnings
            );
        }
    }

    #[test]
    fn validate_overlapping_clips_on_same_track_warn_with_track_id() {
        let mut file = default_project_file(NewProjectSpec::horizontal());
        push_validation_media(&mut file, "media-1");
        let track_id = push_validation_clip(&mut file, 0, "clip-a", "media-1", 0.0, 5.0);
        push_validation_clip(&mut file, 0, "clip-b", "media-1", 3.0, 5.0);

        let validation = validate_project_file(&file);
        assert!(
            validation.errors.is_empty(),
            "overlap is a warning, not an error: {:?}",
            validation.errors
        );
        assert!(validation.is_valid());
        assert_eq!(validation.warnings.len(), 1, "{:?}", validation.warnings);
        assert!(validation_has(
            &validation.warnings,
            &["overlaps", "clip-a", "clip-b", "Video 1", track_id.as_str()],
        ));

        // Touching end-to-start is not an overlap.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        push_validation_media(&mut file, "media-1");
        push_validation_clip(&mut file, 0, "clip-a", "media-1", 0.0, 5.0);
        push_validation_clip(&mut file, 0, "clip-b", "media-1", 5.0, 2.0);
        let validation = validate_project_file(&file);
        assert!(
            validation.warnings.is_empty(),
            "end-to-start touching must not warn: {:?}",
            validation.warnings
        );

        // Overlapping in time on *different* tracks is fine.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        push_validation_media(&mut file, "media-1");
        push_validation_clip(&mut file, 0, "clip-a", "media-1", 0.0, 5.0);
        push_validation_clip(&mut file, 1, "clip-b", "media-1", 3.0, 5.0);
        let validation = validate_project_file(&file);
        assert!(
            validation.warnings.is_empty(),
            "cross-track overlap must not warn: {:?}",
            validation.warnings
        );
    }

    #[test]
    fn validate_timeline_duration_shorter_than_max_clip_end_warns() {
        let mut file = default_project_file(NewProjectSpec::horizontal());
        push_validation_media(&mut file, "media-1");
        push_validation_clip(&mut file, 0, "clip-a", "media-1", 0.0, 5.0);
        // Override the fixture's generous duration: stored 3s, but
        // the clip ends at 5s.
        file.project.timeline.duration = 3.0;

        let validation = validate_project_file(&file);
        assert!(
            validation.errors.is_empty(),
            "stale timeline duration is a warning: {:?}",
            validation.errors
        );
        assert!(validation.is_valid());
        assert_eq!(validation.warnings.len(), 1, "{:?}", validation.warnings);
        assert!(validation_has(
            &validation.warnings,
            &["timeline", "duration 3", "maximum clip end 5"],
        ));

        // Exactly covering the latest clip end is fine.
        file.project.timeline.duration = 5.0;
        let validation = validate_project_file(&file);
        assert!(
            validation.warnings.is_empty(),
            "duration == max clip end must not warn: {:?}",
            validation.warnings
        );

        // A NaN stored duration warns instead of silently passing
        // the `<` comparison (which is always false for NaN).
        file.project.timeline.duration = f64::NAN;
        let validation = validate_project_file(&file);
        assert!(validation_has(&validation.warnings, &["timeline", "NaN"]));
    }

    #[test]
    fn validate_project_path_loads_then_validates_and_load_failure_is_err() {
        let dir = temp_test_dir("t877-validate-path");

        // A valid file on disk validates clean.
        let file = default_project_file(NewProjectSpec::horizontal());
        let path = dir.join("valid.oreel");
        save_project_model(&path, &file).unwrap();
        let validation = validate_project_path(&path).unwrap();
        assert!(
            validation.errors.is_empty(),
            "saved default project must validate: {:?}",
            validation.errors
        );
        assert!(validation.is_valid());

        // A loadable but invalid file is an `Ok` report carrying
        // errors — validation findings are data, not load errors.
        let mut broken = default_project_file(NewProjectSpec::horizontal());
        broken.project.settings.width = 0;
        let broken_path = dir.join("broken.oreel");
        save_project_model(&broken_path, &broken).unwrap();
        let validation = validate_project_path(&broken_path).unwrap();
        assert!(!validation.is_valid());
        assert!(validation_has(&validation.errors, &["settings.width"]));

        // Load failures (missing file, unparseable content) are
        // `Err`, never an Ok report.
        let missing_err = validate_project_path(&dir.join("missing.oreel")).unwrap_err();
        assert!(
            missing_err.contains("project file I/O error"),
            "unexpected load error: {missing_err}"
        );
        let bad_path = dir.join("bad.oreel");
        fs::write(&bad_path, b"not json").unwrap();
        assert!(validate_project_path(&bad_path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    // --- save_*_validated (T991) ---

    #[test]
    fn save_validated_rejects_invalid_file_and_creates_no_file() {
        let dir = temp_test_dir("t991-validated-no-file");
        let path = dir.join("invalid.oreel");

        // Width 0 (mutated default) is a single validation error.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.settings.width = 0;
        let err = save_project_model_validated(&path, &file).unwrap_err();
        assert!(
            err.starts_with("project validation failed:"),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("settings.width") && err.contains("got 0"),
            "error must name the first validation failure: {err}"
        );
        assert!(
            !err.contains("more"),
            "a single error claims no further errors: {err}"
        );
        assert!(!path.exists(), "rejected save must not create the file");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "rejected save must leave no temp/backup litter"
        );

        // The Save-As validated wrapper rejects identically, also
        // without creating anything.
        let err_as = save_project_as_validated(&file, &path).unwrap_err();
        assert_eq!(err_as, err);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_validated_rejected_overwrite_preserves_existing_file_and_mtime() {
        let dir = temp_test_dir("t991-validated-preserve");
        let path = dir.join("movie.oreel");

        // Seed a valid file with the validated save itself.
        let file = default_project_file(NewProjectSpec::horizontal());
        save_project_model_validated(&path, &file).unwrap();
        let bytes_before = fs::read(&path).unwrap();
        let mtime_before = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(
            !backup_path_for(&path).exists(),
            "first save creates no rolling backup"
        );

        // Two errors (width, then height): the message carries the
        // first and counts the rest.
        let mut invalid = default_project_file(NewProjectSpec::horizontal());
        invalid.project.settings.width = 0;
        invalid.project.settings.height = 0;
        let err = save_project_model_validated(&path, &invalid).unwrap_err();
        assert!(
            err.starts_with("project validation failed: ") && err.contains("settings.width"),
            "first error must be reported: {err}"
        );
        assert!(
            err.contains("(+1 more)"),
            "second error must be counted: {err}"
        );

        // Existing file untouched: byte-identical content, same mtime,
        // and no rolling backup from the rejected overwrite.
        assert_eq!(fs::read(&path).unwrap(), bytes_before);
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            mtime_before,
            "rejected overwrite must not touch mtime"
        );
        assert!(
            !backup_path_for(&path).exists(),
            "rejected save must not create a rolling backup"
        );
        assert_eq!(load_project_model(&path).unwrap(), file);

        // Same preservation through the Save-As validated wrapper.
        let err_as = save_project_as_validated(&invalid, &path).unwrap_err();
        assert_eq!(err_as, err);
        assert_eq!(fs::read(&path).unwrap(), bytes_before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime_before);
        assert!(!backup_path_for(&path).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_validated_valid_file_round_trips() {
        let dir = temp_test_dir("t991-validated-roundtrip");

        let mut file = default_project_file(NewProjectSpec::horizontal());
        file.project.name = "Validated Sample".to_string();

        // Validated typed save -> typed load round-trips exactly.
        let path = dir.join("valid.oreel");
        save_project_model_validated(&path, &file).unwrap();
        assert_eq!(load_project_model(&path).unwrap(), file);

        // Validated Save-As returns the written path and round-trips
        // through both loaders.
        let as_path = dir.join("valid-as.oreel");
        assert_eq!(save_project_as_validated(&file, &as_path).unwrap(), as_path);
        assert_eq!(load_project_model(&as_path).unwrap(), file);
        assert_eq!(load_project_file(&as_path).unwrap(), file);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_validated_allows_warnings_only_overlap() {
        let dir = temp_test_dir("t991-validated-warnings-ok");

        // Overlapping clips on one track: warning only, no errors.
        let mut file = default_project_file(NewProjectSpec::horizontal());
        push_validation_media(&mut file, "media-1");
        push_validation_clip(&mut file, 0, "clip-a", "media-1", 0.0, 5.0);
        push_validation_clip(&mut file, 0, "clip-b", "media-1", 3.0, 5.0);
        let validation = validate_project_file(&file);
        assert!(
            validation.errors.is_empty(),
            "fixture must be warnings-only: {:?}",
            validation.errors
        );
        assert!(
            validation_has(&validation.warnings, &["overlaps", "clip-a", "clip-b"]),
            "fixture must carry the overlap warning: {:?}",
            validation.warnings
        );

        // Warnings do not block either validated save, and the saved
        // project round-trips exactly.
        let path = dir.join("overlap.oreel");
        save_project_model_validated(&path, &file).unwrap();
        assert_eq!(load_project_model(&path).unwrap(), file);

        let as_path = dir.join("overlap-as.oreel");
        assert_eq!(save_project_as_validated(&file, &as_path).unwrap(), as_path);
        assert_eq!(load_project_model(&as_path).unwrap(), file);

        let _ = fs::remove_dir_all(&dir);
    }

    // --- project lock (T1221; PROJECT-LOCK-DESIGN.md §§2-3) ---

    fn lock_test_info(pid: u32, started_at_unix: i64, heartbeat_unix: i64) -> ProjectLockInfo {
        ProjectLockInfo {
            pid,
            hostname: "test-host".to_string(),
            started_at_unix,
            app_version: "0.0.0-test".to_string(),
            heartbeat_unix,
        }
    }

    fn lock_now_unix() -> i64 {
        i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap()
    }

    #[test]
    fn lock_path_for_is_dot_basename_lock_sibling() {
        // Design §2.1 option B (desktop parity): `.` + FULL basename +
        // `.lock` — never a `.oreel.lock` visible spelling, and never
        // the file stem (so `movie.oreel`/`movie.json` cannot collide).
        let dir = Path::new("some").join("dir");
        assert_eq!(
            lock_path_for(&dir.join("movie.oreel")),
            dir.join(".movie.oreel.lock")
        );
        assert_eq!(
            lock_path_for(&dir.join("w5.openreel.json")),
            dir.join(".w5.openreel.json.lock")
        );
        assert_eq!(lock_path_for(&dir.join("movie")), dir.join(".movie.lock"));
        assert_eq!(
            lock_path_for(Path::new("movie.oreel")),
            PathBuf::from(".movie.oreel.lock")
        );
    }

    #[test]
    fn lock_is_stale_boundary_future_and_extremes() {
        let info = lock_test_info(111, 900, 1000);
        assert!(!lock_is_stale(&info, 1000));
        // Exactly PROJECT_LOCK_STALE_S old is still held; one more
        // second is stale (design §9 boundary).
        assert!(!lock_is_stale(&info, 1000 + PROJECT_LOCK_STALE_S));
        assert!(lock_is_stale(&info, 1000 + PROJECT_LOCK_STALE_S + 1));
        // Future heartbeats are never stale (age saturates to 0;
        // design §3.1) — however far in the future.
        assert!(!lock_is_stale(&info, 999));
        assert!(!lock_is_stale(&info, 0));
        assert!(!lock_is_stale(&info, 1000 - 10_000));
        // Extremes saturate instead of wrapping/panicking.
        assert!(!lock_is_stale(&lock_test_info(111, 0, i64::MAX), 0));
        assert!(lock_is_stale(&lock_test_info(111, 0, i64::MIN), 0));
    }

    #[test]
    fn acquire_read_refresh_and_release_round_trip() {
        let dir = temp_test_dir("t1221-lock-roundtrip");
        let project = dir.join("movie.oreel");
        let started = 1_700_000_000;
        let info = lock_test_info(111, started, started);

        // First acquire wins exclusively and writes `info` as-is.
        let lock_path = try_acquire_project_lock(&project, &info, started).unwrap();
        assert_eq!(lock_path, lock_path_for(&project));
        assert!(lock_path.exists());
        assert_eq!(read_project_lock(&lock_path), Some(info.clone()));

        // Stateless core: re-acquiring with the same `info` while the
        // heartbeat is fresh reports HeldBy(own info), not Ok.
        assert_eq!(
            try_acquire_project_lock(&project, &info, started),
            Err(LockAcquireError::HeldBy(info.clone()))
        );

        // Refresh (heartbeat beat) rewrites the heartbeat only.
        let mut refreshed = info.clone();
        refreshed.heartbeat_unix = started + 30;
        assert!(refresh_project_lock(&lock_path, &refreshed));
        assert_eq!(read_project_lock(&lock_path), Some(refreshed.clone()));

        // Releases keyed on the wrong pid or started_at_unix refuse
        // and leave the lock in place (never delete a successor's).
        assert!(!release_project_lock(&lock_path, 999, started));
        assert!(!release_project_lock(&lock_path, 111, started + 1));
        assert_eq!(read_project_lock(&lock_path), Some(refreshed));

        // Correct (pid, started) releases; a second release is a no-op.
        assert!(release_project_lock(&lock_path, 111, started));
        assert!(!lock_path.exists());
        assert_eq!(read_project_lock(&lock_path), None);
        assert!(!release_project_lock(&lock_path, 111, started));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn acquire_held_conflict_reports_existing_holder_untouched() {
        let dir = temp_test_dir("t1221-lock-held");
        let project = dir.join("movie.oreel");
        let t0 = 1_700_000_000;
        let holder = lock_test_info(111, t0, t0);
        let lock_path = try_acquire_project_lock(&project, &holder, t0).unwrap();

        // A second instance (different pid/started) 10 s later, well
        // within the stale window: HeldBy with the holder's exact
        // info, and the file still names the holder.
        let contender = lock_test_info(222, t0 + 10, t0 + 10);
        assert_eq!(
            try_acquire_project_lock(&project, &contender, t0 + 10),
            Err(LockAcquireError::HeldBy(holder.clone()))
        );
        assert_eq!(read_project_lock(&lock_path), Some(holder));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn acquire_stale_takeover_at_boundary_with_injected_now() {
        let dir = temp_test_dir("t1221-lock-stale-takeover");
        let project = dir.join("movie.oreel");
        let t0 = 1_700_000_000;
        let holder = lock_test_info(111, t0, t0);
        let lock_path = try_acquire_project_lock(&project, &holder, t0).unwrap();

        let contender = lock_test_info(222, t0 + 121, t0 + 121);
        // At exactly +120 s the holder is still fresh: held.
        assert_eq!(
            try_acquire_project_lock(&project, &contender, t0 + PROJECT_LOCK_STALE_S),
            Err(LockAcquireError::HeldBy(holder))
        );
        // At +121 s the heartbeat is stale: takeover removes the old
        // lock and the contender's body is what remains on disk.
        assert_eq!(
            try_acquire_project_lock(&project, &contender, t0 + 121).unwrap(),
            lock_path
        );
        assert_eq!(read_project_lock(&lock_path), Some(contender));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_mismatch_missing_and_corrupt_leave_file_untouched() {
        let dir = temp_test_dir("t1221-lock-refresh-guard");
        let project = dir.join("movie.oreel");
        let started = 1_700_000_000;
        let info = lock_test_info(111, started, started);
        let lock_path = try_acquire_project_lock(&project, &info, started).unwrap();
        let bytes_before = fs::read(&lock_path).unwrap();

        // Wrong pid, then wrong started_at_unix: refused, byte-identical.
        assert!(!refresh_project_lock(
            &lock_path,
            &lock_test_info(222, started, started + 30)
        ));
        assert!(!refresh_project_lock(
            &lock_path,
            &lock_test_info(111, started + 1, started + 30)
        ));
        assert_eq!(fs::read(&lock_path).unwrap(), bytes_before);

        // Missing lock file: refused, and not recreated.
        let missing_lock = lock_path_for(&dir.join("missing.oreel"));
        assert!(!refresh_project_lock(&missing_lock, &info));
        assert!(!missing_lock.exists());

        // Corrupt lock file: refused, garbage untouched.
        let corrupt_lock = lock_path_for(&dir.join("corrupt.oreel"));
        fs::write(&corrupt_lock, b"not a lock").unwrap();
        assert!(!refresh_project_lock(&corrupt_lock, &info));
        assert_eq!(fs::read(&corrupt_lock).unwrap(), b"not a lock".to_vec());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_lock_reads_none_young_is_held_old_is_taken_over() {
        // Defined corrupt policy (design §3.1 unreadable rule):
        // `read_project_lock` is None; acquire then applies the
        // 120 s threshold to the lock file's MTIME — young (or
        // future mtime) is HeldBy a synthetic pid-0 holder, file
        // untouched; older than 120 s by mtime is stale and is
        // taken over. The injected `now` makes the old branch
        // testable without backdating mtimes (std cannot).
        let dir = temp_test_dir("t1221-lock-corrupt");
        let project = dir.join("movie.oreel");
        let lock_path = lock_path_for(&project);
        fs::write(&lock_path, b"not json at all {{{").unwrap();
        assert_eq!(read_project_lock(&lock_path), None);

        let wall_now = lock_now_unix();
        let contender = lock_test_info(222, wall_now, wall_now);

        // Young corrupt lock: synthetic-held, garbage untouched.
        match try_acquire_project_lock(&project, &contender, wall_now) {
            Err(LockAcquireError::HeldBy(holder)) => {
                assert_eq!(holder.pid, 0);
                assert!(holder.hostname.is_empty());
                assert!(holder.app_version.is_empty());
            }
            other => panic!("young corrupt lock must be synthetic-held, got: {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(&lock_path).unwrap(),
            "not json at all {{{"
        );

        // Same corrupt file, `now` past the mtime threshold: stale
        // takeover succeeds and our body replaces the garbage.
        let later = wall_now + PROJECT_LOCK_STALE_S + 1;
        assert_eq!(
            try_acquire_project_lock(&project, &contender, later).unwrap(),
            lock_path
        );
        assert_eq!(read_project_lock(&lock_path), Some(contender.clone()));
        assert!(release_project_lock(
            &lock_path,
            contender.pid,
            contender.started_at_unix
        ));

        // Empty file (heartbeat truncate window) reads None and is
        // likewise young-held rather than stolen.
        let empty_project = dir.join("empty.oreel");
        let empty_lock = lock_path_for(&empty_project);
        fs::write(&empty_lock, b"").unwrap();
        assert_eq!(read_project_lock(&empty_lock), None);
        assert!(matches!(
            try_acquire_project_lock(&empty_project, &contender, lock_now_unix()),
            Err(LockAcquireError::HeldBy(holder)) if holder.pid == 0
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn acquire_directory_lock_path_and_missing_parent_are_io_errors() {
        let dir = temp_test_dir("t1221-lock-io");
        let info = lock_test_info(111, 1_700_000_000, 1_700_000_000);

        // Lock path occupied by a directory: Io, never a panic, and
        // the directory is left alone.
        let blocked_project = dir.join("blocked.oreel");
        let blocked_lock = lock_path_for(&blocked_project);
        fs::create_dir(&blocked_lock).unwrap();
        assert!(matches!(
            try_acquire_project_lock(&blocked_project, &info, lock_now_unix()),
            Err(LockAcquireError::Io(_))
        ));
        assert!(blocked_lock.is_dir());

        // Missing parent directory: Io (acquire creates no
        // directories), and nothing is created.
        let missing_project = dir.join("no-such-dir").join("movie.oreel");
        assert!(matches!(
            try_acquire_project_lock(&missing_project, &info, lock_now_unix()),
            Err(LockAcquireError::Io(_))
        ));
        assert!(!lock_path_for(&missing_project).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    // --- ProjectLockGuard heartbeat thread (T1676) ---

    #[test]
    fn lock_guard_acquire_writes_lock_and_release_removes_it() {
        let dir = temp_test_dir("t1676-lock-guard-acquire");
        let project = dir.join("movie.oreel");

        let guard = ProjectLockGuard::acquire(&project, "1.2.3-test").unwrap();
        let lock_path = lock_path_for(&project);
        assert_eq!(guard.lock_path(), lock_path.as_path());
        assert!(lock_path.is_file());
        assert!(!guard.lost());
        let info = guard.info().clone();
        assert_eq!(info.pid, std::process::id());
        assert!(
            !info.hostname.is_empty(),
            "hostname must resolve to a non-empty value (env or fallback)"
        );
        assert_eq!(info.app_version, "1.2.3-test");
        assert_eq!(info.started_at_unix, info.heartbeat_unix);
        assert_eq!(read_project_lock(&lock_path), Some(info));

        // Release wakes the heartbeat thread out of its 30 s sleep and
        // joins it (bounded far below one beat), then removes the lock.
        let started_at = std::time::Instant::now();
        assert!(guard.release());
        assert!(
            started_at.elapsed() < Duration::from_secs(5),
            "release must wake the heartbeat thread immediately, took {:?}",
            started_at.elapsed()
        );
        assert!(!lock_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_guard_held_by_other_reports_existing_holder() {
        let dir = temp_test_dir("t1676-lock-guard-held");
        let project = dir.join("movie.oreel");
        let now = now_unix();
        let holder = lock_test_info(111_222, now, now);
        let lock_path = try_acquire_project_lock(&project, &holder, now).unwrap();

        // A fresh lock pre-acquired by another holder: the guard's
        // acquire must report HeldBy with that exact holder info (this
        // match avoids requiring `ProjectLockGuard: Debug`).
        match ProjectLockGuard::acquire(&project, "1.2.3-test") {
            Err(LockAcquireError::HeldBy(existing)) => assert_eq!(existing, holder),
            Err(other) => panic!("fresh held lock must be HeldBy(holder), got: {other:?}"),
            Ok(_) => panic!("fresh held lock must be HeldBy(holder), got: Ok(guard)"),
        }
        assert_eq!(read_project_lock(&lock_path), Some(holder.clone()));
        assert!(release_project_lock(
            &lock_path,
            holder.pid,
            holder.started_at_unix
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_guard_drop_releases_lock_and_joins_thread() {
        let dir = temp_test_dir("t1676-lock-guard-drop");
        let project = dir.join("movie.oreel");
        let lock_path = lock_path_for(&project);

        let started_at = std::time::Instant::now();
        {
            let guard = ProjectLockGuard::acquire(&project, "1.2.3-test").unwrap();
            assert!(lock_path.is_file());
            assert!(!guard.lost());
        } // Drop: stop + join the thread, then the guarded delete.
        assert!(
            started_at.elapsed() < Duration::from_secs(5),
            "drop must wake and join the heartbeat thread immediately, took {:?}",
            started_at.elapsed()
        );
        assert!(!lock_path.exists(), "drop must remove the lock file");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_guard_lost_flag_after_external_release_and_reacquire() {
        let dir = temp_test_dir("t1676-lock-guard-lost");
        let project = dir.join("movie.oreel");
        let now = now_unix();
        let info = lock_test_info(std::process::id(), now, now);
        let lock_path = try_acquire_project_lock(&project, &info, now).unwrap();

        // Production `acquire` beats every
        // `PROJECT_LOCK_HEARTBEAT_INTERVAL`; factor the interval
        // through `spawn_heartbeat` so this test observes `lost`
        // within one beat instead of waiting 30 s.
        let heartbeat = spawn_heartbeat(
            lock_path.clone(),
            info.clone(),
            Duration::from_millis(20),
        )
        .unwrap();
        let guard = ProjectLockGuard {
            lock_path: lock_path.clone(),
            info: info.clone(),
            stop: heartbeat.stop,
            lost: heartbeat.lost,
            stop_tx: Some(heartbeat.stop_tx),
            handle: Some(heartbeat.handle),
            released: false,
        };
        assert!(!guard.lost());

        // External release + reacquire by a successor: our next beat's
        // refresh sees a (pid, started) mismatch, sets `lost`, exits.
        assert!(release_project_lock(
            &lock_path,
            info.pid,
            info.started_at_unix
        ));
        let successor = lock_test_info(std::process::id().wrapping_add(1), now, now_unix());
        try_acquire_project_lock(&project, &successor, now_unix()).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !guard.lost() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            guard.lost(),
            "heartbeat must flag the lock lost within one beat"
        );

        // Releasing a lost guard deletes nothing: the successor's lock
        // survives (ownership-pair mismatch) and release reports false.
        assert!(!guard.release());
        assert_eq!(read_project_lock(&lock_path), Some(successor.clone()));
        assert!(release_project_lock(
            &lock_path,
            successor.pid,
            successor.started_at_unix
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    // --- Read-only lock probe (T2135: project_lock_holder /
    // project_is_locked_elsewhere) ---

    #[test]
    fn project_lock_holder_missing_present_and_malformed() {
        let dir = temp_test_dir("t2135-lock-holder");
        let project = dir.join("movie.oreel");
        let lock_path = lock_path_for(&project);

        // Missing lock file: Ok(None), and the probe creates nothing.
        assert_eq!(project_lock_holder(&project), Ok(None));
        assert!(!lock_path.exists());

        // Present and well-formed (written via the canonical acquire,
        // as in the T1221 tests above): Ok(Some(holder)), byte-identical
        // afterwards — the probe is a pure read. A heartbeat from 1970
        // still reports its holder: staleness is not filtered here.
        let holder = lock_test_info(111, 1_700_000_000, 1);
        try_acquire_project_lock(&project, &holder, 1_700_000_000).unwrap();
        let bytes_before = fs::read(&lock_path).unwrap();
        assert_eq!(project_lock_holder(&project), Ok(Some(holder.clone())));
        assert_eq!(fs::read(&lock_path).unwrap(), bytes_before);
        assert!(release_project_lock(
            &lock_path,
            holder.pid,
            holder.started_at_unix
        ));

        // Malformed lock bodies are Err naming the paths, never Ok —
        // unlike `read_project_lock`, which collapses them to None.
        for (label, body) in [
            ("garbage", b"not a lock".to_vec()),
            ("wrong-fields", br#"{"pid":111}"#.to_vec()),
            ("non-utf8", vec![0xff, 0xfe]),
        ] {
            let bad_project = dir.join(format!("{label}.oreel"));
            let bad_lock = lock_path_for(&bad_project);
            fs::write(&bad_lock, &body).unwrap();
            let err = project_lock_holder(&bad_project).unwrap_err();
            assert!(
                err.contains(&bad_project.display().to_string()),
                "error must name the project path: {err}"
            );
            assert!(
                err.contains(&bad_lock.display().to_string()),
                "error must name the lock path: {err}"
            );
            // Pure read again: the malformed bytes are untouched.
            assert_eq!(fs::read(&bad_lock).unwrap(), body);
            assert_eq!(read_project_lock(&bad_lock), None);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_is_locked_elsewhere_compares_holder_pid() {
        let dir = temp_test_dir("t2135-locked-elsewhere");
        let project = dir.join("movie.oreel");
        let lock_path = lock_path_for(&project);

        // No lock file: not locked elsewhere, for any pid.
        assert!(!project_is_locked_elsewhere(&project, 111));
        assert!(!project_is_locked_elsewhere(&project, 222));

        // A parseable holder with pid 111: locked elsewhere for every
        // other pid, not for the holder's own pid. Written directly
        // (fs::write of the serialized info) like the corrupt fixtures
        // in the T1221 tests.
        let holder = lock_test_info(111, 1_700_000_000, 1_700_000_000);
        fs::write(&lock_path, serde_json::to_string(&holder).unwrap()).unwrap();
        assert!(project_is_locked_elsewhere(&project, 222));
        assert!(!project_is_locked_elsewhere(&project, 111));

        // Malformed/unreadable lock: false on error, file untouched.
        fs::write(&lock_path, b"not a lock").unwrap();
        assert!(!project_is_locked_elsewhere(&project, 222));
        assert_eq!(fs::read(&lock_path).unwrap(), b"not a lock".to_vec());

        let _ = fs::remove_dir_all(&dir);
    }

    // --- Directory-seeded dialog helpers (T1748) ---

    #[test]
    fn initial_dir_or_last_keeps_existing_dirs_and_drops_the_rest() {
        let dir = temp_test_dir("t1748-initial-dir");
        let nested = dir.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let file = dir.join("movie.oreel");
        fs::write(&file, b"{}").unwrap();

        // Existing directories (top-level and nested) pass through as
        // owned copies: the app passes `settings.last_open_dir` here.
        assert_eq!(initial_dir_or_last(Some(&dir)), Some(dir.clone()));
        assert_eq!(initial_dir_or_last(Some(&nested)), Some(nested.clone()));

        // A regular file, a missing path, an empty path, and `None`
        // all drop to `None` (omit `set_directory`; platform default).
        assert_eq!(initial_dir_or_last(Some(&file)), None);
        assert_eq!(initial_dir_or_last(Some(&dir.join("missing"))), None);
        assert_eq!(initial_dir_or_last(Some(Path::new(""))), None);
        assert_eq!(initial_dir_or_last(None), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_dialog_filter_constants_match_existing_dialogs() {
        // The seeded open/save variants reuse exactly these constants,
        // so the filters cannot drift from the unseeded dialogs. The
        // rfd title/filter/`set_directory` wiring itself is GUI-only
        // and untestable headless (it would block on a modal dialog),
        // so only the underlying constants are pinned here.
        assert_eq!(PROJECT_FILTER_NAME, "OpenReel Project");
        assert_eq!(*PROJECT_EXTENSIONS, ["oreel", "openreel", "json"]);
    }

    // --- File-size labels (T2088) ---

    #[test]
    fn format_file_size_table_b_kib_mib_gib_trimmed() {
        // 1024-based; B plain integer, larger units one decimal
        // rounded to the nearest tenth with a trailing ".0" trimmed,
        // capped at GiB (no TiB unit).
        let cases: &[(u64, &str)] = &[
            (0, "0 B"),
            (1, "1 B"),
            (512, "512 B"),
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1126, "1.1 KiB"),
            (1536, "1.5 KiB"),
            (10240, "10 KiB"),
            (1048576, "1 MiB"),
            (1572864, "1.5 MiB"),
            (1073741824, "1 GiB"),
            (1610612736, "1.5 GiB"),
            (1099511627776, "1024 GiB"),
        ];
        for &(bytes, expected) in cases {
            assert_eq!(format_file_size(bytes), expected, "bytes={bytes}");
        }
    }

    #[test]
    fn project_file_size_label_formats_real_file_and_unknown_on_error() {
        let dir = temp_test_dir("t2088-file-size");

        // A real 1536-byte temp file labels via its metadata length.
        let path = dir.join("sized.oreel");
        fs::write(&path, vec![0u8; 1536]).unwrap();
        assert_eq!(project_file_size_label(&path), "1.5 KiB");

        // An empty temp file is exactly "0 B".
        let empty = dir.join("empty.oreel");
        fs::write(&empty, b"").unwrap();
        assert_eq!(project_file_size_label(&empty), "0 B");

        // Any metadata error (here: missing file) is exactly
        // "unknown size", with nothing else mixed in.
        assert_eq!(
            project_file_size_label(&dir.join("missing.oreel")),
            "unknown size"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    // --- Modification-time comparison (T2116) ---

    /// Set `path`'s mtime via `File::set_modified` (std; same
    /// precedent as the fonts tests).
    fn set_test_mtime(path: &Path, time: std::time::SystemTime) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn project_file_newer_than_is_strict_and_false_on_error() {
        let dir = temp_test_dir("t2116-newer");
        let older = dir.join("older.oreel");
        let newer = dir.join("newer.oreel");
        fs::write(&older, b"old").unwrap();
        fs::write(&newer, b"new").unwrap();

        let base = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        set_test_mtime(&older, base);
        set_test_mtime(
            &newer,
            base + std::time::Duration::from_secs(3600),
        );

        // Strictly newer only.
        assert!(project_file_newer_than(&newer, &older));
        assert!(!project_file_newer_than(&older, &newer));
        assert!(!project_file_newer_than(&older, &older));

        // Equal mtimes are not newer, in either direction.
        set_test_mtime(&newer, base);
        assert!(!project_file_newer_than(&newer, &older));
        assert!(!project_file_newer_than(&older, &newer));

        // Any metadata error (here: missing file on either side,
        // or both) is false, never a panic.
        let missing = dir.join("missing.oreel");
        assert!(!project_file_newer_than(&missing, &older));
        assert!(!project_file_newer_than(&newer, &missing));
        assert!(!project_file_newer_than(&missing, &missing));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_modified_unix_nanos_reports_some_and_none_cases() {
        let dir = temp_test_dir("t2116-nanos");
        let path = dir.join("timed.oreel");
        fs::write(&path, b"{}").unwrap();

        // A known post-epoch mtime (whole + half seconds, which
        // survive common filesystem timestamp granularities).
        set_test_mtime(
            &path,
            std::time::UNIX_EPOCH
                + std::time::Duration::new(1_700_000_000, 500_000_000),
        );
        assert_eq!(
            project_modified_unix_nanos(&path),
            Some(1_700_000_000_500_000_000i128)
        );

        // Exactly at the epoch is Some(0), not None.
        set_test_mtime(&path, std::time::UNIX_EPOCH);
        assert_eq!(project_modified_unix_nanos(&path), Some(0));

        // Metadata error (missing file) is None.
        assert_eq!(
            project_modified_unix_nanos(&dir.join("missing.oreel")),
            None
        );

        // Pre-epoch mtimes are None (documented), when the
        // filesystem preserves a pre-epoch time at all.
        set_test_mtime(
            &path,
            std::time::UNIX_EPOCH - std::time::Duration::from_secs(60),
        );
        if fs::metadata(&path).unwrap().modified().unwrap() < std::time::UNIX_EPOCH {
            assert_eq!(project_modified_unix_nanos(&path), None);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    // --- Modification-time label (T2167) ---

    #[test]
    fn project_modified_label_formats_utc_and_unknown_on_error() {
        let dir = temp_test_dir("t2167-modified-label");
        let path = dir.join("timed.oreel");
        fs::write(&path, b"{}").unwrap();

        // Known epoch pin (verified independently in Python:
        // datetime.fromtimestamp(1_700_000_000, timezone.utc) is
        // 2023-11-14 22:13:20 UTC; seconds are dropped).
        set_test_mtime(
            &path,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        );
        assert_eq!(project_modified_label(&path), "2023-11-14 22:13");

        // The epoch itself is zero-padded and at midnight UTC.
        set_test_mtime(&path, std::time::UNIX_EPOCH);
        assert_eq!(project_modified_label(&path), "1970-01-01 00:00");

        // Any metadata error (here: missing file) is exactly
        // "unknown", with nothing else mixed in.
        assert_eq!(
            project_modified_label(&dir.join("missing.oreel")),
            "unknown"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
