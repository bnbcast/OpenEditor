//! Native welcome / project-home screen (T510).
//!
//! Shown at launch, before any project is open. The user picks one of
//! three format cards (Vertical 9:16, Horizontal 16:9, Square 1:1) to
//! create a new project, or opens a recent `.oreel` project from the
//! scan of the projects directory.
//!
//! Updates are reported to the caller as a [`WelcomeAction`] value
//! (returned by [`show_welcome`] / [`show_welcome_panel`]) instead of
//! via callbacks, so the app shell stays in charge of state changes:
//!
//! ```ignore
//! // in `NativeEditorApp::update`:
//! if self.screen == AppScreen::Welcome {
//!     let action = openeditor_native::welcome::show_welcome_panel(ctx, &mut self.welcome);
//!     openeditor_native::welcome::apply_welcome_action(
//!         &mut self.screen, &mut self.project, action,
//!     );
//!     return;
//! }
//! ```
//!
//! `apply_welcome_action` returns `Some(path)` for
//! [`WelcomeAction::OpenProject`]: that path is the loader hook — the
//! app loads the `.oreel` file (e.g. into `model::Project`) and stores
//! the result in its own project state. For
//! [`WelcomeAction::NewProject`] it fills the `project` slot with a
//! [`DefaultProjectState`] (one empty video track + one empty audio
//! track) built from the chosen [`NewProjectSpec`].
//!
//! The templates gallery (T631) sits below the format cards: picking
//! a template emits [`WelcomeAction::UseTemplate`] with the gallery's
//! template id, and `apply_welcome_action` fills the `project` slot
//! with a [`DefaultProjectState`] for the [`NewProjectSpec`] derived
//! from that template (see [`new_project_spec_for_template`]), keeping
//! the id in [`DefaultProjectState::template_id`]. The app shell
//! applies the stored `template_id` via `templates::apply_template`
//! in `new_project_from_welcome` (placeholder clips/media only —
//! real web template content is not instantiated).
//!
//! Recent projects are found by scanning a directory: the directory
//! named by the `OPENREEL_PROJECTS_DIR` environment variable when set,
//! otherwise `<home>/Documents/OpenEditor`, for `*.oreel` files
//! (matched case-insensitively, files only), newest modification
//! first. A missing/unreadable directory scans as empty.
//!
//! Recents management ([`remove_recent_project`] /
//! [`touch_recent_project`]) operates on the in-memory list owned by
//! [`WelcomeState`]: there is no persisted recents store (the
//! settings struct carries no recents field), so removal only hides
//! a row for this session — it never deletes the project file, and
//! a rescan ([`WelcomeState::refresh`]) lists the file again while
//! it remains on disk. Persisting dismissals or ordering across
//! sessions is left to the caller.
//!
//! Recent-project thumbnails (T566) use a sidecar convention: for a
//! project at `<dir>/foo.oreel` the cached thumbnail is
//! `<dir>/foo.oreel.thumb.png` (see [`thumb_cache_path`]). A sidecar
//! counts as fresh only when it exists as a file and its mtime is at
//! least the project's mtime (see [`thumb_cache_status`] /
//! [`thumb_cache_is_fresh`]). This module contains no PNG decoder and
//! never spawns ffmpeg, so decoding is injected by the app shell: the
//! `*_with_thumb_loader` entry points take a
//! [`ThumbTextureLoader`] that receives the sidecar path and returns
//! a texture, and is only called for fresh sidecars; when no loader
//! is injected (or it returns `None`) the row shows a placeholder
//! box instead. The loader is called every frame and must cache its
//! `TextureHandle`s by path itself.
//!
//! This module depends only on `std`, `eframe::egui` (which is
//! present under both the 0.29 and 0.30 scaffold dependency sets),
//! and the sibling [`crate::templates`] gallery, and deliberately
//! avoids version-specific egui APIs.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui;

use crate::templates;

/// Templates gallery types used by the welcome screen's Templates
/// section (also available as `crate::templates::*`).
pub use crate::templates::{TemplateSpec, TemplatesAction, TemplatesState};

/// Environment variable overriding the recent-projects directory.
pub const PROJECTS_DIR_ENV: &str = "OPENREEL_PROJECTS_DIR";

/// Project file extension scanned for in the projects directory.
pub const PROJECT_EXTENSION: &str = "oreel";

/// Suffix appended to a project path to form its thumbnail sidecar:
/// `foo.oreel` -> `foo.oreel.thumb.png`, next to the `.oreel` file.
pub const THUMB_SUFFIX: &str = ".thumb.png";

/// Recommended pixel dimensions of a thumbnail sidecar producer
/// (16:9, matching [`THUMB_SLOT_WIDTH`] x [`THUMB_SLOT_HEIGHT`]).
/// Producers (e.g. an app-shell loader decoding via ffmpeg) should
/// scale sidecars / grabs to this size; the welcome panel stretches
/// whatever texture it is given to the slot, so other aspect ratios
/// still display, just distorted.
pub const THUMB_WIDTH: u32 = 320;

/// Recommended thumbnail height; see [`THUMB_WIDTH`].
pub const THUMB_HEIGHT: u32 = 180;

/// On-screen width of one recent project's thumbnail slot.
pub const THUMB_SLOT_WIDTH: f32 = 96.0;

/// On-screen height of one recent project's thumbnail slot (16:9).
pub const THUMB_SLOT_HEIGHT: f32 = 54.0;

/// Text painted in the thumbnail slot when no fresh texture is
/// available (no loader injected, stale/missing sidecar, or the
/// loader could not decode it).
pub const THUMB_PLACEHOLDER_TEXT: &str = "[thumb]";

/// Text shown instead of the recent-projects list when it is empty.
pub const EMPTY_RECENT_TEXT: &str =
    "No recent projects yet. Create a new project to get started.";

// ---------------------------------------------------------------------
// Screen state
// ---------------------------------------------------------------------

/// Which top-level screen the app is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AppScreen {
    /// The welcome / project-home screen (shown at launch).
    #[default]
    Welcome,
    /// The editor (shown once a project is created or opened).
    Editor,
}

impl AppScreen {
    pub fn is_welcome(self) -> bool {
        matches!(self, Self::Welcome)
    }

    pub fn is_editor(self) -> bool {
        matches!(self, Self::Editor)
    }

    /// Switch to the editor. Returns `true` if the screen changed.
    pub fn enter_editor(&mut self) -> bool {
        let changed = !self.is_editor();
        *self = Self::Editor;
        changed
    }

    /// Apply a [`WelcomeAction`] to the screen: creating or opening a
    /// project enters the editor; `None` leaves the screen unchanged.
    /// Returns `true` if the screen is the editor afterwards because
    /// of this action (i.e. the action was not `None`).
    pub fn apply_action(&mut self, action: &WelcomeAction) -> bool {
        if action.enters_editor() {
            self.enter_editor();
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------
// New-project specification
// ---------------------------------------------------------------------

/// The three quick-start formats offered on the welcome screen.
/// Dimensions/fps mirror the web welcome presets
/// (`SOCIAL_MEDIA_PRESETS` in `packages/core`): 1080x1920, 1920x1080
/// and 1080x1080, all at 30 fps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectFormat {
    /// 9:16 portrait (TikTok, Reels, Shorts).
    Vertical,
    /// 16:9 landscape (YouTube, Vimeo, Web).
    Horizontal,
    /// 1:1 square (Instagram, Facebook).
    Square,
}

impl ProjectFormat {
    /// The three formats, in card order.
    pub const ALL: [Self; 3] = [Self::Vertical, Self::Horizontal, Self::Square];

    /// The [`NewProjectSpec`] for this format.
    pub fn spec(self) -> NewProjectSpec {
        NewProjectSpec::for_format(self)
    }

    /// Card title, e.g. `"Vertical"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Vertical => "Vertical",
            Self::Horizontal => "Horizontal",
            Self::Square => "Square",
        }
    }

    /// Aspect-ratio label, e.g. `"9:16"`.
    pub fn aspect_label(self) -> &'static str {
        match self {
            Self::Vertical => "9:16",
            Self::Horizontal => "16:9",
            Self::Square => "1:1",
        }
    }

    /// One-line suitability hint shown under the dimensions.
    pub fn description(self) -> &'static str {
        match self {
            Self::Vertical => "TikTok, Reels, Shorts",
            Self::Horizontal => "YouTube, Vimeo, Web",
            Self::Square => "Instagram, Facebook",
        }
    }

    /// `"1080 × 1920"`-style dimension label.
    pub fn dimensions_label(self) -> String {
        self.spec().dimensions_label()
    }
}

