//! Practice-project core (T3136, MIGRATION 2.10): port of web
//! `services/onboarding/practice-project.ts` plus the pure part of
//! desktop `main/ipc/samples.ts`. The Learn path's "Pick your practice
//! footage" stage lets the user start from the shipped practice clip
//! pack (three short clips + a music bed under `samples/`) or from
//! their own clips; both create the same 1080p30 project shell (see
//! `app.rs:practice_project_file`) and import the chosen files into its
//! media library (never onto the timeline -- placing a clip is lesson 1).
//!
//! Everything here is pure filesystem/logic code with injectable seams:
//!
//! - **Manifest** ([`parse_manifest`], [`read_manifest`], [`list_samples`]):
//!   the zod schema from `samples.ts` (version 1, `^[a-z0-9][a-z0-9-]*$`
//!   ids, video/audio kinds, non-empty name/file/mimeType/license,
//!   non-negative duration/size, optional width/height). An invalid
//!   entry invalidates the whole manifest (zod `safeParse`), and every
//!   entry must stay inside the samples folder after canonicalisation and
//!   exist on disk, so a bad manifest can never point the importer at an
//!   arbitrary file.
//! - **Pack files** ([`load_practice_files`]): videos first, then the
//!   music bed ([`ordered_clips`]), basenames get their extension from
//!   the MIME type when missing, files over [`MAX_SAMPLE_BYTES`] or
//!   unreadable are skipped; an empty result is [`PracticeError::Unavailable`].
//! - **Start flow** ([`run_learn_project`] over the [`PracticeHost`]
//!   seam): reports `Creating your project` -> `Adding <file>` -> `Ready`
//!   progress, creates the project, imports each file (keeping going and
//!   naming failures), errors with [`PracticeError::NoneImported`] when
//!   nothing imported (without committing), then marks the format chosen
//!   and starts the learn path via [`PracticeHost::commit`].
//!   [`start_practice_project`] and [`start_own_clip_project`] (`My first
//!   edit`, empty pick -> [`PracticeError::EmptyPick`]) are the two entry
//!   points; [`practice_clips_available`] hides the practice card when
//!   the pack has no video.
//!
//! The Learn sheet UI (cards, clip strip, progress bar) and hosting the
//! pack/own-clip flows in `app.rs` build on this module.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Name of the project "Use my own clip" creates (web
/// `startOwnClipProject`).
pub const OWN_CLIP_PROJECT_NAME: &str = "My first edit";

/// Hard ceiling on one practice clip file, mirroring `samples.ts`
/// `MAX_SAMPLE_BYTES` (64 MiB): a bad manifest can never make the
/// importer read an arbitrarily large file into memory.
pub const MAX_SAMPLE_BYTES: u64 = 64 * 1024 * 1024;

/// Environment override for the samples folder (used by packaged
/// builds/tests where the pack does not sit relative to the
/// executable).
pub const SAMPLES_DIR_ENV: &str = "OPENREEL_SAMPLES_DIR";

/// Media kind of a practice clip (`info.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleKind {
    Video,
    Audio,
}

impl SampleKind {
    /// Stable manifest spelling (`"video"` / `"audio"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }

    /// Parse the manifest kind; anything else is invalid.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "video" => Some(Self::Video),
            "audio" => Some(Self::Audio),
            _ => None,
        }
    }
}

/// One validated manifest clip (`SampleClipInfo` in the web/desktop
/// shared types).
#[derive(Debug, Clone, PartialEq)]
pub struct SampleClipInfo {
    pub id: String,
    pub name: String,
    pub kind: SampleKind,
    /// File name relative to the samples folder.
    pub file: String,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_sec: f64,
    pub size_bytes: f64,
    pub license: String,
}

/// The bytes of one clip as the desktop bridge returns them
/// (`SampleClipData`): id, file basename, MIME type and contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleClipData {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// One clip ready to import into a project: a practice-pack file or a
/// file the user picked for "Use my own clip".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PracticeFile {
    pub path: PathBuf,
    /// File name shown while importing (`Adding <name>`) and in the
    /// failure list.
    pub name: String,
    pub mime_type: String,
}

/// User-facing failure of the Learn start flow (web thrown messages in
/// `practice-project.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PracticeError {
    /// The pack (or its videos) is missing (`PracticeUnavailableError`).
    Unavailable,
    /// "Use my own clip" was confirmed with no files.
    EmptyPick,
    /// No picked file could be imported; the editor is not opened.
    NoneImported,
    /// The host could not create the project.
    CreateFailed,
}

impl PracticeError {
    /// The message shown in the sheet's error line.
    pub fn message(&self) -> &'static str {
        match self {
            Self::Unavailable => "Practice clips are not available in this build.",
            Self::EmptyPick => "Pick a clip to practise with.",
            Self::NoneImported => "None of those files could be imported. Try a different clip.",
            Self::CreateFailed => "Could not create the project. Try again.",
        }
    }
}

