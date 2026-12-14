//! Project file open/save for the native editor.
//!
//! Covers the two halves of file I/O the egui shell needs:
//!
//! * Native open/save dialogs ([`open_project_dialog`],
//!   [`save_project_dialog`]) via `rfd`'s blocking `FileDialog` API,
//!   filtered to OpenReel project files (`.oreel` / `.openreel` / `.json`).
//! * Extension-free load/save ([`load_project`], [`save_project`]). Saving
//!   is atomic: the JSON is fully written (and flushed to disk) to a temp
//!   sibling in the destination directory, then renamed over the target, so
//!   a crash or write failure mid-save never corrupts the previous file.
//! * Typed-model load/save ([`load_project_model`],
//!   [`save_project_model`]) over `crate::model::ProjectFile`, plus
//!   [`default_project_file`] building a minimal new project from a
//!   [`crate::welcome::NewProjectSpec`]. Loading falls back to wrapping a
//!   bare `model::Project` document in a fresh envelope when the file has
//!   no `{version, project}` envelope.
//!
//! # Threading caveat (blocking dialogs)
//!
//! `rfd`'s synchronous `FileDialog::pick_file` / `save_file` block the
//! calling thread until the user picks a file or cancels. They are intended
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

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// Show the native open dialog for a project file. Returns the chosen
/// path, or `None` if the user cancelled.
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn open_project_dialog() -> Option<PathBuf> {
    // rfd 0.15's blocking FileDialog returns Option<PathBuf> directly
    // (FileHandle is the AsyncFileDialog API).
    rfd::FileDialog::new()
        .add_filter(PROJECT_FILTER_NAME, PROJECT_EXTENSIONS)
        .set_title("Open OpenReel Project")
        .pick_file()
}

/// Show the native save dialog for a project file, pre-filled with
/// `default_name` (its extension is preserved; `.oreel` is appended when
/// the chosen name has none). Returns the chosen path, or `None` if the
/// user cancelled. An empty `default_name` falls back to
/// [`DEFAULT_PROJECT_FILE_NAME`].
///
/// Blocking: see the module-level threading caveat — call from the egui
/// `update()` handler in response to a click.
pub fn save_project_dialog(default_name: &str) -> Option<PathBuf> {
    let default_name = if default_name.trim().is_empty() {
        DEFAULT_PROJECT_FILE_NAME
    } else {
        default_name
    };
    rfd::FileDialog::new()
        .add_filter(PROJECT_FILTER_NAME, PROJECT_EXTENSIONS)
        .set_title("Save OpenReel Project")
        .set_file_name(default_name)
        .save_file()
        .map(|path| ensure_project_extension(&path))
}

/// Append the default project extension when a dialog-returned path has
/// none (some platforms do this for the user, others don't).
fn ensure_project_extension(path: &Path) -> PathBuf {
    if path.extension().is_none() {
        path.with_extension("oreel")
    } else {
        path.to_path_buf()
    }
}

/// Load and parse the project file at `path` (any of the accepted project
/// extensions; content is parsed as JSON regardless of extension).
pub fn load_project(path: impl AsRef<Path>) -> Result<ProjectModel> {
    let path = path.as_ref().to_path_buf();
    let text = fs::read_to_string(&path)?;
    let value: Value = serde_json::from_str(&text)?;
    Ok(ProjectModel::from_value(path, value))
}

/// Save `value` as pretty-printed JSON to `path`, atomically: serialize
/// first, write + flush + `sync_all` a uniquely-named temp sibling in the
/// same directory, then rename it over `path` (with a backup-and-restore
/// fallback on Windows, where `rename` refuses to overwrite). The previous
/// file is left intact if any step fails, and no temp/backup files are
/// left behind on success. Missing parent directories are created.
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
        let _ = fs::remove_file(&temp_path);
        return Err(err.into());
    }

    match fs::rename(&temp_path, path) {
        Ok(()) => sync_parent_dir(&parent),
        Err(first_err) if !path.exists() => {
            let _ = fs::remove_file(&temp_path);
            return Err(first_err.into());
        }
        Err(_) => {
            // Windows `rename` will not overwrite an existing destination.
            // Swap via a backup sibling instead, restoring the original if
            // the second rename fails. There is a brief window where the
            // destination does not exist, which is unavoidable without
            // MoveFileEx(REPLACE_EXISTING); the original content survives
            // in the backup until the swap completes.
            let backup_path = unique_sibling(path, "bak");
            if let Err(err) = fs::rename(path, &backup_path) {
                let _ = fs::remove_file(&temp_path);
                return Err(err.into());
            }
            match fs::rename(&temp_path, path) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup_path);
                    sync_parent_dir(&parent);
                }
                Err(err) => {
                    let _ = fs::rename(&backup_path, path);
                    let _ = fs::remove_file(&temp_path);
                    return Err(err.into());
                }
            }
        }
    }
    Ok(())
}

/// Load the project file at `path` as a typed
/// [`model::ProjectFile`]: the file bytes are parsed with
/// `serde_json::from_slice`. Files holding a bare `model::Project`
/// document (no `{version, project}` envelope) are accepted too and
/// wrapped in a fresh envelope at [`model::SCHEMA_VERSION`]. Filesystem
/// failures map to [`ProjectIoError::Io`]; when neither shape parses,
/// the envelope parse error is returned as [`ProjectIoError::Json`]
/// (the envelope is the primary on-disk format, so its diagnostic is
/// the more useful one).
pub fn load_project_model(path: impl AsRef<Path>) -> Result<model::ProjectFile> {
    let bytes = fs::read(path)?;
    match serde_json::from_slice::<model::ProjectFile>(&bytes) {
        Ok(file) => Ok(file),
        Err(envelope_err) => match serde_json::from_slice::<model::Project>(&bytes) {
            Ok(project) => Ok(model::ProjectFile {
                version: model::SCHEMA_VERSION.to_owned(),
                minimum_reader_version: None,
                capabilities: None,
                project,
                extra: BTreeMap::new(),
            }),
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
fn fresh_id(prefix: &str) -> String {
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
        // value, still with no litter.
        let value2 = json!({
            "project": {
                "name": "T505 Sample v2",
                "timeline": { "duration": 3 }
            }
        });
        save_project(&path, &value2).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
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
}