/// Dimensions of a project created from the welcome screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NewProjectSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl NewProjectSpec {
    /// Frame rate used by all three quick-start formats.
    pub const DEFAULT_FPS: u32 = 30;

    /// 1080x1920 at 30 fps (9:16).
    pub const VERTICAL: Self = Self {
        width: 1080,
        height: 1920,
        fps: Self::DEFAULT_FPS,
    };

    /// 1920x1080 at 30 fps (16:9).
    pub const HORIZONTAL: Self = Self {
        width: 1920,
        height: 1080,
        fps: Self::DEFAULT_FPS,
    };

    /// 1080x1080 at 30 fps (1:1).
    pub const SQUARE: Self = Self {
        width: 1080,
        height: 1080,
        fps: Self::DEFAULT_FPS,
    };

    pub fn vertical() -> Self {
        Self::VERTICAL
    }

    pub fn horizontal() -> Self {
        Self::HORIZONTAL
    }

    pub fn square() -> Self {
        Self::SQUARE
    }

    pub fn for_format(format: ProjectFormat) -> Self {
        match format {
            ProjectFormat::Vertical => Self::VERTICAL,
            ProjectFormat::Horizontal => Self::HORIZONTAL,
            ProjectFormat::Square => Self::SQUARE,
        }
    }

    /// The quick-start format with exactly these dimensions, if any.
    pub fn format(&self) -> Option<ProjectFormat> {
        ProjectFormat::ALL
            .into_iter()
            .find(|format| format.spec() == *self)
    }

    /// Reduced aspect ratio, e.g. `"9:16"` for 1080x1920.
    pub fn aspect_label(&self) -> String {
        let divisor = gcd(self.width, self.height);
        if divisor == 0 {
            return "0:0".to_string();
        }
        format!("{}:{}", self.width / divisor, self.height / divisor)
    }

    /// `"1080 × 1920"`-style dimension label.
    pub fn dimensions_label(&self) -> String {
        format!("{} × {}", self.width, self.height)
    }

    /// The default (empty) project state for this spec: one video
    /// track and one audio track, both without clips.
    pub fn into_default_project(self) -> DefaultProjectState {
        DefaultProjectState::new(self)
    }
}

impl Default for NewProjectSpec {
    /// Horizontal 1920x1080 at 30 fps.
    fn default() -> Self {
        Self::HORIZONTAL
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a
}

// ---------------------------------------------------------------------
// Default project state created from a format card
// ---------------------------------------------------------------------

/// Kind of a track in a [`DefaultProjectState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Video,
    Audio,
}

impl TrackKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
        }
    }
}

/// A clip placeholder on a [`DefaultTrack`]. New projects have none;
/// the type exists so track contents are typed rather than erased.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DefaultClip {
    pub id: String,
}

/// One empty track of a [`DefaultProjectState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTrack {
    pub kind: TrackKind,
    pub name: String,
    pub clips: Vec<DefaultClip>,
}

impl DefaultTrack {
    /// An empty video track named `"Video 1"`.
    pub fn video() -> Self {
        Self {
            kind: TrackKind::Video,
            name: "Video 1".to_string(),
            clips: Vec::new(),
        }
    }

    /// An empty audio track named `"Audio 1"`.
    pub fn audio() -> Self {
        Self {
            kind: TrackKind::Audio,
            name: "Audio 1".to_string(),
            clips: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }
}

/// The project state created when a format card is clicked: the
/// chosen spec plus one empty video track and one empty audio track.
/// The app shell maps this into its full project model as needed.
///
/// When the project came from the templates gallery instead,
/// [`Self::template_id`] holds the chosen template's id, so the app
/// shell can still apply that template's contents (T607); the tracks
/// stay the minimal default pair until then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultProjectState {
    pub spec: NewProjectSpec,
    pub tracks: Vec<DefaultTrack>,
    /// Id of the template this project was created from, or `None`
    /// for a format-card project.
    pub template_id: Option<String>,
}

impl DefaultProjectState {
    /// One empty video track and one empty audio track for `spec`.
    pub fn new(spec: NewProjectSpec) -> Self {
        Self {
            spec,
            tracks: vec![DefaultTrack::video(), DefaultTrack::audio()],
            template_id: None,
        }
    }

    pub fn for_format(format: ProjectFormat) -> Self {
        Self::new(format.spec())
    }

    /// Minimal default project for `template`: the spec derived from
    /// the template (see [`new_project_spec_for_template`]) with the
    /// usual empty video + audio tracks, remembering the template id.
    pub fn for_template(template: &TemplateSpec) -> Self {
        let mut state = Self::new(new_project_spec_for_template(template));
        state.template_id = Some(template.id.to_string());
        state
    }

    /// [`Self::for_template`] for a built-in template id, or `None`
    /// when no built-in template has that id.
    pub fn for_template_id(id: &str) -> Option<Self> {
        templates::template_by_id(id).map(Self::for_template)
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn video_track(&self) -> Option<&DefaultTrack> {
        self.tracks.iter().find(|track| track.kind == TrackKind::Video)
    }

    pub fn audio_track(&self) -> Option<&DefaultTrack> {
        self.tracks.iter().find(|track| track.kind == TrackKind::Audio)
    }
}

impl From<NewProjectSpec> for DefaultProjectState {
    fn from(spec: NewProjectSpec) -> Self {
        Self::new(spec)
    }
}

// ---------------------------------------------------------------------
// What the welcome screen asks the app to do
// ---------------------------------------------------------------------

/// Outcome of interacting with the welcome screen, returned by
/// [`show_welcome`] / [`show_welcome_panel`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WelcomeAction {
    /// A format card was clicked: create a project with this spec.
    NewProject(NewProjectSpec),
    /// A recent project (row button or the Open button) was chosen:
    /// load the `.oreel` file at this path.
    OpenProject(PathBuf),
    /// A template in the gallery was chosen: create a project from
    /// the built-in template with this id (see
    /// [`new_project_spec_for_template_id`]).
    UseTemplate(String),
    /// Nothing was chosen; stay on the welcome screen.
    #[default]
    None,
}

impl WelcomeAction {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Whether this action should move the app to the editor.
    pub fn enters_editor(&self) -> bool {
        !self.is_none()
    }
}

impl From<TemplatesAction> for WelcomeAction {
    /// Map a templates-gallery outcome onto a welcome action:
    /// `UseTemplate(id)` becomes [`WelcomeAction::UseTemplate`] with
    /// an owned copy of the id; `None` stays [`WelcomeAction::None`].
    fn from(action: TemplatesAction) -> Self {
        match action {
            TemplatesAction::UseTemplate(id) => Self::UseTemplate(id.to_string()),
            TemplatesAction::None => Self::None,
        }
    }
}

/// The [`NewProjectSpec`] a project created from `template` starts
/// with. The nine built-ins map by id to their web
/// `BUILTIN_TEMPLATES` settings (`packages/core` template-engine,
/// all 30 fps): YouTube Intro / Lower Third / Photo Slideshow are
/// 1920x1080, Quote Card is 1080x1080, and the rest are 1080x1920.
/// Unknown (future) templates fall back by gallery category:
/// TikTok/Instagram are vertical, everything else horizontal.
pub fn new_project_spec_for_template(template: &TemplateSpec) -> NewProjectSpec {
    match template.id {
        "builtin-quote-card" => NewProjectSpec::SQUARE,
        "builtin-tiktok-promo"
        | "builtin-instagram-reel"
        | "builtin-youtube-shorts"
        | "builtin-product-promo"
        | "builtin-countdown" => NewProjectSpec::VERTICAL,
        "builtin-youtube-intro" | "builtin-lower-third" | "builtin-slideshow" => {
            NewProjectSpec::HORIZONTAL
        }
        _ => match template.category {
            templates::TemplateCategory::TikTok | templates::TemplateCategory::Instagram => {
                NewProjectSpec::VERTICAL
            }
            templates::TemplateCategory::YouTube
            | templates::TemplateCategory::General
            | templates::TemplateCategory::All => NewProjectSpec::HORIZONTAL,
        },
    }
}

/// The [`NewProjectSpec`] for the built-in template with `id` (see
/// [`new_project_spec_for_template`]), or `None` for an unknown id.
pub fn new_project_spec_for_template_id(id: &str) -> Option<NewProjectSpec> {
    templates::template_by_id(id).map(new_project_spec_for_template)
}