impl std::fmt::Display for PracticeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Progress reported while a Learn project starts (`PracticeProgress` in
/// `practice-project.ts`): a human-readable stage plus done/total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PracticeProgress {
    pub stage: String,
    pub done: usize,
    pub total: usize,
}

impl PracticeProgress {
    /// Whole-percent progress for the bar (`Math.round((done / total) *
    /// 100)`, 0 when `total` is 0).
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 0;
        }
        ((self.done as f64 / self.total as f64) * 100.0).round() as u32
    }
}

/// Outcome of a successful Learn project start (`PracticeResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PracticeResult {
    pub project_id: String,
    pub imported: usize,
    /// Names of the files that failed to import (import still succeeded).
    pub failed: Vec<String>,
}

/// What the start flow needs from the app (`startLearnProject` side
/// effects).
pub trait PracticeHost {
    /// Create a new empty project named `name`; returns its id, or
    /// `None` when creation failed.
    fn create_project(&mut self, name: &str) -> Option<String>;
    /// Import one file into the project's media library (not onto the
    /// timeline). Returns whether the import succeeded.
    fn import_file(&mut self, file: &PracticeFile) -> bool;
    /// Mark the project's format as chosen and start the learn path
    /// (web `markFormatChosen(project.id)` + `onboarding.start("learn",
    /// "learn")`).
    fn commit(&mut self, project_id: &str);
}

// ---------------------------------------------------------------------
// Manifest (web desktop `main/ipc/samples.ts`)
// ---------------------------------------------------------------------

/// Whether `id` matches the manifest id rule `^[a-z0-9][a-z0-9-]*$`.
pub fn is_valid_sample_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

fn required_string(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn non_negative_number(object: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    let value = object.get(key)?.as_f64()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Optional integer dimension: missing is `Ok(None)`; present must be a
/// non-negative integer that fits `u32` (zod's `z.number().optional()`
/// rejects `null` and non-numbers).
fn optional_dimension(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u32>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(raw) => {
            let value = raw.as_f64().ok_or(())?;
            if value.is_finite()
                && value >= 0.0
                && value.fract() == 0.0
                && value <= f64::from(u32::MAX)
            {
                Ok(Some(value as u32))
            } else {
                Err(())
            }
        }
    }
}

fn parse_manifest_clip(raw: &Value) -> Option<SampleClipInfo> {
    let object = raw.as_object()?;
    let id = required_string(object, "id")?;
    if !is_valid_sample_id(&id) {
        return None;
    }
    let kind = SampleKind::parse(object.get("kind")?.as_str()?)?;
    let width = optional_dimension(object, "width").ok()?;
    let height = optional_dimension(object, "height").ok()?;
    Some(SampleClipInfo {
        id,
        name: required_string(object, "name")?,
        kind,
        file: required_string(object, "file")?,
        mime_type: required_string(object, "mimeType")?,
        width,
        height,
        duration_sec: non_negative_number(object, "durationSec")?,
        size_bytes: non_negative_number(object, "sizeBytes")?,
        license: required_string(object, "license")?,
    })
}

/// Parse and validate a manifest (web `manifestSchema.safeParse`): any
/// schema failure yields an empty list, so a hand-edited bad manifest
/// hides the practice pack instead of half-loading it. Unknown object
/// keys are ignored like zod's default stripping.
pub fn parse_manifest(raw: &str) -> Vec<SampleClipInfo> {
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(object) = parsed.as_object() else {
        return Vec::new();
    };
    if object.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Vec::new();
    }
    let Some(clips) = object.get("clips").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parsed_clips = Vec::with_capacity(clips.len());
    for clip in clips {
        match parse_manifest_clip(clip) {
            Some(info) => parsed_clips.push(info),
            None => return Vec::new(),
        }
    }
    parsed_clips
}

/// Resolve a manifest `file` inside `root`, returning the canonical
/// path only when it stays strictly inside the canonical root, exists
/// and is a regular file. Rejects absolute paths, drive/UNC prefixes
/// and `..` components before touching the filesystem (the web
/// `readManifest` + `getSample` containment rules).
fn contained_file(root: &Path, file: &str) -> Option<PathBuf> {
    let relative = Path::new(file);
    let mut components = relative.components();
    if matches!(
        components.next(),
        Some(Component::RootDir | Component::Prefix(_)) | None
    ) {
        return None;
    }
    if relative
        .components()
        .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let real_root = std::fs::canonicalize(root).ok()?;
    let full = std::fs::canonicalize(real_root.join(relative)).ok()?;
    if !full.starts_with(&real_root) || full == real_root || !full.is_file() {
        return None;
    }
    Some(full)
}

/// Read the manifest at `root/manifest.json` and keep only clips whose
/// file resolves inside `root` and exists (web `readManifest`). Any
/// read/parse failure yields an empty list.
pub fn read_manifest(root: &Path) -> Vec<SampleClipInfo> {
    let Ok(raw) = std::fs::read_to_string(root.join("manifest.json")) else {
        return Vec::new();
    };
    parse_manifest(&raw)
        .into_iter()
        .filter(|clip| contained_file(root, &clip.file).is_some())
        .collect()
}

