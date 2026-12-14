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
//! Recent projects are found by scanning a directory: the directory
//! named by the `OPENREEL_PROJECTS_DIR` environment variable when set,
//! otherwise `<home>/Documents/OpenEditor`, for `*.oreel` files
//! (matched case-insensitively, files only), newest modification
//! first. A missing/unreadable directory scans as empty.
//!
//! This module depends only on `std` and `eframe::egui` (which is
//! present under both the 0.29 and 0.30 scaffold dependency sets) and
//! deliberately avoids version-specific egui APIs.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;

/// Environment variable overriding the recent-projects directory.
pub const PROJECTS_DIR_ENV: &str = "OPENREEL_PROJECTS_DIR";

/// Project file extension scanned for in the projects directory.
pub const PROJECT_EXTENSION: &str = "oreel";

/// Text shown instead of the recent-projects list when it is empty.
pub const EMPTY_RECENT_TEXT: &str =
    "No recent projects yet. Create a new project to get started.";

// ---------------------------------------------------------------------
// Screen state
// ---------------------------------------------------------------------

/// Which top-level screen the app is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppScreen {
    /// The welcome / project-home screen (shown at launch).
    Welcome,
    /// The editor (shown once a project is created or opened).
    Editor,
}

impl Default for AppScreen {
    fn default() -> Self {
        Self::Welcome
    }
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultProjectState {
    pub spec: NewProjectSpec,
    pub tracks: Vec<DefaultTrack>,
}

impl DefaultProjectState {
    /// One empty video track and one empty audio track for `spec`.
    pub fn new(spec: NewProjectSpec) -> Self {
        Self {
            spec,
            tracks: vec![DefaultTrack::video(), DefaultTrack::audio()],
        }
    }

    pub fn for_format(format: ProjectFormat) -> Self {
        Self::new(format.spec())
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WelcomeAction {
    /// A format card was clicked: create a project with this spec.
    NewProject(NewProjectSpec),
    /// A recent project (row button or the Open button) was chosen:
    /// load the `.oreel` file at this path.
    OpenProject(PathBuf),
    /// Nothing was chosen; stay on the welcome screen.
    None,
}

impl Default for WelcomeAction {
    fn default() -> Self {
        Self::None
    }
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

/// Apply a [`WelcomeAction`] to the app's screen/project slots.
///
/// * `NewProject(spec)` fills `project` with
///   `DefaultProjectState::new(spec)` and switches to the editor.
/// * `OpenProject(path)` switches to the editor and returns
///   `Some(path)` — the loader hook for the app shell, which loads
///   the file into its own project model. `project` is left
///   untouched.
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
/// the directory they were scanned from, and the selected row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeState {
    /// Recent projects, newest first (see [`scan_recent_projects_in_dir`]).
    pub recent: Vec<RecentProject>,
    /// Directory `recent` was scanned from; [`Self::refresh`] rescans it.
    pub projects_dir: PathBuf,
    /// Index into `recent` of the highlighted row, if any.
    pub selected: Option<usize>,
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
}

impl Default for WelcomeState {
    fn default() -> Self {
        Self::new()
    }
}

/// Render the welcome screen into `ui` and return the user's choice
/// ([`WelcomeAction::None`] when nothing was clicked). State changes
/// discovered while rendering (row selection, refresh) are applied
/// to `state` directly; project creation/opening is *not* applied —
/// that is the caller's job via [`apply_welcome_action`].
pub fn show_welcome(ui: &mut egui::Ui, state: &mut WelcomeState) -> WelcomeAction {
    let mut action = WelcomeAction::None;
    let mut clicked_row: Option<usize> = None;
    let mut open_path: Option<PathBuf> = None;
    let mut refresh_requested = false;

    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        ui.heading(
            egui::RichText::new("OpenEditor")
                .size(36.0)
                .strong(),
        );
        ui.label("Create a new project or open a recent one.");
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

    if refresh_requested {
        state.refresh();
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
/// for apps whose `update` is a simple screen match.
pub fn show_welcome_panel(ctx: &egui::Context, state: &mut WelcomeState) -> WelcomeAction {
    let mut action = WelcomeAction::None;
    egui::CentralPanel::default().show(ctx, |ui| {
        action = show_welcome(ui, state);
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