/// Apply a [`WelcomeAction`] to the app's screen/project slots.
///
/// * `NewProject(spec)` fills `project` with
///   `DefaultProjectState::new(spec)` and switches to the editor.
/// * `OpenProject(path)` switches to the editor and returns
///   `Some(path)` — the loader hook for the app shell, which loads
///   the file into its own project model. `project` is left
///   untouched.
/// * `UseTemplate(id)` fills `project` with
///   `DefaultProjectState::for_template_id(&id)` (the spec derived
///   from that template, default tracks, id remembered) and switches
///   to the editor. An unknown id changes nothing — no project is
///   created and the screen stays put: the gallery only emits
///   built-in ids, so this only fires for hand-built actions.
/// * `None` changes nothing and returns `None`.
pub fn apply_welcome_action(
    screen: &mut AppScreen,
    project: &mut Option<DefaultProjectState>,
    action: WelcomeAction,
) -> Option<PathBuf> {
    match action {
        WelcomeAction::NewProject(spec) => {
            *project = Some(DefaultProjectState::new(spec));
            *screen = AppScreen::Editor;
            None
        }
        WelcomeAction::OpenProject(path) => {
            *screen = AppScreen::Editor;
            Some(path)
        }
        WelcomeAction::UseTemplate(id) => {
            if let Some(state) = DefaultProjectState::for_template_id(&id) {
                *project = Some(state);
                *screen = AppScreen::Editor;
            }
            None
        }
        WelcomeAction::None => None,
    }
}

// ---------------------------------------------------------------------
// Recent projects
// ---------------------------------------------------------------------

/// One `.oreel` file found in the projects directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    /// File name only, e.g. `"my-film.oreel"`.
    pub name: String,
    /// Full path, handed to [`WelcomeAction::OpenProject`].
    pub path: PathBuf,
    /// Last-modified time, when the filesystem reports one.
    pub modified: Option<SystemTime>,
}

impl RecentProject {
    /// Modification time used for sorting (`UNIX_EPOCH` when unknown,
    /// so undated projects sort last in newest-first order).
    pub fn modified_or_epoch(&self) -> SystemTime {
        self.modified.unwrap_or(UNIX_EPOCH)
    }

    /// `"2024-01-01 00:00:00"` (UTC) or `"unknown"` when unreported.
    pub fn modified_label(&self) -> String {
        match self.modified {
            Some(time) => format_mtime(time),
            None => "unknown".to_string(),
        }
    }

    /// Thumbnail sidecar path for this project; see
    /// [`thumb_cache_path`].
    pub fn thumb_path(&self) -> PathBuf {
        thumb_cache_path(&self.path)
    }

    /// Freshness of this project's thumbnail sidecar, comparing the
    /// sidecar's current mtime against the mtime recorded at scan
    /// time ([`Self::modified`]); see [`thumb_cache_status`].
    pub fn thumb_cache_status(&self) -> ThumbCacheStatus {
        let thumb_path = self.thumb_path();
        if !is_existing_file(&thumb_path) {
            return ThumbCacheStatus::Missing;
        }
        match existing_file_mtime(&thumb_path) {
            None => ThumbCacheStatus::Unknown,
            Some(thumb_modified) => {
                thumb_cache_status_for_mtimes(self.modified, Some(thumb_modified))
            }
        }
    }

    /// Whether a fresh thumbnail sidecar exists for this project
    /// (only then may a [`ThumbTextureLoader`] be called for it).
    pub fn has_fresh_thumb(&self) -> bool {
        self.thumb_cache_status().is_fresh()
    }
}

/// Sort newest-first; equal times fall back to name, then path, so
/// the order is deterministic.
pub fn sort_recent_projects(projects: &mut [RecentProject]) {
    projects.sort_by(|a, b| {
        b.modified_or_epoch()
            .cmp(&a.modified_or_epoch())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// Scan `dir` for `*.oreel` files (case-insensitive, files only),
/// newest first. A missing or unreadable directory yields an empty
/// list rather than an error.
pub fn scan_recent_projects_in_dir(dir: &Path) -> Vec<RecentProject> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };

    let mut projects = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_project_file = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION));
        if !is_project_file {
            continue;
        }
        // Files only: a directory named `x.oreel` is not a project.
        let is_file = entry
            .file_type()
            .map(|file_type| file_type.is_file())
            .unwrap_or(false);
        if !is_file {
            continue;
        }
        projects.push(RecentProject {
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path,
            modified: entry.metadata().and_then(|m| m.modified()).ok(),
        });
    }

    sort_recent_projects(&mut projects);
    projects
}

/// Remove every entry in `list` whose path equals `path`, returning
/// `true` when at least one entry was removed; an empty or
/// non-matching list returns `false` and is left unchanged.
///
/// Matching is plain [`Path`] equality: no canonicalisation and no
/// case-folding are applied, so pass the path exactly as scanned
/// (e.g. [`RecentProject::path`]) rather than a differently-spelled
/// equivalent (relative vs. absolute, `.`/`..` segments, differing
/// case). All matches are removed (not just the first), so a path
/// with duplicate entries — which a scan never produces — is
/// dismissed completely.
///
/// This only edits the in-memory list: the project file is never
/// deleted, and rescanning the projects directory will list it
/// again while it exists on disk (see the module docs). Persisting
/// the dismissal, if wanted across sessions, is the caller's job.
/// Use [`WelcomeState::remove_recent_project`] when the list lives
/// in a [`WelcomeState`] and the row selection must be kept in
/// bounds.
pub fn remove_recent_project(list: &mut Vec<RecentProject>, path: &Path) -> bool {
    let before = list.len();
    list.retain(|project| project.path.as_path() != path);
    list.len() != before
}

/// Move `entry` to the front of `list` (the most-recent position),
/// dropping any existing entries with the same path first, so the
/// touched entry appears exactly once — the copy passed in wins,
/// e.g. with fresher metadata. The relative order of the other
/// entries is preserved; touching into an empty list, or with a
/// path not yet listed, simply inserts at the front. Matching is
/// by plain [`Path`] equality, as in [`remove_recent_project`].
///
/// Like removal, this only reorders the in-memory list; persisting
/// the new order (e.g. after a project was opened successfully) is
/// the caller's job. The welcome UI itself does not call this:
/// opening a project is handed back to the app shell as
/// [`WelcomeAction::OpenProject`], which owns the load lifecycle.
/// Use [`WelcomeState::touch_recent_project`] when the list lives
/// in a [`WelcomeState`] and the row selection must follow.
pub fn touch_recent_project(list: &mut Vec<RecentProject>, entry: RecentProject) {
    list.retain(|project| project.path != entry.path);
    list.insert(0, entry);
}

/// The projects directory: `$OPENREEL_PROJECTS_DIR` when set and
/// non-blank, otherwise `<home>/Documents/OpenEditor`.
pub fn default_projects_dir() -> PathBuf {
    let env_value = std::env::var(PROJECTS_DIR_ENV).ok();
    resolve_projects_dir(env_value.as_deref(), home_dir_path().as_deref())
}