/// List the shipped practice clips in the manifest order (web
/// `listSamples`); empty when the pack is missing or invalid.
pub fn list_samples(root: &Path) -> Vec<SampleClipInfo> {
    read_manifest(root)
}

/// Whether the pack ships at least one video clip (web
/// `practiceClipsAvailable`): when false the Learn sheet offers only
/// "Use my own clip".
pub fn practice_clips_available(root: &Path) -> bool {
    list_samples(root)
        .iter()
        .any(|clip| clip.kind == SampleKind::Video)
}

/// Read one clip's bytes by id (web `getSample`): `None` when the id is
/// unknown, the file is not a regular file, exceeds [`MAX_SAMPLE_BYTES`]
/// or cannot be read. `name` is the file's basename; `mime_type` comes
/// from the manifest.
pub fn get_sample_data(root: &Path, id: &str) -> Option<SampleClipData> {
    let clip = read_manifest(root).into_iter().find(|clip| clip.id == id)?;
    let full = contained_file(root, &clip.file)?;
    let metadata = std::fs::metadata(&full).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SAMPLE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&full).ok()?;
    let name = Path::new(&clip.file)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| clip.file.clone());
    Some(SampleClipData {
        id: clip.id,
        name,
        mime_type: clip.mime_type,
        bytes,
    })
}

// ---------------------------------------------------------------------
// Resource root + file naming
// ---------------------------------------------------------------------

/// Values for [`samples_resource_root_for`]: the exe-local layouts the
/// native app can be packaged in. First `samples/manifest.json` that
/// exists wins.
fn samples_root_candidates(exe_dir: &Path) -> [PathBuf; 3] {
    [
        exe_dir.join("samples"),
        exe_dir.join("resources").join("samples"),
        exe_dir.join("..").join("Resources").join("samples"),
    ]
}

/// Samples folder next to `exe_dir`: `samples/` (plain bundle),
/// `resources/samples/` (Tauri-style resource dir) or
/// `../Resources/samples/` (macOS `.app/Contents/MacOS` layout),
/// falling back to `exe_dir/samples` when none has a manifest yet.
pub fn samples_resource_root_for(exe_dir: &Path) -> PathBuf {
    let candidates = samples_root_candidates(exe_dir);
    candidates
        .iter()
        .find(|candidate| candidate.join("manifest.json").is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

/// Samples folder for the running process: [`SAMPLES_DIR_ENV`] when
/// set and non-empty, else [`samples_resource_root_for`] of the
/// executable's directory.
pub fn samples_resource_root() -> PathBuf {
    if let Some(dir) = std::env::var_os(SAMPLES_DIR_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    samples_resource_root_for(&exe_dir)
}

/// File extension for a MIME type (web `extensionFor`); unknown types
/// fall back to `bin`.
pub fn extension_for(mime_type: &str) -> &'static str {
    match mime_type {
        "video/mp4" => "mp4",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/wav" => "wav",
        _ => "bin",
    }
}

/// Whether `name` already ends with a `.[a-z0-9]+` extension
/// (`/\.[a-z0-9]+$/i`, case-insensitive ASCII).
fn has_ascii_extension(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, extension)) => {
            !extension.is_empty() && extension.chars().all(|ch| ch.is_ascii_alphanumeric())
        }
        None => false,
    }
}

/// Clips in import order (web `loadPracticeFiles`): videos first, then
/// the music bed, preserving manifest order inside each kind.
pub fn ordered_clips(clips: &[SampleClipInfo]) -> Vec<&SampleClipInfo> {
    let videos = clips.iter().filter(|clip| clip.kind == SampleKind::Video);
    let audio = clips.iter().filter(|clip| clip.kind == SampleKind::Audio);
    videos.chain(audio).collect()
}

/// At most three video clips for the practice card's poster strip
/// (web `PracticeClipStrip`: `filter(video).slice(0, 3)`) paired with
/// the length label ([`format_clip_length`]).
pub fn clip_strip_entries(clips: &[SampleClipInfo]) -> Vec<(&SampleClipInfo, String)> {
    clips
        .iter()
        .filter(|clip| clip.kind == SampleKind::Video)
        .take(3)
        .map(|clip| (clip, format_clip_length(clip.duration_sec)))
        .collect()
}

/// Length label `m:ss` (web `formatClipLength`: round to nearest whole
/// second, clamp negative to zero).
pub fn format_clip_length(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0).round() as u64
    } else {
        0
    };
    format!("{}:{:02}", total / 60, total % 60)
}