/// Pure core of [`default_projects_dir`], for testing and for callers
/// that resolve the environment themselves. Falls back to a relative
/// `Documents/OpenEditor` when no home directory is known.
pub fn resolve_projects_dir(env_override: Option<&str>, home: Option<&Path>) -> PathBuf {
    if let Some(value) = env_override {
        let value = value.trim();
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    match home {
        Some(home) => home.join("Documents").join("OpenEditor"),
        None => PathBuf::from("Documents").join("OpenEditor"),
    }
}

fn home_dir_path() -> Option<PathBuf> {
    // USERPROFILE is the Windows home variable; HOME covers Unix.
    for variable in ["USERPROFILE", "HOME"] {
        if let Ok(value) = std::env::var(variable) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------
// Recent-project thumbnails (T566)
// ---------------------------------------------------------------------

/// Freshness of a project's thumbnail sidecar (see
/// [`thumb_cache_path`]) relative to the project file itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThumbCacheStatus {
    /// A sidecar file exists and is at least as new as the project.
    Fresh,
    /// A sidecar file exists but is older than the project (the
    /// project was saved after the thumbnail was generated).
    Stale,
    /// No usable sidecar file (absent, or the sidecar path is not a
    /// regular file).
    Missing,
    /// A sidecar file exists but freshness cannot be proven: a
    /// modification time is unavailable for the sidecar or for the
    /// project.
    Unknown,
}

impl ThumbCacheStatus {
    pub fn is_fresh(self) -> bool {
        matches!(self, Self::Fresh)
    }

    pub fn is_stale(self) -> bool {
        matches!(self, Self::Stale)
    }

    pub fn is_missing(self) -> bool {
        matches!(self, Self::Missing)
    }

    /// Whether a sidecar file exists at all (`Fresh`, `Stale` or
    /// `Unknown` — as opposed to [`Self::Missing`]).
    pub fn has_sidecar(self) -> bool {
        !self.is_missing()
    }
}

/// Thumbnail sidecar path for `project_path`: the full project path
/// with [`THUMB_SUFFIX`] appended, e.g.
/// `foo.oreel` -> `foo.oreel.thumb.png` in the same directory.
/// Appending to the whole file name (rather than replacing the
/// extension) keeps the mapping collision-free and reversible
/// (see [`project_path_from_thumb_cache_path`]) for any project
/// file name, with or without an extension.
pub fn thumb_cache_path(project_path: &Path) -> PathBuf {
    let mut path = project_path.as_os_str().to_os_string();
    path.push(THUMB_SUFFIX);
    PathBuf::from(path)
}

/// Inverse of [`thumb_cache_path`]: the project path for a sidecar
/// path, or `None` when the file name does not end with
/// [`THUMB_SUFFIX`] (or is exactly that suffix, or is not valid
/// UTF-8).
pub fn project_path_from_thumb_cache_path(thumb_path: &Path) -> Option<PathBuf> {
    let file_name = thumb_path.file_name()?.to_str()?;
    let stem = file_name.strip_suffix(THUMB_SUFFIX)?;
    if stem.is_empty() {
        return None;
    }
    Some(thumb_path.with_file_name(stem))
}

/// Pure core of the freshness check, over modification times:
/// a missing sidecar time is [`ThumbCacheStatus::Missing`]; an
/// unreported project time with a sidecar present is
/// [`ThumbCacheStatus::Unknown`] (freshness cannot be proven);
/// otherwise the sidecar is [`ThumbCacheStatus::Fresh`] when its
/// time is greater than or equal to the project's (equal times
/// count as fresh, which also covers coarse filesystem timestamp
/// granularity), and [`ThumbCacheStatus::Stale`] when older.
pub fn thumb_cache_status_for_mtimes(
    project_modified: Option<SystemTime>,
    thumb_modified: Option<SystemTime>,
) -> ThumbCacheStatus {
    let thumb_modified = match thumb_modified {
        Some(time) => time,
        None => return ThumbCacheStatus::Missing,
    };
    match project_modified {
        None => ThumbCacheStatus::Unknown,
        Some(project_modified) if thumb_modified >= project_modified => ThumbCacheStatus::Fresh,
        Some(_) => ThumbCacheStatus::Stale,
    }
}

/// Whether `path` exists as a regular file.
fn is_existing_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// Modification time of `path` when it is an existing regular file
/// reporting one.
fn existing_file_mtime(path: &Path) -> Option<SystemTime> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata.modified().ok(),
        _ => None,
    }
}

/// Freshness of `project_path`'s thumbnail sidecar, from the files
/// on disk now; see [`thumb_cache_status_for_mtimes`] for the
/// comparison rules. A sidecar path that is missing or not a
/// regular file is [`ThumbCacheStatus::Missing`].
pub fn thumb_cache_status(project_path: &Path) -> ThumbCacheStatus {
    let thumb_path = thumb_cache_path(project_path);
    if !is_existing_file(&thumb_path) {
        return ThumbCacheStatus::Missing;
    }
    match existing_file_mtime(&thumb_path) {
        None => ThumbCacheStatus::Unknown,
        Some(thumb_modified) => thumb_cache_status_for_mtimes(
            existing_file_mtime(project_path),
            Some(thumb_modified),
        ),
    }
}

/// Whether `project_path` has a fresh thumbnail sidecar; see
/// [`thumb_cache_status`]. Only fresh sidecars may be decoded /
/// shown — anything else renders the placeholder box.
pub fn thumb_cache_is_fresh(project_path: &Path) -> bool {
    thumb_cache_status(project_path).is_fresh()
}

/// Loader injected by the app shell to turn a fresh thumbnail
/// sidecar into a texture. It receives the *sidecar* path (see
/// [`thumb_cache_path`]), not the project path, and returns `None`
/// when the sidecar cannot be decoded (the panel then shows the
/// placeholder box).
///
/// This crate has no PNG decoder dependency, so a typical loader
/// decodes via the preview module's ffmpeg grab at `t = 0` (scaled
/// to [`THUMB_WIDTH`] x [`THUMB_HEIGHT`]) and uploads with
/// `Context::load_texture`. The loader is called once per fresh
/// recent project *per frame*, so it must cache `TextureHandle`s
/// by sidecar path and return a clone of the cached handle rather
/// than re-decoding or re-uploading each call.
pub type ThumbTextureLoader<'a> =
    dyn FnMut(&egui::Context, &Path) -> Option<egui::TextureHandle> + 'a;

/// Ask `loader` for `project_path`'s thumbnail texture, gated on
/// freshness: the loader is only called (with the sidecar path)
/// when [`thumb_cache_is_fresh`] holds, and `None` is returned
/// without calling it for missing/stale/unknown sidecars.
pub fn load_thumb_texture(
    loader: &mut ThumbTextureLoader<'_>,
    ctx: &egui::Context,
    project_path: &Path,
) -> Option<egui::TextureHandle> {
    if !thumb_cache_is_fresh(project_path) {
        return None;
    }
    loader(ctx, &thumb_cache_path(project_path))
}

/// Format a [`SystemTime`] as `"1970-01-01 00:00:00"` (UTC), without
/// a date/time crate. Times before the epoch are handled too.
pub fn format_mtime(time: SystemTime) -> String {
    let seconds: i128 = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i128,
        Err(error) => -(error.duration().as_secs() as i128),
    };
    format_unix_seconds(seconds)
}

fn format_unix_seconds(seconds: i128) -> String {
    let days = seconds.div_euclid(86_400);
    let time_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        time_of_day / 3_600,
        (time_of_day % 3_600) / 60,
        time_of_day % 60,
    )
}

/// Days since 1970-01-01 -> `(year, month, day)`, proleptic Gregorian
/// (Howard Hinnant's `civil_from_days` algorithm).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097); // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153; // [0, 11]
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

// ---------------------------------------------------------------------
// Welcome screen state and UI
// ---------------------------------------------------------------------

/// State owned by the welcome screen: the scanned recent projects,
/// the directory they were scanned from, the selected row, and the
/// templates gallery's filter pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeState {
    /// Recent projects, newest first (see [`scan_recent_projects_in_dir`]).
    pub recent: Vec<RecentProject>,
    /// Directory `recent` was scanned from; [`Self::refresh`] rescans it.
    pub projects_dir: PathBuf,
    /// Index into `recent` of the highlighted row, if any.
    pub selected: Option<usize>,
    /// Templates gallery state (the active category pill).
    pub templates_state: TemplatesState,
}

impl WelcomeState {
    /// Scan [`default_projects_dir`] for recent projects.
    pub fn new() -> Self {
        Self::with_dir(default_projects_dir())
    }

    /// Scan `dir` for recent projects (used by tests and embedders
    /// that manage the directory themselves).
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        let projects_dir = dir.into();
        let recent = scan_recent_projects_in_dir(&projects_dir);
        let selected = if recent.is_empty() { None } else { Some(0) };
        Self {
            recent,
            projects_dir,
            selected,
            templates_state: TemplatesState::new(),
        }
    }

    /// Rescan [`Self::projects_dir`], keeping the selection in bounds.
    pub fn refresh(&mut self) {
        self.recent = scan_recent_projects_in_dir(&self.projects_dir);
        self.selected = match (self.selected, self.recent.len()) {
            (_, 0) => None,
            (Some(index), len) => Some(index.min(len - 1)),
            (None, _) => Some(0),
        };
    }

    pub fn selected_project(&self) -> Option<&RecentProject> {
        self.selected.and_then(|index| self.recent.get(index))
    }

    /// Select row `index`. Returns `false` (and changes nothing) when
    /// the index is out of bounds.
    pub fn select(&mut self, index: usize) -> bool {
        if index < self.recent.len() {
            self.selected = Some(index);
            true
        } else {
            false
        }
    }

    /// Remove the recent project(s) at `path` from [`Self::recent`]
    /// (see [`remove_recent_project`] for the matching rules and
    /// session-only semantics), keeping [`Self::selected`] pointing
    /// at the same project when it survives — following it to its
    /// shifted index — and clamping to a remaining row (or `None`
    /// when the list becomes empty) when the selected project
    /// itself was removed. Returns `true` when anything was removed.
    pub fn remove_recent_project(&mut self, path: &Path) -> bool {
        let selected_path = self.selected_project().map(|project| project.path.clone());
        let selected_index = self.selected;
        if !remove_recent_project(&mut self.recent, path) {
            return false;
        }
        let followed = selected_path.and_then(|path| {
            self.recent.iter().position(|project| project.path == path)
        });
        self.selected = match (followed, self.recent.len(), selected_index) {
            (Some(index), _, _) => Some(index),
            (_, 0, _) => None,
            // Selected project was removed: clamp onto the row that
            // took its place, or the last row. (`len > 0` here: the
            // empty case matched the arm above.)
            (None, len, Some(index)) => Some(index.min(len - 1)),
            (None, _, None) => None,
        };
        true
    }

    /// Move `entry` to the front of [`Self::recent`] (see
    /// [`touch_recent_project`] for the dedupe rules), following the
    /// selection to its project's new index. A missing selection
    /// stays missing; select row 0 explicitly if wanted.
    pub fn touch_recent_project(&mut self, entry: RecentProject) {
        let selected_path = self.selected_project().map(|project| project.path.clone());
        touch_recent_project(&mut self.recent, entry);
        self.selected = selected_path
            .and_then(|path| self.recent.iter().position(|project| project.path == path));
    }
}