/// Load the practice pack as importable files (web `loadPracticeFiles`):
/// videos first then music, unreadable/too-large clips skipped, and the
/// file name gets its MIME extension when the manifest file name has
/// none. An empty pack (or one where nothing loaded) is
/// [`PracticeError::Unavailable`].
pub fn load_practice_files(root: &Path) -> Result<Vec<PracticeFile>, PracticeError> {
    let clips = read_manifest(root);
    if clips.is_empty() {
        return Err(PracticeError::Unavailable);
    }
    let mut files = Vec::new();
    for clip in ordered_clips(&clips) {
        let Some(full) = contained_file(root, &clip.file) else {
            continue;
        };
        let Ok(metadata) = std::fs::metadata(&full) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > MAX_SAMPLE_BYTES {
            continue;
        }
        let base = Path::new(&clip.file)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| clip.file.clone());
        let name = if has_ascii_extension(&base) {
            base
        } else {
            format!("{base}.{}", extension_for(&clip.mime_type))
        };
        files.push(PracticeFile {
            path: full,
            name,
            mime_type: clip.mime_type.clone(),
        });
    }
    if files.is_empty() {
        return Err(PracticeError::Unavailable);
    }
    Ok(files)
}

/// Wrap a file picked for "Use my own clip" as a [`PracticeFile`]: the
/// display name is the file name and the MIME type comes from the
/// extension (the host only needs the path; the name feeds the
/// `Adding <name>` progress stage and failure list).
pub fn practice_file_from_path(path: &Path) -> PracticeFile {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let mime_type = match extension.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    };
    PracticeFile {
        path: path.to_path_buf(),
        name,
        mime_type: mime_type.to_string(),
    }
}

// ---------------------------------------------------------------------
// Learn project start (web `startLearnProject` / `startPracticeProject`
// / `startOwnClipProject`)
// ---------------------------------------------------------------------

/// Create the Learn project and import `files` into its media library
/// (web `startLearnProject`). Reports `Creating your project` (0/total)
/// before creating, `Adding <file>` (settled count / total) before each
/// import, and `Ready` (total/total) after committing. A failed import
/// is recorded in `PracticeResult::failed` and the loop continues;
/// when nothing imported the flow fails with
/// [`PracticeError::NoneImported`] and never commits. `name` defaults to
/// [`crate::lessons::PRACTICE_PROJECT_NAME`] ("Practice project").
pub fn run_learn_project(
    host: &mut dyn PracticeHost,
    files: &[PracticeFile],
    name: Option<&str>,
    on_progress: &mut dyn FnMut(&PracticeProgress),
) -> Result<PracticeResult, PracticeError> {
    if files.is_empty() {
        return Err(PracticeError::EmptyPick);
    }
    let total = files.len();
    on_progress(&PracticeProgress {
        stage: "Creating your project".to_string(),
        done: 0,
        total,
    });
    let project_name = name.unwrap_or(crate::lessons::PRACTICE_PROJECT_NAME);
    let Some(project_id) = host.create_project(project_name) else {
        return Err(PracticeError::CreateFailed);
    };
    let mut imported = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for file in files {
        on_progress(&PracticeProgress {
            stage: format!("Adding {}", file.name),
            done: imported + failed.len(),
            total,
        });
        if host.import_file(file) {
            imported += 1;
        } else {
            failed.push(file.name.clone());
        }
    }
    if imported == 0 {
        return Err(PracticeError::NoneImported);
    }
    host.commit(&project_id);
    on_progress(&PracticeProgress {
        stage: "Ready".to_string(),
        done: total,
        total,
    });
    Ok(PracticeResult {
        project_id,
        imported,
        failed,
    })
}

/// "Use the practice clips (recommended)": load the pack and start the
/// Learn project named "Practice project" (web `startPracticeProject`).
pub fn start_practice_project(
    host: &mut dyn PracticeHost,
    root: &Path,
    on_progress: &mut dyn FnMut(&PracticeProgress),
) -> Result<PracticeResult, PracticeError> {
    let files = load_practice_files(root)?;
    run_learn_project(host, &files, None, on_progress)
}