impl Default for WelcomeState {
    fn default() -> Self {
        Self::new()
    }
}

/// Paint one recent project's thumbnail slot: the texture filling
/// a [`THUMB_SLOT_WIDTH`] x [`THUMB_SLOT_HEIGHT`] box when `texture`
/// is `Some`, otherwise a placeholder box labelled
/// [`THUMB_PLACEHOLDER_TEXT`]. Purely presentational — freshness
/// gating lives in [`load_thumb_texture`].
fn show_thumb_slot(ui: &mut egui::Ui, texture: Option<&egui::TextureHandle>) {
    let (rect, _response) = ui.allocate_exact_size(
        egui::vec2(THUMB_SLOT_WIDTH, THUMB_SLOT_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(36));
    match texture {
        Some(texture) => {
            painter.image(
                texture.id(),
                rect,
                // Full-texture UV rect (0..=1); Pos2 has no ONE const in 0.29.
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        None => {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                THUMB_PLACEHOLDER_TEXT,
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(160),
            );
        }
    }
}

/// Render the welcome screen into `ui` and return the user's choice
/// ([`WelcomeAction::None`] when nothing was clicked). State changes
/// discovered while rendering (row selection, refresh) are applied
/// to `state` directly; project creation/opening is *not* applied —
/// that is the caller's job via [`apply_welcome_action`].
///
/// Recent-project rows show a placeholder thumbnail box: no texture
/// loader is injected here, so no sidecar is ever decoded. Use
/// [`show_welcome_with_thumb_loader`] to show real thumbnails.
pub fn show_welcome(ui: &mut egui::Ui, state: &mut WelcomeState) -> WelcomeAction {
    show_welcome_with_thumb_loader(
        ui,
        state,
        &mut |_: &egui::Context, _: &Path| -> Option<egui::TextureHandle> { None },
    )
}

/// [`show_welcome`] with an injected thumbnail loader: each recent
/// row shows the texture returned by `load_thumb` for that project
/// (via [`load_thumb_texture`], so the loader is only called for
/// fresh sidecars, with the sidecar path), or the placeholder box
/// when it returns `None`. The loader is called once per recent
/// project per frame and must cache textures by path itself (see
/// [`ThumbTextureLoader`]). Below the format cards, the templates
/// gallery ([`templates::show_templates_gallery`], driven by
/// [`WelcomeState::templates_state`]) returns
/// [`WelcomeAction::UseTemplate`] when a template is picked. Each
/// recent row also has a small Remove button: clicking it removes
/// that row from `state.recent` for this session (via
/// [`WelcomeState::remove_recent_project`], applied after the
/// layout closure like the other deferred state changes); the
/// project file itself is not deleted.
pub fn show_welcome_with_thumb_loader(
    ui: &mut egui::Ui,
    state: &mut WelcomeState,
    load_thumb: &mut ThumbTextureLoader<'_>,
) -> WelcomeAction {
    // Resolve textures before entering the layout closure, so the
    // loader is called from plain code (freshness-gated, in row
    // order) and the closure only paints what it is handed.
    let ctx = ui.ctx().clone();
    let mut thumb_textures: Vec<Option<egui::TextureHandle>> =
        Vec::with_capacity(state.recent.len());
    for project in &state.recent {
        thumb_textures.push(load_thumb_texture(&mut *load_thumb, &ctx, &project.path));
    }

    // The gallery takes `&mut TemplatesState`; it is `Copy`, so run
    // it on a copy inside the layout closure (which also reads
    // `state` for the recent rows) and write the updated pill filter
    // back afterwards, like the deferred refresh/selection below.
    let mut templates_state = state.templates_state;

    let mut action = WelcomeAction::None;
    let mut clicked_row: Option<usize> = None;
    let mut open_path: Option<PathBuf> = None;
    let mut refresh_requested = false;
    let mut remove_path: Option<PathBuf> = None;

    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        ui.heading(
            egui::RichText::new("OpenEditor")
                .size(36.0)
                .strong(),
        );
        ui.label("Create a new project, start from a template, or open a recent one.");
        ui.add_space(16.0);

        ui.label(egui::RichText::new("New project").size(18.0).strong());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for format in ProjectFormat::ALL {
                let spec = format.spec();
                let card_text = format!(
                    "{}\n{}\n{} · {} fps\n{}",
                    format.label(),
                    format.aspect_label(),
                    format.dimensions_label(),
                    spec.fps,
                    format.description(),
                );
                let card = egui::Button::new(egui::RichText::new(card_text))
                    .min_size(egui::vec2(190.0, 140.0));
                if ui.add(card).clicked() {
                    action = WelcomeAction::NewProject(spec);
                }
            }
        });

        // Templates gallery (T631), below the format cards. It
        // renders its own heading/pills/grid; a picked template maps
        // to `WelcomeAction::UseTemplate` (see the `From` impl).
        ui.add_space(24.0);
        let templates_action = templates::show_templates_gallery(ui, &mut templates_state);
        let mapped_action = WelcomeAction::from(templates_action);
        if !mapped_action.is_none() {
            action = mapped_action;
        }

        ui.add_space(24.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Recent projects").size(18.0).strong());
            if ui.button("Refresh").clicked() {
                refresh_requested = true;
            }
        });
        ui.add_space(8.0);

        if state.recent.is_empty() {
            ui.label(EMPTY_RECENT_TEXT);
        } else {
            let selected_index = state.selected;
            for (index, project) in state.recent.iter().enumerate() {
                ui.horizontal(|ui| {
                    let texture = thumb_textures
                        .get(index)
                        .and_then(|texture| texture.as_ref());
                    show_thumb_slot(ui, texture);
                    if ui
                        .selectable_label(selected_index == Some(index), project.name.as_str())
                        .clicked()
                    {
                        clicked_row = Some(index);
                    }
                    ui.label(format!("Modified {}", project.modified_label()));
                    if ui.button("Open").clicked() {
                        open_path = Some(project.path.clone());
                    }
                    if ui
                        .button("Remove")
                        .on_hover_text(
                            "Remove from the recent list (does not delete the file)",
                        )
                        .clicked()
                    {
                        remove_path = Some(project.path.clone());
                    }
                });
            }
        }

        ui.add_space(16.0);
        let can_open = state.selected_project().is_some();
        if ui
            .add_enabled(can_open, egui::Button::new("Open"))
            .clicked()
        {
            if let Some(project) = state.selected_project() {
                open_path = Some(project.path.clone());
            }
        }
    });

    // Persist the gallery's pill selection (see the copy note above).
    state.templates_state = templates_state;

    if refresh_requested {
        state.refresh();
    }
    // Removal is path-based (not index-based), so it stays correct
    // even when a refresh above rebuilt the list in the same frame.
    if let Some(path) = &remove_path {
        state.remove_recent_project(path);
    }
    if let Some(index) = clicked_row {
        state.select(index);
    }
    if let Some(path) = open_path {
        action = WelcomeAction::OpenProject(path);
    }
    action
}

/// Render the welcome screen as a full-window central panel and
/// return the user's choice. Thin wrapper around [`show_welcome`]
/// for apps whose `update` is a simple screen match. Recent rows
/// show placeholder thumbnail boxes (no loader injected); see
/// [`show_welcome_panel_with_thumb_loader`] for real thumbnails.
pub fn show_welcome_panel(ctx: &egui::Context, state: &mut WelcomeState) -> WelcomeAction {
    show_welcome_panel_with_thumb_loader(
        ctx,
        state,
        &mut |_: &egui::Context, _: &Path| -> Option<egui::TextureHandle> { None },
    )
}

/// [`show_welcome_panel`] with an injected thumbnail loader; see
/// [`show_welcome_with_thumb_loader`].
pub fn show_welcome_panel_with_thumb_loader(
    ctx: &egui::Context,
    state: &mut WelcomeState,
    load_thumb: &mut ThumbTextureLoader<'_>,
) -> WelcomeAction {
    let mut action = WelcomeAction::None;
    egui::CentralPanel::default().show(ctx, |ui| {
        action = show_welcome_with_thumb_loader(ui, state, &mut *load_thumb);
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn recent(name: &str, modified: Option<SystemTime>) -> RecentProject {
        RecentProject {
            name: name.to_string(),
            path: PathBuf::from(name),
            modified,
        }
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// Unique empty directory under the OS temp dir for one test.
    fn temp_fixture_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "openeditor-welcome-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp fixture dir");
        dir
    }

    // -- specs -------------------------------------------------------

    #[test]
    fn spec_dimensions_and_fps_for_each_format() {
        let vertical = NewProjectSpec::vertical();
        assert_eq!(
            (vertical.width, vertical.height, vertical.fps),
            (1080, 1920, 30)
        );
        assert_eq!(vertical.aspect_label(), "9:16");
        assert_eq!(vertical.dimensions_label(), "1080 × 1920");
        assert_eq!(vertical.format(), Some(ProjectFormat::Vertical));

        let horizontal = NewProjectSpec::horizontal();
        assert_eq!(
            (horizontal.width, horizontal.height, horizontal.fps),
            (1920, 1080, 30)
        );
        assert_eq!(horizontal.aspect_label(), "16:9");
        assert_eq!(horizontal.format(), Some(ProjectFormat::Horizontal));

        let square = NewProjectSpec::square();
        assert_eq!((square.width, square.height, square.fps), (1080, 1080, 30));
        assert_eq!(square.aspect_label(), "1:1");
        assert_eq!(square.format(), Some(ProjectFormat::Square));

        // Constants, constructors and for_format agree; cards cover
        // exactly the three formats in display order.
        assert_eq!(NewProjectSpec::VERTICAL, vertical);
        assert_eq!(NewProjectSpec::for_format(ProjectFormat::Square), square);
        assert_eq!(
            ProjectFormat::ALL,
            [
                ProjectFormat::Vertical,
                ProjectFormat::Horizontal,
                ProjectFormat::Square
            ]
        );
        for format in ProjectFormat::ALL {
            assert_eq!(format.spec().fps, NewProjectSpec::DEFAULT_FPS);
            assert_eq!(format.spec().aspect_label(), format.aspect_label());
            assert_eq!(format.spec().format(), Some(format));
        }
        assert_eq!(ProjectFormat::Vertical.label(), "Vertical");
        assert_eq!(ProjectFormat::Horizontal.aspect_label(), "16:9");

        // Default spec is horizontal; arbitrary sizes reduce by gcd.
        assert_eq!(NewProjectSpec::default(), horizontal);
        let custom = NewProjectSpec {
            width: 1280,
            height: 720,
            fps: 24,
        };
        assert_eq!(custom.aspect_label(), "16:9");
        assert_eq!(custom.format(), None);
    }

    #[test]
    fn default_project_has_one_empty_video_and_one_empty_audio_track() {
        let state = DefaultProjectState::new(NewProjectSpec::vertical());

        assert_eq!(state.spec, NewProjectSpec::vertical());
        assert_eq!(state.track_count(), 2);
        assert_eq!(state.tracks.len(), 2);

        let video = state.video_track().expect("video track");
        assert_eq!(video.kind, TrackKind::Video);
        assert!(video.is_empty());
        assert!(video.clips.is_empty());

        let audio = state.audio_track().expect("audio track");
        assert_eq!(audio.kind, TrackKind::Audio);
        assert!(audio.is_empty());
        assert!(audio.clips.is_empty());

        // Video first, audio second, via every constructor path.
        assert_eq!(state.tracks[0].kind, TrackKind::Video);
        assert_eq!(state.tracks[1].kind, TrackKind::Audio);
        assert_eq!(
            DefaultProjectState::from(NewProjectSpec::square()),
            DefaultProjectState::new(NewProjectSpec::square())
        );
        assert_eq!(
            NewProjectSpec::horizontal().into_default_project(),
            DefaultProjectState::for_format(ProjectFormat::Horizontal)
        );
    }

    // -- recent-projects scan ----------------------------------------

    #[test]
    fn scan_recent_projects_in_temp_dir_filters_and_collects() {
        let dir = temp_fixture_dir("scan");
        for name in ["b.oreel", "a.oreel", "C.OREEL", "notes.txt", "x.oreel.txt"] {
            std::fs::write(dir.join(name), b"{}").expect("write fixture file");
        }
        // A directory whose name ends in .oreel must not be listed.
        std::fs::create_dir(dir.join("folder.oreel")).expect("write fixture dir");

        let projects = scan_recent_projects_in_dir(&dir);
        let mut names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["C.OREEL", "a.oreel", "b.oreel"]);

        for project in &projects {
            assert_eq!(project.path.parent(), Some(dir.as_path()));
            assert!(
                project.modified.is_some(),
                "fixture files should report an mtime"
            );
            assert!(
                project
                    .path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(PROJECT_EXTENSION))
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_of_empty_and_missing_dirs_is_empty() {
        let dir = temp_fixture_dir("empty");
        assert!(scan_recent_projects_in_dir(&dir).is_empty());
        assert!(scan_recent_projects_in_dir(&dir.join("does-not-exist")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sort_recent_projects_is_newest_first_with_name_tiebreak() {
        let mut projects = vec![
            recent("b.oreel", Some(at(10))),
            recent("z.oreel", None),
            recent("c.oreel", Some(at(30))),
            recent("a.oreel", Some(at(30))),
        ];
        sort_recent_projects(&mut projects);
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        // a/c tie at t=30 -> name order; undated sorts last (epoch).
        assert_eq!(names, ["a.oreel", "c.oreel", "b.oreel", "z.oreel"]);
        assert_eq!(projects[3].modified_label(), "unknown");
    }

    // -- recent-project management (T725) ------------------------------

    #[test]
    fn remove_recent_project_hit_miss_duplicates_and_empty() {
        let mut list = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];

        // Hit: the matching entry is gone, the rest keep their order.
        assert!(remove_recent_project(&mut list, Path::new("b.oreel")));
        assert_eq!(
            list,
            vec![recent("a.oreel", Some(at(30))), recent("c.oreel", Some(at(10)))]
        );

        // Miss: unknown path removes nothing.
        assert!(!remove_recent_project(&mut list, Path::new("nope.oreel")));
        assert_eq!(list.len(), 2);

        // Every duplicate of the path is removed, not just the first.
        list.push(recent("a.oreel", None));
        assert!(remove_recent_project(&mut list, Path::new("a.oreel")));
        assert_eq!(list, vec![recent("c.oreel", Some(at(10)))]);

        // Empty list: a miss that stays empty.
        let mut empty: Vec<RecentProject> = Vec::new();
        assert!(!remove_recent_project(&mut empty, Path::new("a.oreel")));
        assert!(empty.is_empty());
    }

    #[test]
    fn touch_recent_project_moves_to_front_dedupes_and_inserts() {
        let mut list = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];

        // Existing entry: moved to the front, others keep their order.
        touch_recent_project(&mut list, recent("c.oreel", Some(at(40))));
        let names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["c.oreel", "a.oreel", "b.oreel"]);
        assert_eq!(list.len(), 3);

        // Dedupe by path: a stale duplicate is dropped and the
        // touched copy (with its fresher metadata) is the survivor.
        list.push(recent("a.oreel", Some(at(5))));
        touch_recent_project(&mut list, recent("a.oreel", Some(at(50))));
        assert_eq!(
            list.iter().filter(|p| p.path == Path::new("a.oreel")).count(),
            1
        );
        assert_eq!(list[0], recent("a.oreel", Some(at(50))));

        // A path not yet listed inserts at the front; an empty list
        // becomes a singleton.
        touch_recent_project(&mut list, recent("d.oreel", None));
        assert_eq!(list[0].name, "d.oreel");
        let mut empty: Vec<RecentProject> = Vec::new();
        touch_recent_project(&mut empty, recent("x.oreel", None));
        assert_eq!(empty, vec![recent("x.oreel", None)]);
    }

    #[test]
    fn welcome_state_remove_and_touch_keep_selection_on_the_project() {
        let dir = temp_fixture_dir("manage-state");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];

        // Removing a row before the selection shifts the selection
        // along with its project; a miss changes neither.
        state.selected = Some(2);
        assert!(state.remove_recent_project(Path::new("a.oreel")));
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("c.oreel")
        );
        assert!(!state.remove_recent_project(Path::new("a.oreel")));
        assert_eq!(state.selected, Some(1));

        // Removing the selected project clamps onto a remaining row.
        assert!(state.remove_recent_project(Path::new("c.oreel")));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("b.oreel")
        );

        // Touching the selected project moves both it and the
        // selection to the front.
        state.touch_recent_project(recent("b.oreel", Some(at(99))));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.recent[0].modified, Some(at(99)));

        // Removing the final entry clears the selection.
        assert!(state.remove_recent_project(Path::new("b.oreel")));
        assert_eq!(state.selected, None);
        assert!(state.recent.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_projects_dir_env_wins_then_documents_fallback() {
        let home = PathBuf::from("home");
        assert_eq!(
            resolve_projects_dir(Some("  /somewhere/projects  "), Some(&home)),
            PathBuf::from("/somewhere/projects")
        );
        assert_eq!(
            resolve_projects_dir(Some("   "), Some(&home)),
            home.join("Documents").join("OpenEditor")
        );
        assert_eq!(
            resolve_projects_dir(None, Some(&home)),
            home.join("Documents").join("OpenEditor")
        );
        assert_eq!(
            resolve_projects_dir(None, None),
            PathBuf::from("Documents").join("OpenEditor")
        );
    }

    #[test]
    fn welcome_state_scans_selects_and_refreshes() {
        let dir = temp_fixture_dir("state");
        std::fs::write(dir.join("one.oreel"), b"{}").expect("write fixture file");

        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(state.projects_dir, dir);
        assert_eq!(state.recent.len(), 1);
        assert_eq!(state.selected, Some(0));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("one.oreel")
        );
        assert!(!state.select(99));
        assert_eq!(state.selected, Some(0));

        std::fs::write(dir.join("two.oreel"), b"{}").expect("write fixture file");
        state.refresh();
        assert_eq!(state.recent.len(), 2);
        assert!(state.selected.is_some_and(|i| i < state.recent.len()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- formatting ----------------------------------------------------

    #[test]
    fn format_mtime_known_values() {
        assert_eq!(format_mtime(UNIX_EPOCH), "1970-01-01 00:00:00");
        assert_eq!(format_mtime(at(3_661)), "1970-01-01 01:01:01");
        // 1704067200 == 2024-01-01T00:00:00Z.
        assert_eq!(format_mtime(at(1_704_067_200)), "2024-01-01 00:00:00");
        // Leap day: 2024-02-29T23:59:59Z == 1709251199.
        assert_eq!(format_mtime(at(1_709_251_199)), "2024-02-29 23:59:59");
    }

    // -- screen / action transitions -----------------------------------

    #[test]
    fn apply_welcome_action_transitions_screen_and_creates_project() {
        let mut screen = AppScreen::default();
        assert!(screen.is_welcome());
        let mut project: Option<DefaultProjectState> = None;

        // None: stay on welcome, no project, no loader hook.
        let hook = apply_welcome_action(&mut screen, &mut project, WelcomeAction::None);
        assert_eq!(hook, None);
        assert!(screen.is_welcome());
        assert!(project.is_none());

        // NewProject: default project created, editor entered.
        let hook = apply_welcome_action(
            &mut screen,
            &mut project,
            WelcomeAction::NewProject(NewProjectSpec::square()),
        );
        assert_eq!(hook, None);
        assert!(screen.is_editor());
        let created = project.expect("project created from card click");
        assert_eq!(created.spec, NewProjectSpec::square());
        assert_eq!(created.track_count(), 2);
        assert!(created.video_track().expect("video").is_empty());
        assert!(created.audio_track().expect("audio").is_empty());

        // OpenProject: editor entered, path handed to the loader,
        // existing project slot untouched.
        let path = PathBuf::from("recent.oreel");
        let mut screen = AppScreen::Welcome;
        let mut project: Option<DefaultProjectState> = None;
        let hook = apply_welcome_action(
            &mut screen,
            &mut project,
            WelcomeAction::OpenProject(path.clone()),
        );
        assert_eq!(hook, Some(path));
        assert!(screen.is_editor());
        assert!(project.is_none());

        // AppScreen::apply_action agrees on the screen transition.
        let mut screen = AppScreen::Welcome;
        assert!(!screen.apply_action(&WelcomeAction::None));
        assert!(screen.is_welcome());
        assert!(screen.apply_action(&WelcomeAction::NewProject(
            NewProjectSpec::vertical()
        )));
        assert!(screen.is_editor());
    }

    // -- templates gallery (T631) ----------------------------------------

    #[test]
    fn templates_action_maps_to_welcome_action() {
        assert_eq!(
            WelcomeAction::from(TemplatesAction::None),
            WelcomeAction::None
        );
        assert!(WelcomeAction::from(TemplatesAction::None).is_none());

        let mapped =
            WelcomeAction::from(TemplatesAction::UseTemplate("builtin-tiktok-promo"));
        assert_eq!(
            mapped,
            WelcomeAction::UseTemplate("builtin-tiktok-promo".to_string())
        );
        assert!(!mapped.is_none());
        assert!(mapped.enters_editor());
        // The mapped id is owned by the welcome action, not borrowed
        // from the gallery's `&'static str`.
        match mapped {
            WelcomeAction::UseTemplate(id) => {
                assert_eq!(id, "builtin-tiktok-promo");
            }
            other => panic!("expected UseTemplate, got {other:?}"),
        }
    }

    #[test]
    fn template_specs_map_to_web_settings_dimensions() {
        // (id, spec) from the web `BUILTIN_TEMPLATES` settings in
        // template-engine.ts; every built-in is 30 fps.
        let expected: [(&str, NewProjectSpec); 9] = [
            ("builtin-youtube-intro", NewProjectSpec::HORIZONTAL),
            ("builtin-tiktok-promo", NewProjectSpec::VERTICAL),
            ("builtin-lower-third", NewProjectSpec::HORIZONTAL),
            ("builtin-slideshow", NewProjectSpec::HORIZONTAL),
            ("builtin-instagram-reel", NewProjectSpec::VERTICAL),
            ("builtin-youtube-shorts", NewProjectSpec::VERTICAL),
            ("builtin-quote-card", NewProjectSpec::SQUARE),
            ("builtin-product-promo", NewProjectSpec::VERTICAL),
            ("builtin-countdown", NewProjectSpec::VERTICAL),
        ];
        assert_eq!(
            expected.len(),
            crate::templates::BUILTIN_TEMPLATES.len()
        );
        for (id, spec) in expected {
            assert_eq!(new_project_spec_for_template_id(id), Some(spec), "{id}");
            let template =
                crate::templates::template_by_id(id).expect("built-in template");
            assert_eq!(new_project_spec_for_template(template), spec, "{id}");
            assert_eq!(spec.fps, 30, "{id}");
        }
        assert_eq!(new_project_spec_for_template_id("builtin-nope"), None);
        assert_eq!(new_project_spec_for_template_id(""), None);

        // Unknown (future) templates fall back by gallery category.
        let mut custom =
            *crate::templates::template_by_id("builtin-tiktok-promo").expect("built-in");
        custom.id = "custom-vertical";
        assert_eq!(
            new_project_spec_for_template(&custom),
            NewProjectSpec::VERTICAL
        );
        custom.category = crate::templates::TemplateCategory::YouTube;
        assert_eq!(
            new_project_spec_for_template(&custom),
            NewProjectSpec::HORIZONTAL
        );
    }

    #[test]
    fn apply_welcome_action_use_template_creates_default_project() {
        // Known template (via the gallery action mapping): the
        // template-derived spec, default tracks, id remembered, and
        // the editor is entered with no loader hook.
        let mut screen = AppScreen::Welcome;
        let mut project: Option<DefaultProjectState> = None;
        let hook = apply_welcome_action(
            &mut screen,
            &mut project,
            WelcomeAction::from(TemplatesAction::UseTemplate("builtin-quote-card")),
        );
        assert_eq!(hook, None);
        assert!(screen.is_editor());
        let created = project.expect("project created from template");
        assert_eq!(created.spec, NewProjectSpec::SQUARE);
        assert_eq!(created.template_id.as_deref(), Some("builtin-quote-card"));
        assert_eq!(created.track_count(), 2);
        assert!(created.video_track().expect("video").is_empty());
        assert!(created.audio_track().expect("audio").is_empty());

        // Unknown id: stay on welcome, no project created.
        let mut screen = AppScreen::Welcome;
        let mut project: Option<DefaultProjectState> = None;
        let hook = apply_welcome_action(
            &mut screen,
            &mut project,
            WelcomeAction::UseTemplate("builtin-nope".to_string()),
        );
        assert_eq!(hook, None);
        assert!(screen.is_welcome());
        assert!(project.is_none());

        // Format-card projects carry no template id, and
        // `AppScreen::apply_action` agrees UseTemplate enters the editor.
        assert_eq!(
            DefaultProjectState::new(NewProjectSpec::vertical()).template_id,
            None
        );
        let mut screen = AppScreen::Welcome;
        assert!(screen.apply_action(&WelcomeAction::UseTemplate(
            "builtin-tiktok-promo".to_string()
        )));
        assert!(screen.is_editor());
    }

    #[test]
    fn welcome_state_carries_templates_gallery_filter() {
        let dir = temp_fixture_dir("templates-state");
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(state.templates_state, TemplatesState::default());
        assert_eq!(
            state.templates_state.filter,
            crate::templates::TemplateCategory::All
        );
        state
            .templates_state
            .select(crate::templates::TemplateCategory::TikTok);
        assert_eq!(state.templates_state.filtered_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- recent-project thumbnails (T566) ------------------------------

    #[test]
    fn thumb_cache_path_appends_sidecar_suffix() {
        // `<project>.thumb.png` next to the `.oreel`: the suffix is
        // appended to the whole file name, directory preserved.
        let dir = PathBuf::from("projects");
        assert_eq!(
            thumb_cache_path(&dir.join("my-film.oreel")),
            dir.join("my-film.oreel.thumb.png")
        );
        // Multiple dots and an upper-case extension are preserved.
        assert_eq!(
            thumb_cache_path(&dir.join("a.b.C.OREEL")),
            dir.join("a.b.C.OREEL.thumb.png")
        );
        // No extension at all still works.
        assert_eq!(thumb_cache_path(Path::new("clip")), PathBuf::from("clip.thumb.png"));
        assert_eq!(THUMB_SUFFIX, ".thumb.png");
        assert_eq!((THUMB_WIDTH, THUMB_HEIGHT), (320, 180));
        assert!((THUMB_SLOT_WIDTH / THUMB_SLOT_HEIGHT - 16.0 / 9.0).abs() < 1e-6);

        // The mapping is reversible...
        let project = dir.join("my-film.oreel");
        assert_eq!(
            project_path_from_thumb_cache_path(&thumb_cache_path(&project)),
            Some(project)
        );
        // ...and rejects non-sidecar names.
        assert_eq!(
            project_path_from_thumb_cache_path(&dir.join("my-film.oreel")),
            None
        );
        assert_eq!(
            project_path_from_thumb_cache_path(&dir.join("thumb.png")),
            None
        );
        assert_eq!(
            project_path_from_thumb_cache_path(Path::new(THUMB_SUFFIX)),
            None
        );
    }

    #[test]
    fn thumb_cache_status_for_mtimes_matrix() {
        let status = thumb_cache_status_for_mtimes;

        // Sidecar newer than, or exactly as new as, the project: fresh.
        assert_eq!(status(Some(at(10)), Some(at(20))), ThumbCacheStatus::Fresh);
        assert_eq!(status(Some(at(10)), Some(at(10))), ThumbCacheStatus::Fresh);
        // Sidecar older than the project: stale.
        assert_eq!(status(Some(at(20)), Some(at(10))), ThumbCacheStatus::Stale);
        // No sidecar time: missing, whatever the project time is.
        assert_eq!(status(Some(at(10)), None), ThumbCacheStatus::Missing);
        assert_eq!(status(None, None), ThumbCacheStatus::Missing);
        // Sidecar present but project time unreported: cannot prove fresh.
        assert_eq!(status(None, Some(at(10))), ThumbCacheStatus::Unknown);

        assert!(ThumbCacheStatus::Fresh.is_fresh());
        assert!(!ThumbCacheStatus::Stale.is_fresh());
        assert!(ThumbCacheStatus::Stale.is_stale());
        assert!(ThumbCacheStatus::Missing.is_missing());
        assert!(!ThumbCacheStatus::Missing.has_sidecar());
        assert!(ThumbCacheStatus::Unknown.has_sidecar());
        assert!(!ThumbCacheStatus::Unknown.is_fresh());
    }

    #[test]
    fn thumb_cache_status_on_disk_missing_fresh_stale() {
        let dir = temp_fixture_dir("thumb-status");
        let project_path = dir.join("clip.oreel");
        let thumb_path = thumb_cache_path(&project_path);
        assert_eq!(thumb_path, dir.join("clip.oreel.thumb.png"));

        // No project, no sidecar: missing (and not fresh).
        assert_eq!(thumb_cache_status(&project_path), ThumbCacheStatus::Missing);
        assert!(!thumb_cache_is_fresh(&project_path));

        // Project only: still missing.
        std::fs::write(&project_path, b"{}").expect("write project fixture");
        assert_eq!(thumb_cache_status(&project_path), ThumbCacheStatus::Missing);

        // Sidecar written after the project: fresh, via both the
        // free functions and the RecentProject helpers.
        std::fs::write(&thumb_path, b"png").expect("write thumb fixture");
        assert_eq!(thumb_cache_status(&project_path), ThumbCacheStatus::Fresh);
        assert!(thumb_cache_is_fresh(&project_path));
        let scanned = scan_recent_projects_in_dir(&dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].thumb_path(), thumb_path);
        assert_eq!(scanned[0].thumb_cache_status(), ThumbCacheStatus::Fresh);
        assert!(scanned[0].has_fresh_thumb());

        // Project rewritten after the sidecar: stale.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&project_path, b"{ \"edited\": true }").expect("rewrite project");
        assert_eq!(thumb_cache_status(&project_path), ThumbCacheStatus::Stale);
        assert!(!thumb_cache_is_fresh(&project_path));
        let scanned = scan_recent_projects_in_dir(&dir);
        assert_eq!(scanned[0].thumb_cache_status(), ThumbCacheStatus::Stale);
        assert!(!scanned[0].has_fresh_thumb());

        // A directory at the sidecar path is not a usable sidecar.
        std::fs::remove_file(&thumb_path).expect("remove thumb fixture");
        std::fs::create_dir(&thumb_path).expect("create thumb-named dir");
        assert_eq!(thumb_cache_status(&project_path), ThumbCacheStatus::Missing);
        assert!(!thumb_cache_is_fresh(&project_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_thumb_texture_only_calls_loader_when_fresh() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let dir = temp_fixture_dir("thumb-loader");
        let project_path = dir.join("clip.oreel");
        std::fs::write(&project_path, b"{}").expect("write project fixture");

        let ctx = egui::Context::default();
        let calls: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
        let loader_calls = Rc::clone(&calls);
        let mut loader =
            move |_: &egui::Context, path: &Path| -> Option<egui::TextureHandle> {
                loader_calls.borrow_mut().push(path.to_path_buf());
                None
            };

        // Missing sidecar: loader not called, no texture.
        assert!(load_thumb_texture(&mut loader, &ctx, &project_path).is_none());
        assert!(
            calls.borrow().is_empty(),
            "missing sidecar must not reach the loader"
        );

        // Fresh sidecar: loader called once, with the sidecar path
        // (its `None` still yields no texture / placeholder box).
        std::fs::write(thumb_cache_path(&project_path), b"png").expect("write thumb");
        assert!(load_thumb_texture(&mut loader, &ctx, &project_path).is_none());
        assert_eq!(*calls.borrow(), [thumb_cache_path(&project_path)]);

        // Stale sidecar: loader not called again.
        calls.borrow_mut().clear();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&project_path, b"{ \"edited\": true }").expect("rewrite project");
        assert!(load_thumb_texture(&mut loader, &ctx, &project_path).is_none());
        assert!(
            calls.borrow().is_empty(),
            "stale sidecar must not reach the loader"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