/// "Use my own clip": same flow under the name "My first edit" (web
/// `startOwnClipProject`).
pub fn start_own_clip_project(
    host: &mut dyn PracticeHost,
    files: &[PracticeFile],
    on_progress: &mut dyn FnMut(&PracticeProgress),
) -> Result<PracticeResult, PracticeError> {
    run_learn_project(host, files, Some(OWN_CLIP_PROJECT_NAME), on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED_SAMPLES_DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../desktop/resources/samples"
    );

    fn temp_root(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "openreel-t3136-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create temp samples root");
        root
    }

    fn manifest_entry(id: &str, kind: &str, file: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"{id}","kind":"{kind}","file":"{file}","mimeType":"{}","durationSec":6,"sizeBytes":3,"license":"CC0"}}"#,
            if kind == "audio" { "audio/mpeg" } else { "video/mp4" }
        )
    }

    fn manifest(clips: &[String]) -> String {
        format!(r#"{{"version":1,"clips":[{}]}}"#, clips.join(","))
    }

    fn sample_info(id: &str, kind: SampleKind, file: &str, mime: &str) -> SampleClipInfo {
        SampleClipInfo {
            id: id.to_string(),
            name: id.to_string(),
            kind,
            file: file.to_string(),
            mime_type: mime.to_string(),
            width: None,
            height: None,
            duration_sec: 6.0,
            size_bytes: 3.0,
            license: "CC0".to_string(),
        }
    }

    fn file(name: &str) -> PracticeFile {
        PracticeFile {
            path: PathBuf::from(format!("/tmp/{name}")),
            name: name.to_string(),
            mime_type: "video/mp4".to_string(),
        }
    }

    #[derive(Default)]
    struct FakeHost {
        created: Vec<String>,
        imported: Vec<String>,
        committed: Vec<String>,
        fail_names: Vec<String>,
        create_ok: bool,
    }

    impl FakeHost {
        fn working() -> Self {
            Self {
                create_ok: true,
                ..Self::default()
            }
        }
    }

    impl PracticeHost for FakeHost {
        fn create_project(&mut self, name: &str) -> Option<String> {
            self.created.push(name.to_string());
            self.create_ok.then(|| "proj-1".to_string())
        }

        fn import_file(&mut self, file: &PracticeFile) -> bool {
            self.imported.push(file.name.clone());
            !self.fail_names.contains(&file.name)
        }

        fn commit(&mut self, project_id: &str) {
            self.committed.push(project_id.to_string());
        }
    }

    #[test]
    fn manifest_lists_the_shipped_pack() {
        let root = Path::new(SHIPPED_SAMPLES_DIR);
        let clips = list_samples(root);
        assert_eq!(clips.len(), 4, "pack should list three videos + music");
        assert_eq!(clips[0].id, "practice-aurora");
        assert_eq!(clips[0].name, "Aurora drift");
        assert_eq!(clips[0].kind, SampleKind::Video);
        assert_eq!(clips[0].file, "practice-aurora.mp4");
        assert_eq!(clips[0].mime_type, "video/mp4");
        assert_eq!(clips[0].width, Some(1280));
        assert_eq!(clips[0].height, Some(720));
        assert_eq!(clips[0].duration_sec, 6.0);
        assert!(clips[0].license.starts_with("CC0-1.0"));
        assert_eq!(
            clips
                .iter()
                .filter(|clip| clip.kind == SampleKind::Video)
                .count(),
            3
        );
        let music: Vec<_> = clips
            .iter()
            .filter(|clip| clip.kind == SampleKind::Audio)
            .collect();
        assert_eq!(music.len(), 1);
        assert_eq!(music[0].mime_type, "audio/mpeg");
        assert!(practice_clips_available(root));
    }

    #[test]
    fn manifest_schema_matches_the_desktop_validation() {
        let good = manifest_entry("practice-a", "video", "a.mp4");
        let with_extra = good.replace("}", r#","extra":true}"#);
        let parsed = parse_manifest(&manifest(&[with_extra]));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].width, None);

        for (label, raw) in [
            ("wrong version", manifest(&[good.clone()]).replace("\"version\":1", "\"version\":2")),
            ("string version", manifest(&[good.clone()]).replace("\"version\":1", "\"version\":\"1\"")),
            ("missing version", manifest(&[good.clone()]).replace("\"version\":1,", "")),
            ("clips not array", r#"{"version":1,"clips":{}}"#.to_string()),
            ("invalid id uppercase", manifest(&[manifest_entry("Bad", "video", "a.mp4")])),
            ("invalid id leading dash", manifest(&[manifest_entry("-a", "video", "a.mp4")])),
            ("invalid kind", manifest(&[manifest_entry("a", "image", "a.mp4")])),
            ("empty name", manifest(&[good.replace("\"name\":\"practice-a\"", "\"name\":\"\"")])),
            ("empty file", manifest(&[good.replace("\"file\":\"a.mp4\"", "\"file\":\"\"")])),
            ("empty mime", manifest(&[good.replace("\"video/mp4\"", "\"\"")])),
            ("empty license", manifest(&[good.replace("\"CC0\"", "\"\"")])),
            ("negative duration", manifest(&[good.replace("\"durationSec\":6", "\"durationSec\":-1")])),
            ("negative size", manifest(&[good.replace("\"sizeBytes\":3", "\"sizeBytes\":-1")])),
            ("null width", manifest(&[good.replace(",\"durationSec\"", ",\"width\":null,\"durationSec\"")])),
            ("fractional width", manifest(&[good.replace(",\"durationSec\"", ",\"width\":12.5,\"durationSec\"")])),
            ("missing required field", manifest(&[good.replace("\"license\":\"CC0\",", "").replace(",\"license\":\"CC0\"", "")])),
        ] {
            assert!(parse_manifest(&raw).is_empty(), "{label} must invalidate the manifest");
        }
        // One bad clip invalidates the whole manifest.
        let bad = manifest(&[good.clone(), manifest_entry("BAD", "video", "b.mp4")]);
        assert!(parse_manifest(&bad).is_empty());
        // Optional integer dimensions are kept when present.
        let sized = good.replace(",\"durationSec\"", ",\"width\":1280,\"height\":720,\"durationSec\"");
        let parsed = parse_manifest(&manifest(&[sized]));
        assert_eq!(parsed[0].width, Some(1280));
        assert_eq!(parsed[0].height, Some(720));
        // Not JSON at all.
        assert!(parse_manifest("{not json").is_empty());
    }

    #[test]
    fn read_manifest_keeps_only_contained_existing_files() {
        let root = temp_root("containment");
        let outside = root.parent().expect("temp parent").join(format!(
            "openreel-t3136-outside-{}.mp4",
            std::process::id()
        ));
        std::fs::write(&outside, b"outside").expect("write outside file");
        std::fs::create_dir_all(root.join("sub")).expect("create sub dir");
        std::fs::write(root.join("good.mp4"), b"good").expect("write good");
        std::fs::write(root.join("sub").join("inside.mp4"), b"inside").expect("write inside");
        let raw = manifest(&[
            manifest_entry("good", "video", "good.mp4"),
            manifest_entry("missing", "video", "missing.mp4"),
            manifest_entry("escape", "video", "../openreel-t3136-outside.mp4"),
            manifest_entry("nested", "video", "sub/inside.mp4"),
            manifest_entry("dotslash", "video", "./good.mp4"),
        ]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        let clips = list_samples(&root);
        let ids: Vec<&str> = clips.iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(ids, vec!["good", "nested", "dotslash"]);

        // A directory named like a clip is not a regular file.
        std::fs::create_dir_all(root.join("dir.mp4")).expect("create dir named like clip");
        let raw = manifest(&[manifest_entry("dir", "video", "dir.mp4")]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        assert!(list_samples(&root).is_empty());

        // Missing manifest -> empty, never an error surfaced to the UI.
        std::fs::remove_file(root.join("manifest.json")).expect("remove manifest");
        assert!(list_samples(&root).is_empty());
        assert!(!practice_clips_available(&root));

        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn read_manifest_rejects_a_symlink_that_leaves_the_samples_folder() {
        let root = temp_root("symlink");
        let outside = root.parent().expect("temp parent").join(format!(
            "openreel-t3136-target-{}.mp4",
            std::process::id()
        ));
        std::fs::write(&outside, b"outside").expect("write outside file");
        std::os::unix::fs::symlink(&outside, root.join("link.mp4")).expect("create symlink");
        let raw = manifest(&[manifest_entry("link", "video", "link.mp4")]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        assert!(list_samples(&root).is_empty());
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn get_sample_data_reads_by_id_and_uses_the_basename() {
        let root = temp_root("get");
        std::fs::create_dir_all(root.join("clips")).expect("create clips dir");
        std::fs::write(root.join("clips").join("a.mp4"), [1u8, 2, 3]).expect("write clip");
        let raw = manifest(&[manifest_entry("a", "video", "clips/a.mp4")]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        let data = get_sample_data(&root, "a").expect("clip data");
        assert_eq!(data.id, "a");
        assert_eq!(data.name, "a.mp4");
        assert_eq!(data.mime_type, "video/mp4");
        assert_eq!(data.bytes, vec![1, 2, 3]);
        assert_eq!(get_sample_data(&root, "unknown"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extension_and_length_helpers_match_the_web() {
        assert_eq!(extension_for("video/mp4"), "mp4");
        assert_eq!(extension_for("audio/mpeg"), "mp3");
        assert_eq!(extension_for("audio/mp4"), "m4a");
        assert_eq!(extension_for("audio/wav"), "wav");
        assert_eq!(extension_for("audio/ogg"), "bin");
        assert_eq!(format_clip_length(6.0), "0:06");
        assert_eq!(format_clip_length(0.4), "0:00");
        assert_eq!(format_clip_length(0.5), "0:01");
        assert_eq!(format_clip_length(59.6), "1:00");
        assert_eq!(format_clip_length(125.2), "2:05");
        assert_eq!(format_clip_length(-3.0), "0:00");
        assert_eq!(format_clip_length(f64::NAN), "0:00");
    }

    #[test]
    fn practice_file_from_path_uses_the_file_name_and_extension_mime() {
        let video = practice_file_from_path(Path::new("/tmp/My Clip.MP4"));
        assert_eq!(video.path, PathBuf::from("/tmp/My Clip.MP4"));
        assert_eq!(video.name, "My Clip.MP4");
        assert_eq!(video.mime_type, "video/mp4");
        let audio = practice_file_from_path(Path::new("beat.wav"));
        assert_eq!(audio.name, "beat.wav");
        assert_eq!(audio.mime_type, "audio/wav");
        let unknown = practice_file_from_path(Path::new("notes.xyz"));
        assert_eq!(unknown.mime_type, "application/octet-stream");
    }

    #[test]
    fn ordered_clips_puts_videos_first_and_the_strip_takes_three_videos() {
        let clips = vec![
            sample_info("music", SampleKind::Audio, "m.mp3", "audio/mpeg"),
            sample_info("a", SampleKind::Video, "a.mp4", "video/mp4"),
            sample_info("b", SampleKind::Video, "b.mp4", "video/mp4"),
            sample_info("c", SampleKind::Video, "c.mp4", "video/mp4"),
            sample_info("d", SampleKind::Video, "d.mp4", "video/mp4"),
        ];
        let ids: Vec<&str> = ordered_clips(&clips).iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c", "d", "music"]);
        let strip = clip_strip_entries(&clips);
        let strip_ids: Vec<&str> = strip.iter().map(|(clip, _)| clip.id.as_str()).collect();
        assert_eq!(strip_ids, vec!["a", "b", "c"]);
        assert_eq!(strip[0].1, "0:06");
    }

    #[test]
    fn load_practice_files_orders_clips_and_falls_back_to_mime_extension() {
        let root = temp_root("load");
        std::fs::write(root.join("a.mp4"), b"a").expect("write a");
        std::fs::write(root.join("b.MP4"), b"b").expect("write b");
        std::fs::write(root.join("music"), b"m").expect("write music");
        let raw = manifest(&[
            manifest_entry("music", "audio", "music"),
            manifest_entry("a", "video", "a.mp4"),
            manifest_entry("b", "video", "b.MP4"),
        ]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        let files = load_practice_files(&root).expect("practice files");
        let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, vec!["a.mp4", "b.MP4", "music.mp3"]);
        assert_eq!(files[0].mime_type, "video/mp4");
        assert_eq!(files[2].mime_type, "audio/mpeg");
        assert!(files[0].path.is_absolute());

        // No manifest at all -> unavailable.
        std::fs::remove_file(root.join("manifest.json")).expect("remove manifest");
        assert_eq!(load_practice_files(&root), Err(PracticeError::Unavailable));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_practice_files_with_only_audio_is_unavailable_via_start() {
        let root = temp_root("audio-only");
        std::fs::write(root.join("music.mp3"), b"m").expect("write music");
        let raw = manifest(&[manifest_entry("music", "audio", "music.mp3")]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        assert!(!practice_clips_available(&root));
        // load still returns the audio file, matching the web loader.
        assert_eq!(load_practice_files(&root).expect("files").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn samples_resource_root_prefers_existing_layouts() {
        let root = temp_root("resource-root");
        let exe_dir = root.join("bin");
        std::fs::create_dir_all(&exe_dir).expect("create exe dir");
        // Nothing exists yet: falls back to <exe_dir>/samples.
        assert_eq!(samples_resource_root_for(&exe_dir), exe_dir.join("samples"));
        // Tauri-style resources/samples wins when it has a manifest.
        let resources = exe_dir.join("resources").join("samples");
        std::fs::create_dir_all(&resources).expect("create resources samples");
        std::fs::write(resources.join("manifest.json"), "{}").expect("write manifest");
        assert_eq!(samples_resource_root_for(&exe_dir), resources);
        // The plain exe-local samples folder wins over resources when present.
        let local = exe_dir.join("samples");
        std::fs::create_dir_all(&local).expect("create local samples");
        std::fs::write(local.join("manifest.json"), "{}").expect("write manifest");
        assert_eq!(samples_resource_root_for(&exe_dir), local);
        // macOS .app/Contents/MacOS layout: ../Resources/samples.
        let mac = root.join("App.app").join("Contents");
        let mac_bin = mac.join("MacOS");
        let mac_resources = mac.join("Resources").join("samples");
        std::fs::create_dir_all(&mac_bin).expect("create mac bin");
        std::fs::create_dir_all(&mac_resources).expect("create mac resources");
        std::fs::write(mac_resources.join("manifest.json"), "{}").expect("write manifest");
        assert_eq!(
            samples_resource_root_for(&mac_bin),
            mac_bin.join("..").join("Resources").join("samples")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn progress_percent_rounds_like_the_web() {
        let progress = |done: usize, total: usize| PracticeProgress {
            stage: String::new(),
            done,
            total,
        };
        assert_eq!(progress(0, 0).percent(), 0);
        assert_eq!(progress(0, 3).percent(), 0);
        assert_eq!(progress(1, 3).percent(), 33);
        assert_eq!(progress(2, 3).percent(), 67);
        assert_eq!(progress(3, 3).percent(), 100);
        assert_eq!(progress(1, 8).percent(), 13);
    }

    #[test]
    fn run_learn_project_creates_imports_commits_and_reports_stages() {
        let mut host = FakeHost::working();
        let files = vec![file("a.mp4"), file("b.mp4"), file("music.mp3")];
        let mut stages: Vec<String> = Vec::new();
        let mut progress: Vec<PracticeProgress> = Vec::new();
        let result = run_learn_project(&mut host, &files, None, &mut |event| {
            stages.push(event.stage.clone());
            progress.push(event.clone());
        })
        .expect("learn project");
        assert_eq!(
            result,
            PracticeResult {
                project_id: "proj-1".to_string(),
                imported: 3,
                failed: Vec::new(),
            }
        );
        assert_eq!(host.created, vec!["Practice project"]);
        assert_eq!(host.imported, vec!["a.mp4", "b.mp4", "music.mp3"]);
        assert_eq!(host.committed, vec!["proj-1"]);
        assert_eq!(
            stages,
            vec![
                "Creating your project",
                "Adding a.mp4",
                "Adding b.mp4",
                "Adding music.mp3",
                "Ready",
            ]
        );
        let done: Vec<usize> = progress.iter().map(|event| event.done).collect();
        assert_eq!(done, vec![0, 0, 1, 2, 3]);
        assert!(progress.iter().all(|event| event.total == 3));
        assert_eq!(progress.last().map(PracticeProgress::percent), Some(100));
    }

    #[test]
    fn run_learn_project_keeps_going_when_clips_fail_and_names_them() {
        let mut host = FakeHost::working();
        host.fail_names.push("a.mp4".to_string());
        let files = vec![file("a.mp4"), file("b.mp4"), file("c.mp4")];
        let result = run_learn_project(&mut host, &files, None, &mut |_| {})
            .expect("partial import still succeeds");
        assert_eq!(result.imported, 2);
        assert_eq!(result.failed, vec!["a.mp4"]);
        assert_eq!(host.imported, vec!["a.mp4", "b.mp4", "c.mp4"]);
        assert_eq!(host.committed, vec!["proj-1"]);
    }

    #[test]
    fn run_learn_project_none_imported_fails_without_committing() {
        let mut host = FakeHost::working();
        host.fail_names = vec!["a.mp4".to_string(), "b.mp4".to_string()];
        let files = vec![file("a.mp4"), file("b.mp4")];
        let result = run_learn_project(&mut host, &files, None, &mut |_| {});
        assert_eq!(result, Err(PracticeError::NoneImported));
        assert!(host.committed.is_empty());
        assert_eq!(
            PracticeError::NoneImported.message(),
            "None of those files could be imported. Try a different clip."
        );
    }

    #[test]
    fn run_learn_project_reports_create_failure() {
        let mut host = FakeHost::default();
        let files = vec![file("a.mp4")];
        let result = run_learn_project(&mut host, &files, None, &mut |_| {});
        assert_eq!(result, Err(PracticeError::CreateFailed));
        assert!(host.imported.is_empty());
        assert!(host.committed.is_empty());
    }

    #[test]
    fn own_clip_project_uses_my_first_edit_and_rejects_an_empty_pick() {
        let mut host = FakeHost::working();
        let files = vec![file("mine.mov")];
        let result = start_own_clip_project(&mut host, &files, &mut |_| {})
            .expect("own clip project");
        assert_eq!(result.imported, 1);
        assert_eq!(host.created, vec!["My first edit"]);
        assert_eq!(host.imported, vec!["mine.mov"]);

        let mut host = FakeHost::working();
        let error = start_own_clip_project(&mut host, &[], &mut |_| {});
        assert_eq!(error, Err(PracticeError::EmptyPick));
        assert!(host.created.is_empty());
        assert_eq!(PracticeError::EmptyPick.message(), "Pick a clip to practise with.");
    }

    #[test]
    fn start_practice_project_loads_the_pack_for_the_host() {
        let root = temp_root("start");
        std::fs::write(root.join("a.mp4"), b"a").expect("write a");
        std::fs::write(root.join("music.mp3"), b"m").expect("write music");
        let raw = manifest(&[
            manifest_entry("music", "audio", "music.mp3"),
            manifest_entry("a", "video", "a.mp4"),
        ]);
        std::fs::write(root.join("manifest.json"), &raw).expect("write manifest");
        let mut host = FakeHost::working();
        let mut last = None;
        let result = start_practice_project(&mut host, &root, &mut |event| {
            last = Some(event.clone());
        })
        .expect("practice project");
        assert_eq!(result.imported, 2);
        assert_eq!(host.created, vec!["Practice project"]);
        assert_eq!(host.imported, vec!["a.mp4", "music.mp3"]);
        assert_eq!(last.map(|event| event.stage), Some("Ready".to_string()));

        // Missing pack: unavailable, host untouched.
        let missing = root.join("nope");
        let mut host = FakeHost::working();
        let error = start_practice_project(&mut host, &missing, &mut |_| {});
        assert_eq!(error, Err(PracticeError::Unavailable));
        assert!(host.created.is_empty());
        assert_eq!(
            PracticeError::Unavailable.message(),
            "Practice clips are not available in this build."
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
