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
//! a template opens the welcome preview (T2976, see below), whose
//! gated Use emits [`WelcomeAction::UseTemplate`] (uncustomized) or
//! [`WelcomeAction::UseTemplateCustomized`] (valid customized,
//! T2982) with the gallery's template id/spec, and
//! `apply_welcome_action` fills the `project` slot
//! with a [`DefaultProjectState`] for the [`NewProjectSpec`] derived
//! from that template (see [`new_project_spec_for_template`]), keeping
//! the id in [`DefaultProjectState::template_id`]. The app shell
//! applies the stored `template_id` via `templates::apply_template`
//! in `new_project_from_welcome` (placeholder clips/media only —
//! real web template content is not instantiated).
//!
//! New-project name / frame rate (T1745, AUDIT-ONBOARD-2x §2.3):
//! [`NewProjectSpec`] carries a `name` (every pre-existing
//! constructor still defaults it to `"Untitled"`, so the app shell
//! no longer needs to hard-code that string) and a fractional
//! `fps: f64` (default 30.0, web-parity presets in
//! [`NEW_PROJECT_FPS_PRESETS`]) instead of an always-30 `u32`. The
//! format cards still emit the Untitled/30 presets; the lib-side
//! name+fps+dimensions form is [`render_new_project_form`] (T1815)
//! — mounting it in the app welcome flow is the remaining
//! app-shell follow-up, and [`sanitize_spec`] remains the
//! creation-boundary trim/clamp for hand-built specs.
//!
//! Two create paths, one outcome (T2693, T2632 R1 remainder): the
//! web welcome home (`WelcomeScreen.tsx`) has a *single* create
//! flow — its three preset format cards call `handleCreateProject`
//! with the preset's dimensions, and it has no custom-size form on
//! home (templates/recents are separate full-screen view modes
//! there, not stacked sections). Native keeps both create paths
//! because they differ in spec source only: the preset cards in
//! [`show_welcome_with_thumb_loader`] emit
//! `WelcomeAction::NewProject(format.spec())` (preset dimensions,
//! `Untitled`, 30 fps — the web-parity flow), while the app shell
//! mounts [`render_new_project_form`] above this screen as its
//! "Custom size" section (name/fps/width/height typed by the user)
//! and its Create button emits the same
//! `WelcomeAction::NewProject(sanitize_spec(draft))`. Both land in
//! `apply_welcome_action` as `DefaultProjectState::new(spec)`, so
//! neither is removed; instead the cards' heading is
//! [`NEW_PROJECT_PRESETS_HEADING_TEXT`] ("New project presets")
//! so the pair reads as presets vs. custom size, mirroring the web
//! cards as *the* preset flow (the app shell's "Custom size"
//! heading was the T2384 half of this label split).
//!
//! T2883 (T2730 R1/R13): the cards are no longer a bare multiline
//! `Button` text — each paints a proportional aspect rect centred
//! above its label/aspect/dimensions/fps/use-case lines and carries
//! a [`PRESET_CARD_CREATE_TEXT`] button (whole-card click mirrors
//! the templates-gallery card), and the heading gained
//! [`NEW_PROJECT_PRESETS_HINT_TEXT`] spelling out quick-start
//! (Untitled/30 fps, immediate create) vs. the typed Custom size
//! form. Outcome unchanged: every click path still emits
//! `WelcomeAction::NewProject(format.spec())`.
//!
//! T3002 (DX12 screenshot at a 1454 px window): that row overflowed
//! right — only the Vertical card was visible, at the far right,
//! and the hint lines under the heading ran off the right edge.
//! Two compounding layout defects: the row was a single
//! non-wrapping `ui.horizontal` whose `leading_space` was computed
//! from `ui.available_width()` read *inside* the nested
//! `horizontal`/`vertical_centered`/page-`ScrollArea` placers
//! (a cursor-derived width, not the viewport width captured
//! before the scroll area like `page_height`), and each card's
//! `scope_builder` inherited a `max_rect` spanning all remaining
//! row width, so its `top_down(Center)` layout centred the
//! 190 px shape slot within that remaining width and pushed every
//! successive card further right. The preset hint labels also
//! used the default non-wrapping label mode. Fix: row math lives
//! in the pure [`preset_cards_leading_space`] /
//! [`preset_cards_per_row`] helpers fed by the pre-scroll
//! `page_width`; cards render in centred chunks of at most
//! `per_row` (a column when even two cards do not fit) with each
//! card scope's `max_rect` pinned to [`PRESET_CARD_WIDTH`] at the
//! row cursor; hints render through `add_wrapped_hint_label`
//! (`TextWrapMode::Wrap` at the captured width). Card size and
//! every click path are unchanged.
//!
//! T3077 (DX12 screenshots at 1454/1550 px windows): the page
//! title, subtitle and section headings sat right of centre
//! while the T3002 preset row centred correctly. Same defect
//! class as T3002, one placer up: those lines were plain widgets
//! in the page scroll area's `vertical_centered` column, so
//! egui centred them in the placer-derived available width
//! inside the scroll area (the scroll-content width at the
//! cursor), not in the pre-scroll `page_width` the preset row
//! and hint wraps already centre on. Fix: the title, subtitle,
//! recovery-banner line, preset heading and the empty-result
//! mirror "Templates" heading render through
//! `add_page_centered_label` — a horizontal row anchored at the
//! scroll-content left edge (the anchor the preset row uses)
//! led by [`centered_line_leading_space`] on the captured
//! `page_width` and the measured text width. Sizes, styles and
//! every click path are unchanged; the templates gallery's own
//! heading (`templates.rs`, the non-empty path) is outside this
//! file and unchanged.
//!
//! Required-slot validation on the welcome template path (T2935,
//! T2916 follow-up): a template Use never emits
//! [`WelcomeAction::UseTemplate`] unconditionally — it is gated
//! through [`validate_welcome_template_use`] (canonical filled
//! vector from [`template_filled_vector`]: media slots first, then
//! text slots resolved provided-value-else-default) and, on
//! refusal, stores a [`TemplateUseValidation`] (the exact
//! `templates::validate_template_slots` error plus
//! [`TemplateSlotStatus`] counts and the named missing list) in
//! [`WelcomeState::template_validation_error`] for the inline error
//! under the gallery instead of emitting an action. Honest media
//! scoping: welcome holds no media-picker form state, so media
//! slots build as unfilled when no caller supplies them
//! ([`template_filled_vector`]'s `media_filled` is `None`) — the
//! Photo Slideshow (3 required photos) is therefore blocked until
//! a media form exists, while the eight all-text builtins pass on
//! their non-blank defaults.
//!
//! Welcome template preview (T2976, T2940/T2935): clicking a
//! gallery card (the gallery's one click outcome — card, name or
//! its "Use template" button all report the same pending id, so
//! there is no separate Preview-button outcome in `templates.rs`)
//! now opens the preview modal inside welcome instead of creating
//! directly: [`show_welcome_with_thumb_loader`] arms the
//! welcome-owned [`WelcomeState::template_preview`]
//! ([`templates::TemplatePreviewState`]) and mounts
//! `templates::show_template_preview` — the public wrapper around
//! the private `templates::render_template_preview_content`, which
//! welcome cannot call directly — whose body paints the details,
//! one text field per slot, the T2940 required-slot status
//! (summary + named missing, the same shape
//! [`render_template_slot_status`] paints), and a Use button
//! disabled while validation refuses. On a Use click,
//! [`welcome_template_preview_use_outcome`] re-gates with
//! [`validate_welcome_template_preview_use`] (preview filled
//! vector: preview placeholder values, media honestly `None`):
//! slideshow Use stays blocked with its named missing photos in
//! the modal. Cancel/Close discards the edits (the preview state
//! is reset, unlike `TemplatePreviewState::close`, which retains
//! values until the next open). Emission (T2935 STOP-3, lifted
//! T2982): a valid *uncustomized* preview emits the existing
//! [`WelcomeAction::UseTemplate`]; a valid *customized* preview
//! emits [`WelcomeAction::UseTemplateCustomized`] carrying the
//! customized [`TemplateSpec`] clone (built via
//! `templates::apply_placeholder_values`, mirroring the editor
//! preview), so the edits reach the created project instead of
//! being silently discarded into the unedited builtin — the app
//! shell intercepts that variant before its
//! `apply_welcome_action` delegation and threads the stashed spec
//! into `new_project_from_welcome` in place of the builtin lookup
//! (see [`WelcomeAction::UseTemplateCustomized`]). Only an
//! *invalid* customized preview keeps the blocked-with-status
//! notice ([`TemplatePreviewCustomizedBlock`] in
//! [`WelcomeState::template_preview_blocked`], carrying
//! [`TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT`]); an invalid
//! uncustomized preview is validation-blocked as before.
//! Format-card `Create project` is untouched (no template slots).
//!
//! Crash-recovery prompting (T842) is welcome-side state only:
//! [`WelcomeState::check_recovery`] asks
//! [`crate::autosave::recovery_decision`] (against the sibling path
//! from [`crate::project_io::autosave_path_for`]) and stores an
//! offer in [`WelcomeState::recovery`]. [`WelcomeState::with_dir`]
//! (and thus [`WelcomeState::new`]) primes that check once and
//! [`WelcomeState::refresh`] re-runs it — both via the private
//! `refresh_recovery`, over the `*.autosave.oreel` files in
//! [`WelcomeState::projects_dir`] with the newest promptable
//! autosave winning — so the first render can show the banner
//! without a manual refresh (T1310; see [`WelcomeState::refresh`]
//! for why that one check is synchronous while the recents scan
//! stays asynchronous, T1132). `show_welcome*` renders a
//! dismissible banner for an offer, headed by
//! [`recovery_banner_text`] — [`RECOVERY_BANNER_TEXT`] plus the
//! offer's autosave mtime when it has one (`" · saved …"`, T2886;
//! zero/unrepresentable mtimes omit the time rather than invent
//! 1970, mirroring the app status line in `app.rs`); its Recover
//! button calls
//! [`WelcomeState::accept_recovery`] and stashes the autosave path
//! in the pending slot drained by
//! [`WelcomeState::take_recovery_accept`]. Recovery deliberately
//! does not go through `WelcomeAction`, so the app shell polls
//! `take_recovery_accept` after each `show_welcome_panel` call and
//! owns loading the autosave; see
//! [`WelcomeState::take_recovery_accept`]. Once loaded, the typed
//! autosave can be rendered as a one-line banner summary by
//! [`recovery_summary`] (T1845).
//!
//! Recent projects are found by scanning a directory: the directory
//! named by the `OPENREEL_PROJECTS_DIR` environment variable when set,
//! otherwise `<home>/Documents/OpenEditor`, for `*.oreel` files
//! (matched case-insensitively, files only), newest modification
//! first (projects with no reported modification time sort last,
//! ties broken by path). The scanned list is de-duplicated by plain
//! [`Path`] equality (the newest copy of a path wins) and
//! capped at [`MAX_RECENT_PROJECTS`] entries. A missing/unreadable
//! directory scans as empty.
//!
//! The scan itself is asynchronous (T1132): [`WelcomeState::new`] /
//! [`WelcomeState::with_dir`] / [`WelcomeState::refresh`] spawn a
//! named `"openreel-welcome-scan"` thread running
//! [`scan_recent_projects_in_dir`] and return immediately, so the
//! format cards are interactive before the recents land. The result
//! is applied by [`WelcomeState::poll_scan`], which the welcome
//! render calls once per frame (see
//! [`WelcomeState::is_scanned`]): while the first scan is pending
//! and nothing is listed yet the panel shows
//! [`LOADING_RECENT_TEXT`] instead of the empty text. `refresh()`
//! keeps the previous rows visible until the new result polls in
//! (stale-while-revalidate) and supersedes any in-flight scan via a
//! generation counter, so a stale result can never overwrite a
//! newer one. If the OS refuses the thread spawn, the scan falls
//! back to running inline on the calling thread (the pre-T1132
//! behaviour). Semantic change: `with_dir`/`new` no longer
//! guarantee `recent` is populated on return — poll (or render)
//! before reading it; the synchronous
//! [`scan_recent_projects_in_dir`] remains available for callers
//! who must scan inline.
//!
//! Recents management ([`remove_recent_project`] /
//! [`touch_recent_project`]) operates on the in-memory list owned by
//! [`WelcomeState`]: removal only hides a row for this session — it
//! never deletes the project file, and a rescan
//! ([`WelcomeState::refresh`]) lists the file again while it remains
//! on disk. Persisting dismissals across sessions is left to the
//! caller. Removal never grows the list; touching an entry moves it
//! to the front and truncates the list back to
//! [`MAX_RECENT_PROJECTS`], dropping any tail beyond the cap.
//! Manual reorder ([`move_recent_project`] /
//! [`move_recent_project_by_path`]) likewise only moves one row in
//! that in-memory list to a new index: [`WelcomeState::selected`]
//! follows the moved/shifted row, [`WelcomeState::pinned`] is
//! unchanged, and a rescan overwrites the manual order — persisting
//! it across sessions is the caller's job.
//!
//! Pinned recents (T1652) are the persisted exception: paths in
//! [`WelcomeState::pinned`] (pin order, capped at
//! [`MAX_PINNED_RECENT_PROJECTS`]) render ahead of the unpinned
//! scan order via [`WelcomeState::ordered_recents`] — a pinned path
//! missing from the scan (deleted/removed file) is skipped there —
//! and the panel's Pin/Unpin button toggles them through the same
//! deferred in-render mutation as Remove, emitting
//! [`WelcomeAction::PinToggle`] as a notification. Persistence
//! lives in `crate::settings::Settings::pinned_recent_projects`:
//! the app shell seeds `pinned` from settings at construction and
//! writes it back (and saves) on a PinToggle action.
//!
//! Browse-for-project (T2196, audit 1.9): the actions area next to
//! the bottom Open button carries a [`BROWSE_PROJECT_TEXT`] button
//! emitting the unit [`WelcomeAction::BrowseProject`]. This module
//! shows no dialog: the app shell intercepts that action, picks a
//! file via `project_io::pick_open_project_with_dir` seeded from
//! `settings.last_open_dir`, and opens the result (see the variant
//! docs for the follow-up snippet).
//!
//! Recents filtering (T875) is view-only state on [`WelcomeState`]:
//! the search field bound to [`WelcomeState::recents_query`] renders
//! only the rows from [`filtered_recent_indices`], so selection and
//! row actions keep indexing the *full* `recent` list (see
//! [`filter_recents`] for the match rules); filtering never mutates
//! the list or the selection.
//!
//! Templates search (T2942, T2903 S6(a) welcome half) is likewise
//! view-only state: the search field above the templates gallery is
//! bound to [`WelcomeState::templates_query`] (stored verbatim
//! while editing, capped on store-back — see
//! [`cap_template_search_query`]), and the gallery paints its cards
//! only when [`filter_template_summaries`] (active pill AND
//! sanitized name/id/category-label substring, see
//! [`sanitize_template_query`]) matches something; an empty result
//! paints [`no_matching_templates_text`] instead of the cards. A
//! non-blank query also shows a Clear button beside the field
//! ([`show_templates_clear`], mirroring the recents T2449 / media
//! pool T2231 pattern). Cards render through
//! `templates::show_templates_gallery_with_search_visibility`
//! with `hide_internal_search_row: true` (T3003) binding the same
//! query string; its matcher also searches description/tags — a
//! superset of the welcome filter above — and hiding the
//! in-gallery search row means the welcome field above the
//! gallery is the only search box painted in this context (the
//! standalone editor Templates window keeps the gallery's
//! internal row, unchanged).
//!
//! Recents keyboard navigation (T989) operates on that same
//! full-list selection: `ArrowDown` / `ArrowUp` move it by one row
//! through [`move_recent_selection`] (CLAMP, no wrap; from no
//! selection Down picks the first row, Up the last) and `Enter`
//! opens the selected project (the row Open button's deferred flag
//! -> [`WelcomeAction::OpenProject`]). Keys are read only while no
//! *text edit* holds focus
//! (`crate::shortcuts_help::focused_widget_is_text_edit`, T2282 —
//! egui's `wants_keyboard_input` is any-focus, not text-only, so it
//! also killed nav whenever any button held focus), so arrows /
//! Enter typed into the focused recents search field (T875) are
//! never hijacked, while a focused button (e.g. after clicking a
//! recents row) no longer blocks navigation; navigation still
//! indexes the full list when a filter hides the selected row.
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
//! the sibling [`crate::templates`] gallery, [`crate::model`]
//! (only for [`recovery_summary`]'s [`model::ProjectFile`]
//! parameter), and [`crate::shortcuts_help`]'s text-edit focus
//! probe (`focused_widget_is_text_edit`, T2282; that module imports
//! only egui, so this stays acyclic), and deliberately avoids
//! version-specific egui APIs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;

use crate::autosave;
use crate::model;
use crate::project_io;
use crate::shortcuts_help;
use crate::templates;

/// Templates gallery types used by the welcome screen's Templates
/// section (also available as `crate::templates::*`).
pub use crate::templates::{TemplateSpec, TemplatesAction, TemplatesState};

/// Environment variable overriding the recent-projects directory.
pub const PROJECTS_DIR_ENV: &str = "OPENREEL_PROJECTS_DIR";

/// Project file extension scanned for in the projects directory.
pub const PROJECT_EXTENSION: &str = "oreel";

/// Maximum number of recent projects kept in the welcome list.
/// [`scan_recent_projects_in_dir`] truncates to this cap after
/// sorting (newest first) and de-duplicating by path, and
/// [`touch_recent_project`] truncates back to it after moving an
/// entry to the front.
pub const MAX_RECENT_PROJECTS: usize = 10;

/// Maximum number of pinned recent projects kept in
/// [`WelcomeState::pinned`]. Mirrors
/// `settings::MAX_PINNED_RECENT_PROJECTS` (the persisted twin;
/// duplicated here so this module stays independent of the settings
/// module, as elsewhere). [`WelcomeState::pin`] at the cap is a
/// no-op returning `false` — it never evicts an existing pin.
pub const MAX_PINNED_RECENT_PROJECTS: usize = 20;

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

/// Text shown instead of the recent-projects list while the first
/// asynchronous recents scan is still in flight (see
/// [`WelcomeState::poll_scan`]) and nothing has been listed yet. A
/// refresh keeps the previous rows (and their text) on screen
/// instead, so this placeholder only appears before the first
/// result lands.
pub const LOADING_RECENT_TEXT: &str = "Loading recent projects…";

/// Text shown instead of the recent-projects list when the list is
/// non-empty but the [`WelcomeState::recents_query`] search matches
/// no recent project (see [`filter_recents`]).
pub const NO_MATCHING_RECENT_TEXT: &str = "No recent projects match your search.";

/// Hint text of the recents search field in the welcome panel's
/// recent-projects header (bound to [`WelcomeState::recents_query`]).
pub const RECENTS_SEARCH_HINT_TEXT: &str = "Search recents";

/// Hint text of the templates search field above the gallery in
/// the welcome panel (bound to [`WelcomeState::templates_query`],
/// T2942).
pub const TEMPLATES_SEARCH_HINT_TEXT: &str = "Search templates";

/// Maximum characters kept from a templates search query (T2942):
/// [`cap_template_search_query`] bounds the stored
/// [`WelcomeState::templates_query`] to this many `char`s at
/// store-back, and [`sanitize_template_query`] applies the same
/// cap to the sanitized match needle [`filter_template_summaries`]
/// uses.
pub const MAX_TEMPLATE_SEARCH_QUERY_CHARS: usize = 64;

/// Text shown in place of the templates gallery when the active
/// pill selects nothing and the search query is blank (T2942) —
/// unreachable for the nine built-ins (every pill counts > 0
/// templates), kept honest for the same case the gallery itself
/// paints in `templates.rs`.
pub const NO_TEMPLATES_IN_CATEGORY_TEXT: &str = "No templates in this category.";

/// Hint line above the welcome templates gallery (T2976): a card
/// click now opens the welcome template preview (see the module
/// docs) instead of creating a project directly, so the gallery
/// says so — and that the preview's own required-slot gate, not
/// the click, decides whether Use creates.
pub const TEMPLATES_PREVIEW_HINT_TEXT: &str =
    "Select a template to preview and customize it. Use in the preview creates the project when every required slot is filled.";

/// Honest notice for a customized welcome preview Use (T2976,
/// T2935 STOP-3; valid customized lifted T2982): a *valid*
/// customized preview now emits
/// [`WelcomeAction::UseTemplateCustomized`] carrying the
/// customized spec, so its edits reach the created project. This
/// notice is retained only for an *invalid* customized preview,
/// which is blocked with status
/// ([`TemplatePreviewCustomizedBlock`]) carrying this text
/// instead of emitting a spec that failed validation; the user
/// fixes the named missing slots (or creates the uncustomized
/// template and re-applies the edits in the editor, whose
/// templates window preview returns a customized spec the app
/// shell applies directly).
pub const TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT: &str =
    "Preview edits apply in editor after creation";

/// Heading of the crash-recovery banner shown when
/// [`WelcomeState::recovery`] holds a [`RecoveryPrompt::Offer`].
/// This is the base text: [`recovery_banner_text`] appends the
/// autosave mtime (`" · saved YYYY-MM-DD HH:MM:SS"`) when the offer
/// carries one, and returns this constant exactly when it does not
/// (T2886).
pub const RECOVERY_BANNER_TEXT: &str = "Recovered autosave available";

/// Label of the recovery banner's accept button (see
/// [`WelcomeState::accept_recovery`]).
pub const RECOVERY_RECOVER_TEXT: &str = "Recover";

/// Label of the recovery banner's dismiss button (see
/// [`WelcomeState::dismiss_recovery`]).
pub const RECOVERY_DISMISS_TEXT: &str = "Dismiss";

/// Label of the browse-for-project button in the welcome actions
/// area (T2196): clicking it emits [`WelcomeAction::BrowseProject`];
/// this module opens no file dialog itself (see that variant).
pub const BROWSE_PROJECT_TEXT: &str = "Browse for project…";

/// Exact fallback returned by [`recovery_summary`] (T1845) for a
/// recovered project whose timeline holds no clips in total.
pub const RECOVERY_NO_CLIPS_TEXT: &str = "No clips yet";

/// Heading above the three preset format cards in
/// [`show_welcome_with_thumb_loader`] (T2693): "New project
/// presets", not a bare "New project". The app shell mounts the
/// custom name/fps/dimensions form ([`render_new_project_form`])
/// above this screen under a "Custom size" heading, and both
/// paths emit [`WelcomeAction::NewProject`] — so the bare heading
/// made the preset cards and the custom form read as the same
/// action (T2632 R1). Web parity: the web welcome home's only
/// create flow is its preset cards (`WelcomeScreen.tsx`
/// `FORMAT_OPTIONS` -> `handleCreateProject(preset)`); naming the
/// native cards "presets" keeps that flow recognisable while the
/// custom form stays available as the distinct advanced path.
pub const NEW_PROJECT_PRESETS_HEADING_TEXT: &str = "New project presets";

/// One-line hint under [`NEW_PROJECT_PRESETS_HEADING_TEXT`] (T2883,
/// T2730 R1 remainder): T2693 renamed the heading, but nothing said
/// the two create paths differ in inputs/timing — a preset card
/// creates *immediately* with the fixed Untitled/30 fps preset,
/// while the app shell's "Custom size" form (mounted above this
/// screen, `app.rs`) first collects a typed name/frame rate/size.
/// Spelling that out here is the in-file half of R1's hierarchy
/// clarification; moving the form inside this page's scroll area
/// (and the form/card merge in `handle_welcome_action`) remain
/// app-shell hunks, not done here.
pub const NEW_PROJECT_PRESETS_HINT_TEXT: &str = "Quick-start presets create an Untitled project at 30 fps. For your own name, frame rate, or dimensions, use the Custom size form above.";

/// Width of one preset format card (T2883): the card width the
/// centred row's `leading_space` math already used as a literal
/// (190 px), now named so the paint slot below and the centring
/// math share one value. Unchanged numerically.
pub const PRESET_CARD_WIDTH: f32 = 190.0;

/// Height of the aspect-shape slot at the top of a preset card
/// (T2883, T2730 R13): the painted shape's box
/// ([`PRESET_CARD_ASPECT_MAX_WIDTH`] x
/// [`PRESET_CARD_ASPECT_MAX_HEIGHT`]) is centred inside it.
pub const PRESET_CARD_ASPECT_SLOT_HEIGHT: f32 = 44.0;

/// Widest the painted aspect shape on a preset card gets (T2883,
/// T2730 R13); see [`preset_card_aspect_rect`].
pub const PRESET_CARD_ASPECT_MAX_WIDTH: f32 = 84.0;

/// Tallest the painted aspect shape on a preset card gets (T2883,
/// T2730 R13); see [`preset_card_aspect_rect`]. A 9:16 card paints
/// a tall narrow shape, 16:9 a wide short one, 1:1 a square — the
/// three cards stop being identical text boxes.
pub const PRESET_CARD_ASPECT_MAX_HEIGHT: f32 = 36.0;

/// Label of the create button at the bottom of each preset card
/// (T2883, T2730 R13 "no CTA"): the whole card is clickable (the
/// shape slot and the card gaps route through the same scope click
/// as the templates-gallery cards), and this button is the
/// keyboard-focusable path to the identical
/// `WelcomeAction::NewProject(format.spec())` outcome.
pub const PRESET_CARD_CREATE_TEXT: &str = "Create project";

/// The rect a preset card paints for a `spec_width` x `spec_height`
/// format inside `slot` (T2883, T2730 R13): the largest rect with
/// the format's own proportions that fits `slot`, centred in it.
/// Pure geometry (no layout reads), so the proportional/centred
/// behaviour is unit-testable without a render. A zero dimension
/// or a non-positive slot yields a zero-size rect at the slot
/// centre (painting it draws nothing), never a panic.
pub fn preset_card_aspect_rect(
    spec_width: u32,
    spec_height: u32,
    slot: egui::Rect,
) -> egui::Rect {
    if spec_width == 0 || spec_height == 0 || slot.width() <= 0.0 || slot.height() <= 0.0 {
        return egui::Rect::from_center_size(slot.center(), egui::vec2(0.0, 0.0));
    }
    let ratio = spec_width as f32 / spec_height as f32;
    let size = if slot.width() / slot.height() > ratio {
        egui::vec2(slot.height() * ratio, slot.height())
    } else {
        egui::vec2(slot.width(), slot.width() / ratio)
    };
    egui::Rect::from_center_size(slot.center(), size)
}

/// Total width of a row of `card_count` preset cards (T3002):
/// `card_count` slots of [`PRESET_CARD_WIDTH`] plus the
/// `card_count - 1` inter-card gaps of `item_spacing_x`. Pure
/// arithmetic (no layout reads), mirroring
/// `templates::gallery_grid_leading_space`'s row-width term. A
/// non-finite or negative spacing counts as 0 (degenerate style);
/// zero cards are 0 wide.
pub fn preset_cards_row_width(card_count: usize, item_spacing_x: f32) -> f32 {
    if card_count == 0 {
        return 0.0;
    }
    let spacing = if item_spacing_x.is_finite() && item_spacing_x > 0.0 {
        item_spacing_x
    } else {
        0.0
    };
    PRESET_CARD_WIDTH * card_count as f32 + spacing * (card_count - 1) as f32
}

/// Leading space that centres a row of `card_count` preset cards
/// in `available_width` (T3002): half the slack left after
/// [`preset_cards_row_width`], clamped at 0. This is the T2384
/// centred-row math extracted from the render site so the
/// 1454/900/600 px behaviour is unit-testable without a render —
/// and so the width fed in is the pre-scroll `page_width`, never
/// the cursor-derived `available_width()` inside the nested
/// scroll/centred placers (see the module docs). Any degenerate
/// width (zero/negative/non-finite, e.g. the headless zero-size
/// smokes) or zero cards yields 0.0: left-packed, never a huge
/// or negative space that could push cards off-screen.
pub fn preset_cards_leading_space(
    available_width: f32,
    card_count: usize,
    item_spacing_x: f32,
) -> f32 {
    if card_count == 0 || !available_width.is_finite() || available_width <= 0.0 {
        return 0.0;
    }
    ((available_width - preset_cards_row_width(card_count, item_spacing_x)) / 2.0).max(0.0)
}

/// Whether `card_count` preset cards fit a single row in
/// `available_width` (T3002); see [`preset_cards_row_width`].
/// A degenerate (non-finite/non-positive) width fits nothing —
/// callers fall back to the one-per-row column.
pub fn preset_cards_fit_single_row(
    available_width: f32,
    card_count: usize,
    item_spacing_x: f32,
) -> bool {
    available_width.is_finite()
        && available_width >= preset_cards_row_width(card_count, item_spacing_x)
        && (card_count > 0 || available_width > 0.0)
}

/// How many of `card_count` preset cards fit side by side in
/// `available_width` (T3002): the largest `n` in
/// `1..=card_count` whose [`preset_cards_row_width`] fits, at
/// least 1 whenever cards exist — so a too-narrow (or degenerate:
/// zero/non-finite, headless) width renders a centred column of
/// single cards instead of one overflowing row. The render site
/// chunks `ProjectFormat::ALL` by this count and centres each
/// chunk with [`preset_cards_leading_space`].
pub fn preset_cards_per_row(
    available_width: f32,
    card_count: usize,
    item_spacing_x: f32,
) -> usize {
    if card_count == 0 {
        return 0;
    }
    if !available_width.is_finite() || available_width <= 0.0 {
        return 1;
    }
    let mut per_row = 1;
    while per_row < card_count
        && preset_cards_row_width(per_row + 1, item_spacing_x) <= available_width
    {
        per_row += 1;
    }
    per_row
}

/// Leading space that centres a single line of text
/// `text_width` wide in `available_width` (T3077): half the
/// slack, clamped at 0 — the one-line twin of
/// [`preset_cards_leading_space`]. Pure arithmetic (no layout
/// reads), so the centring is unit-testable without a render;
/// callers feed it the pre-scroll `page_width` captured before
/// the page scroll area (see the module docs), never a
/// cursor-derived width from inside the nested placers. Any
/// degenerate input (zero/negative/non-finite `available_width`
/// or `text_width`, e.g. the headless zero-size smokes) yields
/// 0.0: the line starts at the row's left edge instead of being
/// pushed off-screen by a huge or negative space.
pub fn centered_line_leading_space(available_width: f32, text_width: f32) -> f32 {
    if !available_width.is_finite()
        || available_width <= 0.0
        || !text_width.is_finite()
        || text_width <= 0.0
    {
        return 0.0;
    }
    ((available_width - text_width) / 2.0).max(0.0)
}

/// Render a weak hint line that wraps at `max_width` (T3002): a
/// [`egui::Label`] with `TextWrapMode::Wrap` inside a
/// `max_width`-wide centred allocation, so wrapped lines centre
/// under the centred heading instead of extending (unwrapped,
/// the egui default outside a wrapping layout) past the right
/// edge. A degenerate `max_width` (zero/non-finite — the
/// headless zero-size smokes) falls back to the plain label.
fn add_wrapped_hint_label(ui: &mut egui::Ui, text: &str, max_width: f32) {
    if max_width.is_finite() && max_width > 0.0 {
        ui.allocate_ui_with_layout(
            egui::vec2(max_width, 0.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(text).weak())
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            },
        );
    } else {
        ui.label(egui::RichText::new(text).weak());
    }
}

/// Render one centred welcome line (title / subtitle / section
/// heading) on the captured pre-scroll `page_width` (T3077):
/// measure `text` at `fallback_style` (the same resolution the
/// paint call below uses — `Heading` for `ui.heading` lines,
/// `Body` for plain labels), then lead a horizontal row with
/// [`centered_line_leading_space`]. The row is a child `Ui`, so
/// it starts at the scroll-content left edge regardless of the
/// enclosing `vertical_centered` placer — the same anchor the
/// T3002 preset row relies on — which is what makes the line's
/// centre land on the page centre instead of the placer-derived
/// available width inside the scroll area. The widget call
/// itself (`heading` vs plain label, and the `RichText` passed
/// in) is exactly the one the call site used before, so sizes
/// and styles are unchanged; only the leading offset is new. A
/// degenerate `page_width` (zero-size headless smokes) leads 0:
/// the line left-packs at the row start, as a centred widget in
/// a zero-width placer did.
fn add_page_centered_label(
    ui: &mut egui::Ui,
    text: egui::RichText,
    fallback_style: egui::TextStyle,
    page_width: f32,
    heading: bool,
) {
    let text_width = egui::WidgetText::from(text.clone())
        .into_galley(ui, None, f32::INFINITY, fallback_style)
        .size()
        .x;
    let leading_space = centered_line_leading_space(page_width, text_width);
    ui.horizontal(|ui| {
        ui.add_space(leading_space);
        if heading {
            ui.heading(text);
        } else {
            ui.label(text);
        }
    });
}

/// Minimum height of the templates-gallery scroll viewport on the
/// welcome screen (T2693, was 240.0): the floor in
/// [`gallery_max_height`]. It only binds when the height remaining
/// after the content above the gallery and the recents reserve
/// (see the cap site in [`show_welcome_with_thumb_loader`]) drops
/// below it; then it steals `160 - remaining` px from that budget,
/// pushing recents further down the page-level scroll area
/// (T2401) — at 240 px the forced overflow was 80 px worse and,
/// in the T2632 screenshot, left the first template row and the
/// recents below the fold.
///
/// Layout math for 160: the gallery's own chrome inside the
/// viewport (`templates.rs` `show_templates_gallery_inner`:
/// heading ~28 px + separator + pill row ~28 px + 8 px space
/// ≈ 68 px) plus a first-card slice at its minimum size
/// (thumbnail clamped to >= 56 px — cell width is clamped to
/// >= 120 px, so `120 * 9/16 ≈ 68` px — plus the 4 px space and
/// the ~20 px name line ≈ 88-92 px) lands at ≈ 160 px. At wider
/// windows the thumbnail is taller (132 px at a 235 px cell) and
/// the first row still scrolls inside the gallery viewport —
/// acceptable for a *floor*: its job is a usable, scrollable
/// viewport at small heights, not a whole row, and the recents
/// below stay reachable through the page scroll area.
pub const GALLERY_MIN_HEIGHT: f32 = 160.0;

/// Height cap for the templates-gallery viewport (T2693): the
/// `page_height` (captured before the page-level scroll area)
/// minus what was consumed above the gallery and minus the
/// recents reserve, floored at [`GALLERY_MIN_HEIGHT`] so the
/// gallery keeps a usable viewport at small window heights.
/// Pure arithmetic (no layout reads), so the floor/budget
/// behaviour is unit-testable without a render.
pub fn gallery_max_height(
    page_height: f32,
    consumed_above_gallery: f32,
    gallery_recents_reserve_height: f32,
) -> f32 {
    (page_height - consumed_above_gallery - gallery_recents_reserve_height)
        .max(GALLERY_MIN_HEIGHT)
}

/// Painted width of the welcome page-level vertical scroll bar
/// (T2698, T2632 N8: a ~4 px sliver at the right edge). egui
/// 0.29.1 has no `ScrollArea::max_scroll_bar_width` (vendored
/// `egui-0.29.1/src/containers/scroll_area.rs` exposes only
/// `max_width`/`max_height` for the area and
/// `scroll_bar_visibility` at `:288` for showing/hiding); the bar
/// width lives in `Style.spacing.scroll`
/// (`Spacing::scroll`, vendored `style.rs:413`; `ScrollStyle`
/// fields at `style.rs:443-523`). The egui floating default
/// (`ScrollStyle::floating()`, `style.rs:580-590`, inheriting
/// `solid()` at `:533-553`) paints at rest at `floating_width`
/// = 2.0 (only expanding to `bar_width` on hover,
/// `scroll_area.rs:1012-1016`), and the global theme pin in
/// `settings::apply_theme` sets `bar_width` to 10.0 but
/// deliberately leaves `floating_width` at that 2.0 default —
/// hence the sliver. Pinning both widths to 12.0 makes the
/// at-rest and hovered paint the same readable width.
pub const WELCOME_SCROLLBAR_WIDTH: f32 = 12.0;

/// Apply [`WELCOME_SCROLLBAR_WIDTH`] to a scroll style (T2698):
/// set both the at-rest floating width and the hover-expanded
/// width, leaving `floating` / `floating_allocated_width`
/// untouched so the bar stays floating with zero allocated
/// gutter — paint-only, no content is resized (see
/// `ScrollStyle::allocated_width`, vendored `style.rs:593-599`,
/// read at `scroll_area.rs:549`). Callers reach this via
/// `Ui::style_mut` on the page `ScrollArea`'s parent `Ui`:
/// egui paints bars from that parent's spacing (`Prepared::end`
/// receives it at `scroll_area.rs:787` and reads
/// `ui.spacing().scroll` at `:973`), not from the content
/// closure's `Ui`, so a `style_mut` inside the closure would
/// not widen the bar.
fn apply_welcome_scrollbar_width(style: &mut egui::Style) {
    style.spacing.scroll.floating_width = WELCOME_SCROLLBAR_WIDTH;
    style.spacing.scroll.bar_width = WELCOME_SCROLLBAR_WIDTH;
}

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

/// Frame rates offered by a (future) new-project dialog, web
/// parity (T1745): film 23.976/24, PAL 25, NTSC 29.97, the default
/// 30, and 50/59.94/60 for high-frame-rate sources. Sorted strictly
/// ascending, no duplicates, all inside the sanitize range
/// `1.0..=240.0` (see [`sanitize_spec`]).
pub const NEW_PROJECT_FPS_PRESETS: &[f64] =
    &[23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0];

/// Dimensions, name and frame rate of a project created from the
/// welcome screen.
///
/// Integrator notes (T1745 literal/type audit): the pre-T1745
/// `Copy + Eq + Hash` spec (`fps: u32`) gains `name: String` and a
/// fractional `fps: f64`, so it is now `Clone + PartialEq` only —
/// `String` is not `Copy` and `f64` is neither `Eq` nor `Hash`.
/// Adding fields breaks no exhaustive `NewProjectSpec { .. }`
/// literal outside this module (the only one was a test literal
/// here, updated), but the `VERTICAL`/`HORIZONTAL`/`SQUARE`
/// associated consts are gone (a `String` name cannot be a const;
/// every use was internal to this module) — use
/// [`Self::vertical`]/[`Self::horizontal`]/[`Self::square`].
/// `DefaultProjectState` and `WelcomeAction` likewise drop `Eq`.
#[derive(Debug, Clone, PartialEq)]
pub struct NewProjectSpec {
    /// Project name; every pre-existing constructor defaults this
    /// to [`Self::DEFAULT_NAME`] (`"Untitled"`).
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Frame rate, fractional so web rates (23.976, 29.97, …) are
    /// representable; defaults to [`Self::DEFAULT_FPS`] (30.0).
    pub fps: f64,
}

impl NewProjectSpec {
    /// Name used by every pre-existing constructor.
    pub const DEFAULT_NAME: &str = "Untitled";

    /// Frame rate used by all three quick-start formats.
    pub const DEFAULT_FPS: f64 = 30.0;

    /// Lowest frame rate [`sanitize_spec`] clamps to.
    pub const MIN_FPS: f64 = 1.0;

    /// Highest frame rate [`sanitize_spec`] clamps to.
    pub const MAX_FPS: f64 = 240.0;

    /// Lowest width/height the new-project form's dimension
    /// DragValues accept (see [`render_new_project_form`]).
    /// [`sanitize_spec`] passes dimensions through untouched, so
    /// this bound is form-side only.
    pub const MIN_DIMENSION: u32 = 16;

    /// Highest width/height the new-project form's dimension
    /// DragValues accept (7680 is the 8K UHD width); see
    /// [`Self::MIN_DIMENSION`].
    pub const MAX_DIMENSION: u32 = 7680;

    /// A spec with the default [`Self::DEFAULT_NAME`] name.
    pub fn new(width: u32, height: u32, fps: f64) -> Self {
        Self {
            name: Self::DEFAULT_NAME.to_string(),
            width,
            height,
            fps,
        }
    }

    fn preset(width: u32, height: u32) -> Self {
        Self::new(width, height, Self::DEFAULT_FPS)
    }

    /// 1080x1920 at 30 fps, named `"Untitled"` (9:16).
    pub fn vertical() -> Self {
        Self::preset(1080, 1920)
    }

    /// 1920x1080 at 30 fps, named `"Untitled"` (16:9).
    pub fn horizontal() -> Self {
        Self::preset(1920, 1080)
    }

    /// 1080x1080 at 30 fps, named `"Untitled"` (1:1).
    pub fn square() -> Self {
        Self::preset(1080, 1080)
    }

    pub fn for_format(format: ProjectFormat) -> Self {
        match format {
            ProjectFormat::Vertical => Self::vertical(),
            ProjectFormat::Horizontal => Self::horizontal(),
            ProjectFormat::Square => Self::square(),
        }
    }

    /// Builder-style rename; the name is stored verbatim (trim it
    /// / fall back via [`sanitize_spec`] at the dialog boundary).
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Builder-style frame-rate change; stored verbatim (clamp /
    /// fallback via [`sanitize_spec`] at the dialog boundary).
    pub fn with_fps(mut self, fps: f64) -> Self {
        self.fps = fps;
        self
    }

    /// [`sanitize_spec`] as a method.
    pub fn sanitized(self) -> Self {
        sanitize_spec(self)
    }

    /// The quick-start format with exactly these dimensions and
    /// frame rate, if any. The `name` is ignored (a renamed
    /// vertical project is still the Vertical format); the frame
    /// rate is *not* ignored, matching the pre-T1745 whole-spec
    /// comparison for the remaining fields.
    pub fn format(&self) -> Option<ProjectFormat> {
        ProjectFormat::ALL.into_iter().find(|format| {
            let preset = format.spec();
            preset.width == self.width
                && preset.height == self.height
                && preset.fps == self.fps
        })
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
    /// Horizontal 1920x1080 at 30 fps, named `"Untitled"`.
    fn default() -> Self {
        Self::horizontal()
    }
}

/// Sanitize a dialog-drafted spec at the trust boundary (T1745):
/// trim `name`, falling back to [`NewProjectSpec::DEFAULT_NAME`]
/// when blank after trimming; clamp a finite `fps` into
/// `1.0..=240.0`, falling back to [`NewProjectSpec::DEFAULT_FPS`]
/// (30.0) when it is NaN or infinite. `width`/`height` pass through
/// untouched — dimension validation stays with the format card /
/// dialog that produced them.
///
/// Constructors do *not* sanitize (a hand-built spec is stored
/// verbatim); [`render_new_project_form`] (T1815) renders the
/// name+fps+dimensions dialog fields and re-sanitizes `fps` on
/// change, while a caller building a spec by hand should do the
/// equivalent explicitly, like:
///
/// ```ignore
/// let mut draft = NewProjectSpec::for_format(format);
/// ui.text_edit_singleline(&mut draft.name);
/// let mut fps = draft.fps;
/// egui::ComboBox::from_label("Frame rate")
///     .selected_text(format!("{fps}"))
///     .show_ui(ui, |ui| {
///         for preset in NEW_PROJECT_FPS_PRESETS {
///             ui.selectable_value(&mut fps, *preset, format!("{preset}"));
///         }
///     });
/// let spec = sanitize_spec(draft.with_fps(fps));
/// let action = WelcomeAction::NewProject(spec);
/// ```
pub fn sanitize_spec(mut spec: NewProjectSpec) -> NewProjectSpec {
    let trimmed = spec.name.trim();
    spec.name = if trimmed.is_empty() {
        NewProjectSpec::DEFAULT_NAME.to_string()
    } else {
        trimmed.to_string()
    };
    spec.fps = if spec.fps.is_finite() {
        spec.fps.clamp(NewProjectSpec::MIN_FPS, NewProjectSpec::MAX_FPS)
    } else {
        NewProjectSpec::DEFAULT_FPS
    };
    spec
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
// New-project form (T1815)
// ---------------------------------------------------------------------

/// `"{fps} fps"` label for a frame rate in
/// [`render_new_project_form`]: presets render as e.g.
/// `"29.97 fps"` / `"30 fps"`; a non-preset fps renders verbatim
/// the same way (the combo's custom-value label).
fn new_project_fps_label(fps: f64) -> String {
    format!("{fps} fps")
}

/// Render the lib-side new-project form into `ui`: a
/// `"Project name"` text field bound to `spec.name`, a
/// `"Frame rate"` combo over [`NEW_PROJECT_FPS_PRESETS`] bound to
/// `spec.fps`, and `"Width"` / `"Height"` drag values bound to
/// `spec.width` / `spec.height`. Labels are plain literals,
/// matching the neighbouring welcome UI in this module (no
/// `translate` indirection here). Returns `true` when any widget
/// changed `spec` this frame.
///
/// Frame-rate selection: the combo's selected text is the current
/// `spec.fps` via [`new_project_fps_label`], so an exact preset
/// match (e.g. 29.97) shows that preset's label and highlights it
/// in the popup, while a non-preset fps shows verbatim as a custom
/// `"{fps} fps"` value with no preset highlighted — rendering
/// never snaps fps to a preset or to a whole number. Picking a
/// preset sets `spec.fps` to that exact `f64`; picking the
/// already-selected preset is not a change.
///
/// Sanitization on change: a frame with no widget change leaves
/// `spec` untouched bit-for-bit and returns `false` (even for a
/// hand-built, unsanitized spec — sanitization is change-triggered
/// only). On any change, width/height are clamped to
/// [`NewProjectSpec::MIN_DIMENSION`]..=[`NewProjectSpec::MAX_DIMENSION`]
/// (the DragValue range; [`sanitize_spec`] passes dimensions
/// through untouched, so the form clamps them itself) and
/// `spec.fps` is replaced by
/// `sanitize_spec(spec.clone()).fps` — the `1.0..=240.0` clamp /
/// non-finite-to-30 fallback, which preserves every preset (all
/// inside that range) mid-edit. The typed `name` is deliberately
/// left verbatim while editing: `sanitize_spec`'s trim /
/// blank-to-`"Untitled"` fallback is a creation-boundary step
/// (applying it per keystroke would eat trailing spaces mid-word
/// and refill a just-cleared field), so the caller should pass
/// `sanitize_spec(spec.clone())` when it turns the draft into
/// [`WelcomeAction::NewProject`]. The app shell mounts this form
/// above the welcome screen as its "Custom size" section with its
/// own Create button (T2189/T2384, T2693): the draft emits the
/// same [`WelcomeAction::NewProject`] as the preset format cards
/// in [`show_welcome_with_thumb_loader`] (headed
/// [`NEW_PROJECT_PRESETS_HEADING_TEXT`]), differing only in spec
/// source — typed name/fps/dimensions here, fixed preset there.
/// Web's welcome home has only the preset flow; the custom form
/// is the native advanced path, labelled to read as distinct.
pub fn render_new_project_form(ui: &mut egui::Ui, spec: &mut NewProjectSpec) -> bool {
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.label("Project name");
        changed |= ui
            .add(egui::TextEdit::singleline(&mut spec.name))
            .changed();
    });

    // Frame-rate combo over the presets, label-first like the
    // name/width/height rows: `ComboBox::from_label` paints its
    // label after the combo button, so paint the label here and
    // use `from_id_salt` with the label text — the same salt
    // `from_label` derives via `Id::new(label.text())`. The
    // popup's own responses do not propagate to the closed combo
    // button's response, so the change is detected by comparing
    // fps bits before/after (bit comparison also treats
    // NaN -> preset as the change it is, where `!=` would report
    // NaN != NaN every frame).
    let fps_before_bits = spec.fps.to_bits();
    ui.horizontal(|ui| {
        ui.label("Frame rate");
        egui::ComboBox::from_id_salt("Frame rate")
            .selected_text(new_project_fps_label(spec.fps))
            .show_ui(ui, |ui| {
                for preset in NEW_PROJECT_FPS_PRESETS {
                    ui.selectable_value(
                        &mut spec.fps,
                        *preset,
                        new_project_fps_label(*preset),
                    );
                }
            });
    });
    changed |= spec.fps.to_bits() != fps_before_bits;

    ui.horizontal(|ui| {
        ui.label("Width");
        changed |= ui
            .add(
                egui::DragValue::new(&mut spec.width)
                    .range(NewProjectSpec::MIN_DIMENSION..=NewProjectSpec::MAX_DIMENSION)
                    .speed(1.0),
            )
            .changed();
    });
    ui.horizontal(|ui| {
        ui.label("Height");
        changed |= ui
            .add(
                egui::DragValue::new(&mut spec.height)
                    .range(NewProjectSpec::MIN_DIMENSION..=NewProjectSpec::MAX_DIMENSION)
                    .speed(1.0),
            )
            .changed();
    });

    if changed {
        // Dimension clamp (sanitize_spec passes width/height
        // through), then the sanitize_spec fps clamp/fallback via
        // a sanitized clone. `name` stays as typed mid-edit; see
        // the doc note on creation-boundary sanitization.
        spec.width = spec.width.clamp(
            NewProjectSpec::MIN_DIMENSION,
            NewProjectSpec::MAX_DIMENSION,
        );
        spec.height = spec.height.clamp(
            NewProjectSpec::MIN_DIMENSION,
            NewProjectSpec::MAX_DIMENSION,
        );
        let sanitized = sanitize_spec(spec.clone());
        spec.fps = sanitized.fps;
    }
    changed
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
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone, PartialEq, Default)]
pub enum WelcomeAction {
    /// A format card was clicked: create a project with this spec.
    NewProject(NewProjectSpec),
    /// A recent project (row button or the Open button) was chosen:
    /// load the `.oreel` file at this path.
    OpenProject(PathBuf),
    /// A template in the gallery was chosen: create a project from
    /// the built-in template with this id (see
    /// [`new_project_spec_for_template_id`]).
    ///
    /// Welcome-side emission is uncustomized-only (T2976, T2935
    /// STOP-3): the welcome preview's Use emits this variant only
    /// when no placeholder edit differs from its authored default
    /// and validation passes. A valid customized preview emits
    /// [`Self::UseTemplateCustomized`] instead (T2982, lifting
    /// the T2976 STOP-3 block); an invalid customized preview is
    /// blocked in welcome with [`TemplatePreviewCustomizedBlock`]
    /// status (see [`welcome_template_preview_use_outcome`]).
    UseTemplate(String),
    /// A template in the welcome preview was chosen *with* edits:
    /// create a project from the customized spec (T2982, lifting
    /// the T2976/T2935 STOP-3 block on [`Self::UseTemplate`],
    /// which carries only an id and would silently discard the
    /// preview edits).
    ///
    /// Welcome-side emission is valid-customized-only: the
    /// outcome gate (see [`welcome_template_preview_use_outcome`])
    /// emits this variant, carrying the customized
    /// [`TemplateSpec`] clone built from the preview's placeholder
    /// values via `templates::apply_placeholder_values`, only
    /// when validation passes. `enters_editor()` is true for it
    /// and [`apply_welcome_action`] fills the project slot with
    /// `DefaultProjectState::for_template(&spec)` (spec derived
    /// from the customized spec, id remembered).
    ///
    /// The app shell intercepts it in `handle_welcome_action`
    /// (`app.rs`, the `PinToggle`/`BrowseProject` intercept
    /// precedent) *before* the `apply_welcome_action` delegation,
    /// stashes the customized `TemplateSpec`, and threads it into
    /// `new_project_from_welcome` at its `template_by_id(template_id)`
    /// lookup so `apply_template` builds from the customized spec
    /// *instead of* the builtin (applying it afterwards via
    /// `apply_template_spec` on top of the builtin `apply_template`
    /// would double-apply). The editor templates-window precedent
    /// for the customized-spec half is `show_template_preview` ->
    /// `apply_template_spec(&customized)` in `app.rs`
    /// `templates_window`.
    UseTemplateCustomized(TemplateSpec),
    /// A recent row's Pin/Unpin button was clicked for this path.
    /// Notification only (T1652): the welcome render has already
    /// toggled [`WelcomeState::pinned`] itself (the deferred
    /// in-render mutation the Remove button uses), so the app shell
    /// should persist `welcome.pinned` to
    /// `settings.pinned_recent_projects` and save — the path is
    /// carried for identification/diagnostics. It never enters the
    /// editor and leaves the screen/project slots untouched (see
    /// [`apply_welcome_action`]).
    PinToggle(PathBuf),
    /// The "Browse for project…" button was clicked (T2196, audit
    /// 1.9): ask the app shell to open a project chosen through the
    /// native file dialog. Unit variant — this module shows no
    /// dialog and carries no path; picking/opening is the app
    /// shell's job. It never enters the editor and leaves the
    /// screen/project slots untouched (see [`apply_welcome_action`]).
    ///
    /// App-shell follow-up (in `handle_welcome_action`, before the
    /// `apply_welcome_action` delegation, mirroring the `PinToggle`
    /// intercept there):
    ///
    /// ```ignore
    /// if matches!(action, welcome::WelcomeAction::BrowseProject) {
    ///     let initial = self.settings.last_open_dir.as_deref().map(Path::new);
    ///     if let Some(path) = crate::project_io::pick_open_project_with_dir(
    ///         "Open OpenReel Project", initial,
    ///     ) {
    ///         if !self.open_project_path(path) {
    ///             self.screen = welcome::AppScreen::Welcome;
    ///             self.welcome.refresh();
    ///         }
    ///     }
    ///     return;
    /// }
    /// ```
    ///
    /// (`last_open_dir` is `Option<String>` in settings, hence the
    /// `Path::new` conversion for `pick_open_project_with_dir`'s
    /// `Option<&Path>`; a cancelled dialog is a no-op stay.)
    BrowseProject,
    /// Nothing was chosen; stay on the welcome screen.
    #[default]
    None,
}

impl WelcomeAction {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Whether this action should move the app to the editor.
    /// [`Self::PinToggle`] is a within-welcome state change and
    /// [`Self::BrowseProject`] is a request for the app shell to
    /// show a file dialog, so — like [`Self::None`] — they stay on
    /// the welcome screen.
    pub fn enters_editor(&self) -> bool {
        matches!(
            self,
            Self::NewProject(_)
                | Self::OpenProject(_)
                | Self::UseTemplate(_)
                | Self::UseTemplateCustomized(_)
        )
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
    // T2916: carry the template's stored fps (presets hardcode 30;
    // a future non-30 template must not lie in the status line).
    let spec = match template.id {
        "builtin-quote-card" => NewProjectSpec::square(),
        "builtin-tiktok-promo"
        | "builtin-instagram-reel"
        | "builtin-youtube-shorts"
        | "builtin-product-promo"
        | "builtin-countdown" => NewProjectSpec::vertical(),
        "builtin-youtube-intro" | "builtin-lower-third" | "builtin-slideshow" => {
            NewProjectSpec::horizontal()
        }
        _ => match template.category {
            templates::TemplateCategory::TikTok | templates::TemplateCategory::Instagram => {
                NewProjectSpec::vertical()
            }
            templates::TemplateCategory::YouTube
            | templates::TemplateCategory::General
            | templates::TemplateCategory::All => NewProjectSpec::horizontal(),
        },
    };
    spec.with_fps(template.fps)
}

/// The [`NewProjectSpec`] for the built-in template with `id` (see
/// [`new_project_spec_for_template`]), or `None` for an unknown id.
pub fn new_project_spec_for_template_id(id: &str) -> Option<NewProjectSpec> {
    templates::template_by_id(id).map(new_project_spec_for_template)
}

// ---------------------------------------------------------------------
// Templates required-slot validation on the welcome path (T2935)
// ---------------------------------------------------------------------

/// Required-slot status of a template against a canonical filled
/// vector (T2935, from T2916's `validate_template_slots` inputs):
/// how many required slots are filled, how many slots are filled in
/// total, and the named list of required-but-blank slots (canonical
/// order, each as `"{placeholder_id} ({label})"` — the same naming
/// `validate_template_slots` uses in its error). Pure snapshot: the
/// welcome render stores one inside [`TemplateUseValidation`] when a
/// Use is blocked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSlotStatus {
    /// Required slots with a filled value.
    pub filled_required: usize,
    /// Total required slots (text plus media).
    pub required_total: usize,
    /// Filled slots overall (required plus optional).
    pub filled: usize,
    /// Total slots overall (canonical slot count).
    pub total: usize,
    /// Required-but-blank slots by name, in canonical order.
    pub missing_required: Vec<String>,
}

impl TemplateSlotStatus {
    /// Whether every required slot is filled (the gate passes).
    pub fn is_complete(&self) -> bool {
        self.missing_required.is_empty()
    }

    /// Count line, e.g. `"Required slots: 0/3 filled"`.
    pub fn summary_text(&self) -> String {
        format!(
            "Required slots: {}/{} filled",
            self.filled_required, self.required_total
        )
    }
}

/// A blocked welcome template Use (T2935): the template that was
/// refused, the exact `templates::validate_template_slots` error
/// naming its first blank required slot, and the full
/// [`TemplateSlotStatus`] (required counts plus the named missing
/// list) for the inline error rendered under the gallery. Stored in
/// [`WelcomeState::template_validation_error`]; a later successful
/// Use (or a pill change) clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateUseValidation {
    /// Id of the refused template.
    pub template_id: String,
    /// Exact `validate_template_slots` error string.
    pub error: String,
    /// Required-slot counts and named missing list at refusal time.
    pub status: TemplateSlotStatus,
}

impl TemplateUseValidation {
    /// One-line inline error text: the validation error, the
    /// required counts, and the named missing list — e.g.
    /// `"missing required placeholder 'image-1' (Photo 1) for
    /// template 'builtin-slideshow' Required slots: 0/3 filled.
    /// Missing required: image-1 (Photo 1), image-2 (Photo 2),
    /// image-3 (Photo 3)."`.
    pub fn inline_text(&self) -> String {
        let mut text = format!(
            "{} Required slots: {}/{} filled.",
            self.error, self.status.filled_required, self.status.required_total
        );
        if !self.status.missing_required.is_empty() {
            text.push_str(&format!(
                " Missing required: {}.",
                self.status.missing_required.join(", ")
            ));
        }
        text
    }
}

/// `'id' ('label')` display name for one canonical slot (T2935): both
/// parts when present, whichever one exists otherwise. Anonymous
/// legacy derived media slots carry neither and are never required,
/// so they never reach the missing list.
fn template_slot_display_name(placeholder_id: &str, label: &str) -> String {
    match (placeholder_id.is_empty(), label.is_empty()) {
        (false, false) => format!("{placeholder_id} ({label})"),
        (false, true) => placeholder_id.to_string(),
        (true, false) => label.to_string(),
        (true, true) => String::new(),
    }
}

/// Canonical `(placeholder_id, label, required)` triples of `spec`,
/// in the order `validate_template_slots`' `filled` slice parallels:
/// media slots first, then text slots (T2916). This mirrors the
/// private canonical list in `templates.rs` (explicit media slots in
/// order, or that many anonymous not-required slots for a legacy
/// derived media count, then `text_slots` in order); the tests pin
/// its required flags against `templates::template_required_flags`
/// for every builtin so the two cannot drift apart silently.
fn canonical_template_slot_names(spec: &TemplateSpec) -> Vec<(String, String, bool)> {
    let mut slots = Vec::with_capacity(templates::template_slot_count(spec));
    if spec.media_slots.is_empty() {
        for _ in 0..spec.media_placeholder_count() {
            slots.push((String::new(), String::new(), false));
        }
    } else {
        for slot in spec.media_slots {
            slots.push((
                slot.placeholder_id.to_string(),
                slot.label.to_string(),
                slot.required,
            ));
        }
    }
    for slot in spec.text_slots {
        slots.push((
            slot.placeholder_id.to_string(),
            slot.label.to_string(),
            slot.required,
        ));
    }
    slots
}

/// Build the canonical `filled` vector for `spec` (T2935): media
/// slots first (from `media_filled`, in order; a short slice's
/// missing tail and an absent slice both read as unfilled), then one
/// entry per text slot. A text slot is filled when its *resolved*
/// copy is non-blank after trimming: the provided value from
/// `placeholder_values` when present, otherwise the slot's
/// `default_text` — the web's defaults-fill-before-check rule that
/// `templates::validate_placeholder_values` documents, so an absent
/// value with a non-blank default counts as filled and a
/// present-but-blank override counts as blank. The result length is
/// `templates::template_slot_count(spec)`, parallel to
/// `templates::template_required_flags(spec)`.
///
/// Media honesty (T2935): welcome holds no media-picker form state,
/// so on the card-click path the caller passes `None` and every media
/// slot is unfilled. That is the truthful input, not a default-true:
/// the slideshow's three required photos then refuse (see
/// [`validate_welcome_template_use`]) until a media form supplies
/// real values via `media_filled`.
pub fn template_filled_vector(
    spec: &TemplateSpec,
    placeholder_values: Option<&HashMap<String, String>>,
    media_filled: Option<&[bool]>,
) -> Vec<bool> {
    let mut filled = Vec::with_capacity(templates::template_slot_count(spec));
    for index in 0..spec.media_placeholder_count() {
        filled.push(
            media_filled
                .and_then(|media| media.get(index).copied())
                .unwrap_or(false),
        );
    }
    for slot in spec.text_slots {
        let resolved = placeholder_values
            .and_then(|values| values.get(slot.placeholder_id))
            .map(|value| value.as_str())
            .unwrap_or(slot.default_text);
        filled.push(!resolved.trim().is_empty());
    }
    filled
}

/// [`template_filled_vector`] from the template preview's form state
/// (T2935): the text edits are the preview's `placeholder_values`
/// (seeded from the slots' defaults, so an untouched preview resolves
/// exactly like the absent-form path); media stays caller-supplied
/// because the preview edits text only. The welcome preview mount
/// (T2976) builds its Use gate (see
/// [`validate_welcome_template_preview_use`]) from exactly this
/// vector — via [`validate_welcome_template_use`] with the
/// preview's values and `media_filled: None`, which resolves
/// identically — and its blocked-customized status snapshot is
/// taken over this vector.
pub fn template_filled_from_preview(
    spec: &TemplateSpec,
    preview: &templates::TemplatePreviewState,
    media_filled: Option<&[bool]>,
) -> Vec<bool> {
    template_filled_vector(spec, Some(&preview.placeholder_values), media_filled)
}

/// [`TemplateSlotStatus`] of `spec` against a canonical `filled`
/// vector (T2935): required/total filled counts plus the named
/// missing-required list. A short `filled` reads its missing tail as
/// blank, exactly like `validate_template_slots`. The missing list
/// is rebuilt from the canonical slot names here (media included)
/// rather than taken from `templates::validate_placeholder_values`
/// or `missing_placeholder_values`, which cover text slots only and
/// report provided-vs-absent rather than resolved-blank.
pub fn template_slot_status(spec: &TemplateSpec, filled: &[bool]) -> TemplateSlotStatus {
    let mut status = TemplateSlotStatus {
        filled_required: 0,
        required_total: spec.required_slot_count(),
        filled: 0,
        total: templates::template_slot_count(spec),
        missing_required: Vec::new(),
    };
    for (index, (placeholder_id, label, required)) in
        canonical_template_slot_names(spec).iter().enumerate()
    {
        let is_filled = filled.get(index).copied().unwrap_or(false);
        if is_filled {
            status.filled += 1;
        }
        if *required {
            if is_filled {
                status.filled_required += 1;
            } else {
                status.missing_required.push(template_slot_display_name(
                    placeholder_id,
                    label,
                ));
            }
        }
    }
    status
}

/// Gate a welcome template Use (T2935): build the canonical filled
/// vector from the given form state (see [`template_filled_vector`])
/// and run T2916's `templates::validate_template_slots`. `Ok(id)`
/// means the caller may emit `WelcomeAction::UseTemplate(id)` as
/// before; `Err(validation)` means block — render
/// `validation.inline_text()` inline and emit no action. With both
/// form inputs absent (the pre-preview card-click path, and the
/// absent-form tests) all-text builtins pass on their defaults and
/// the slideshow refuses on its required photos; the welcome
/// preview path (T2976) instead calls
/// [`validate_welcome_template_preview_use`], which forwards the
/// preview's placeholder values here. This gates the render path
/// only: hand-built
/// `WelcomeAction::UseTemplate` values fed straight to
/// [`apply_welcome_action`] bypass it, as they bypass every other
/// welcome-side check.
pub fn validate_welcome_template_use(
    spec: &TemplateSpec,
    placeholder_values: Option<&HashMap<String, String>>,
    media_filled: Option<&[bool]>,
) -> Result<String, TemplateUseValidation> {
    let filled = template_filled_vector(spec, placeholder_values, media_filled);
    match templates::validate_template_slots(spec, &filled) {
        Ok(()) => Ok(spec.id.to_string()),
        Err(error) => Err(TemplateUseValidation {
            template_id: spec.id.to_string(),
            error,
            status: template_slot_status(spec, &filled),
        }),
    }
}

/// [`validate_welcome_template_use`] over a welcome preview's
/// edits (T2976): the preview filled vector is
/// [`template_filled_from_preview`] with media honestly unfilled
/// (`media_filled: None` — the preview state edits text only and
/// welcome holds no media picker), so the slideshow's required
/// photos refuse here exactly as they do in the modal body
/// (`templates.rs`'s own T2940 gate disables its Use button on the
/// same vector). Forwarding the preview's `placeholder_values`
/// makes [`template_filled_vector`] resolve identically to
/// [`template_filled_from_preview`].
pub fn validate_welcome_template_preview_use(
    spec: &TemplateSpec,
    preview: &templates::TemplatePreviewState,
) -> Result<String, TemplateUseValidation> {
    validate_welcome_template_use(spec, Some(&preview.placeholder_values), None)
}

/// Whether `preview` edits differ effectively from `spec`'s authored
/// defaults (T2976): any text slot whose id is present in the
/// preview's `placeholder_values` with a value different from its
/// `default_text`. Restating a default, or an unknown id (which
/// `templates::apply_placeholder_values` ignores), is not a
/// customization — mirroring that fn's no-effective-change fast
/// path, but without building (and leaking) a customized spec.
pub fn template_preview_is_customized(
    spec: &TemplateSpec,
    preview: &templates::TemplatePreviewState,
) -> bool {
    spec.text_slots.iter().any(|slot| {
        preview
            .placeholder_values
            .get(slot.placeholder_id)
            .is_some_and(|value| value != slot.default_text)
    })
}

/// An invalid customized welcome preview Use blocked with status
/// (T2976, T2935 STOP-3; retained T2982 for invalid only): the
/// template that was refused, the preview filled vector it was
/// refused on (kept so the inline paint can re-derive the status
/// through [`render_template_slot_status`]), and the
/// [`TemplateSlotStatus`] snapshot. Stored in
/// [`WelcomeState::template_preview_blocked`] and painted under
/// the gallery; no `WelcomeAction` is emitted for it, so invalid
/// edits are never silently discarded into an unedited project
/// (a *valid* customized preview instead emits
/// [`WelcomeAction::UseTemplateCustomized`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplatePreviewCustomizedBlock {
    /// Id of the template whose customized preview Use was blocked.
    pub template_id: String,
    /// Canonical filled vector of the preview at refusal time
    /// (media honestly unfilled; see [`template_filled_from_preview`]).
    pub filled: Vec<bool>,
    /// Required-slot counts and named missing list at refusal time.
    pub status: TemplateSlotStatus,
}

impl TemplatePreviewCustomizedBlock {
    /// Inline notice text: the honest
    /// [`TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT`] line, the template
    /// id, the instruction to create uncustomized and re-apply in
    /// the editor, then the required-slot status (and named missing
    /// list when any).
    pub fn notice_text(&self) -> String {
        let mut text = format!(
            "{TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT}: preview edits for template '{}' are not carried into a new project from Welcome. Create it without the preview edits, then re-apply them in the editor. {}",
            self.template_id,
            self.status.summary_text()
        );
        if self.status.missing_required.is_empty() {
            text.push('.');
        } else {
            text.push_str(&format!(
                " Missing required: {}.",
                self.status.missing_required.join(", ")
            ));
        }
        text
    }
}

/// Outcome of a welcome preview Use click (T2976; valid-customized
/// emission added T2982): emit the existing
/// [`WelcomeAction::UseTemplate`] for an *uncustomized*, valid
/// preview; emit [`WelcomeAction::UseTemplateCustomized`] for a
/// *customized*, valid preview; block an invalid uncustomized
/// preview with its [`TemplateUseValidation`]; or block an
/// invalid customized preview with its
/// [`TemplatePreviewCustomizedBlock`] status (the blocked notice
/// is kept only for invalid). See
/// [`welcome_template_preview_use_outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatePreviewUseOutcome {
    /// Uncustomized and valid: emit `WelcomeAction::UseTemplate(id)`.
    Emit(String),
    /// Customized and valid: emit
    /// `WelcomeAction::UseTemplateCustomized(spec)`, the spec
    /// clone built from the preview's placeholder values.
    EmitCustomized(TemplateSpec),
    /// Invalid and uncustomized, validation refused (blank
    /// required text, or — honestly — the slideshow's unfilled
    /// required media): emit nothing and store the validation
    /// for the inline error.
    BlockedValidation(TemplateUseValidation),
    /// Invalid but customized: emit nothing (the customized spec
    /// failed validation) and store the blocked-with-status
    /// notice.
    BlockedCustomized(TemplatePreviewCustomizedBlock),
}

/// Decide a welcome preview Use click (T2976; T2982): validate
/// ([`validate_welcome_template_preview_use`] — preview
/// placeholder values, media honestly `false`) and check
/// customization ([`template_preview_is_customized`]). A valid
/// uncustomized preview yields [`TemplatePreviewUseOutcome::Emit`]
/// and a valid customized preview yields
/// [`TemplatePreviewUseOutcome::EmitCustomized`] carrying the
/// customized spec clone (built via
/// `preview.customized_spec(spec)`, i.e.
/// `templates::apply_placeholder_values` — only on this
/// valid-customized branch, once per Use click, mirroring the
/// build `templates::show_template_preview` already returns on
/// the Use frame). An invalid preview emits nothing: an
/// uncustomized one is validation-blocked (the slideshow's
/// unfilled required media included, even though the modal's own
/// Use is disabled on the same vector) and a customized one
/// keeps the blocked-with-status notice
/// ([`TemplatePreviewUseOutcome::BlockedCustomized`] — the
/// blocked notice is kept only for invalid). Pure: mutates
/// nothing.
pub fn welcome_template_preview_use_outcome(
    spec: &TemplateSpec,
    preview: &templates::TemplatePreviewState,
) -> TemplatePreviewUseOutcome {
    let customized = template_preview_is_customized(spec, preview);
    match validate_welcome_template_preview_use(spec, preview) {
        Ok(id) if !customized => TemplatePreviewUseOutcome::Emit(id),
        Ok(_) => TemplatePreviewUseOutcome::EmitCustomized(preview.customized_spec(spec)),
        Err(validation) if customized => {
            let filled = template_filled_from_preview(spec, preview, None);
            TemplatePreviewUseOutcome::BlockedCustomized(TemplatePreviewCustomizedBlock {
                template_id: spec.id.to_string(),
                status: template_slot_status(spec, &filled),
                filled,
            })
        }
        Err(validation) => TemplatePreviewUseOutcome::BlockedValidation(validation),
    }
}

/// Paint `spec`'s required-slot status (T2935) into `ui`: the
/// [`TemplateSlotStatus::summary_text`] line plus, when any required
/// slot is blank, the named missing list. Inside the preview modal
/// this same surface is painted by `templates.rs`'s T2940 content
/// (reached via `templates::show_template_preview`); welcome paints
/// it here for its stored blocked-customized snapshot under the
/// gallery, and the gallery's inline validation error paints the
/// same counts/list from its own stored snapshot.
pub fn render_template_slot_status(ui: &mut egui::Ui, spec: &TemplateSpec, filled: &[bool]) {
    let status = template_slot_status(spec, filled);
    ui.label(egui::RichText::new(status.summary_text()).strong());
    if !status.missing_required.is_empty() {
        ui.label(format!(
            "Missing required: {}",
            status.missing_required.join(", ")
        ));
    }
}

/// Paint a stored blocked-Use validation (T2935) inline under the
/// gallery: the exact `validate_template_slots` error, the required
/// counts, and the named missing list. Presentational only — the
/// gate that produced it already withheld the action.
fn show_template_use_validation(ui: &mut egui::Ui, validation: &TemplateUseValidation) {
    ui.label(egui::RichText::new(validation.error.as_str()).strong());
    ui.label(validation.status.summary_text());
    if !validation.status.missing_required.is_empty() {
        ui.label(format!(
            "Missing required: {}",
            validation.status.missing_required.join(", ")
        ));
    }
}

/// Paint a stored blocked-customized preview Use (T2976) inline
/// under the gallery: the honest
/// [`TemplatePreviewCustomizedBlock::notice_text`] line plus the
/// required-slot status re-derived through
/// [`render_template_slot_status`] from the stored filled vector
/// (falling back to the stored snapshot's own lines for a template
/// id that no longer resolves). Presentational only — the outcome
/// gate already withheld the action.
fn show_template_preview_customized_block(
    ui: &mut egui::Ui,
    block: &TemplatePreviewCustomizedBlock,
) {
    ui.label(egui::RichText::new(block.notice_text()).strong());
    match templates::template_by_id(&block.template_id) {
        Some(spec) => render_template_slot_status(ui, spec, &block.filled),
        None => {
            ui.label(block.status.summary_text());
            if !block.status.missing_required.is_empty() {
                ui.label(format!(
                    "Missing required: {}",
                    block.status.missing_required.join(", ")
                ));
            }
        }
    }
}

/// Mount the welcome-owned template preview modal for this frame
/// (T2976) and resolve a Use click into a [`WelcomeAction`]:
/// `templates::show_template_preview` (the public wrapper around
/// `templates.rs`'s private preview content) paints the centred
/// modal while [`WelcomeState::template_preview`] is open — its
/// body already gates its Use button on the same preview filled
/// vector (media honestly unfilled) and paints the T2940 status
/// with the named missing slots. A returned customized spec means
/// Use was clicked this frame (`templates.rs` has already closed
/// the preview and retained the placeholder values); the outcome
/// is then recomputed from those retained values by
/// [`welcome_template_preview_use_outcome`] — an uncustomized
/// valid preview emits [`WelcomeAction::UseTemplate`], a
/// customized valid preview emits
/// [`WelcomeAction::UseTemplateCustomized`] (T2982), a
/// validation-refused uncustomized one stores its
/// [`WelcomeState::template_validation_error`], and an invalid
/// customized one stores its
/// [`WelcomeState::template_preview_blocked`] notice. A
/// Close/Cancel (window close box or Close button) also
/// lands here with the preview newly closed and no customized
/// spec: the edits are discarded by resetting the preview state
/// ([`WelcomeState::close_template_preview`]). While the preview
/// stays open with no click, nothing is emitted or stored.
/// `ui` is used only for its context (the modal centres on screen
/// regardless of the calling panel), so the mount runs after the
/// page layout closure like the other deferred effects.
fn show_welcome_template_preview(ui: &mut egui::Ui, state: &mut WelcomeState) -> WelcomeAction {
    if !state.template_preview.is_open() {
        return WelcomeAction::None;
    }
    let Some(spec) = state.template_preview_spec() else {
        // Open with no (resolvable) template id: hand-staged state
        // only — the gallery-armed path always sets a builtin id.
        // Close rather than paint a modal for nothing.
        state.close_template_preview();
        return WelcomeAction::None;
    };
    let Some(_customized) = templates::show_template_preview(ui, spec, &mut state.template_preview)
    else {
        if !state.template_preview.is_open() {
            // Cancel/Close this frame: discard the edits.
            state.close_template_preview();
        }
        return WelcomeAction::None;
    };
    // Use clicked: `templates.rs` closed the preview but retained
    // the placeholder values, so the outcome gate below reads the
    // same edits the returned customized spec was built from.
    match welcome_template_preview_use_outcome(spec, &state.template_preview) {
        TemplatePreviewUseOutcome::Emit(id) => {
            state.template_validation_error = None;
            state.template_preview_blocked = None;
            state.close_template_preview();
            WelcomeAction::UseTemplate(id)
        }
        TemplatePreviewUseOutcome::EmitCustomized(customized) => {
            state.template_validation_error = None;
            state.template_preview_blocked = None;
            state.close_template_preview();
            WelcomeAction::UseTemplateCustomized(customized)
        }
        TemplatePreviewUseOutcome::BlockedValidation(validation) => {
            state.template_validation_error = Some(validation);
            state.close_template_preview();
            WelcomeAction::None
        }
        TemplatePreviewUseOutcome::BlockedCustomized(block) => {
            state.template_preview_blocked = Some(block);
            state.close_template_preview();
            WelcomeAction::None
        }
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
/// * `UseTemplate(id)` fills `project` with
///   `DefaultProjectState::for_template_id(&id)` (the spec derived
///   from that template, default tracks, id remembered) and switches
///   to the editor. An unknown id changes nothing — no project is
///   created and the screen stays put: the gallery only emits
///   built-in ids, so this only fires for hand-built actions.
/// * `UseTemplateCustomized(spec)` (T2982) fills `project` with
///   `DefaultProjectState::for_template(&spec)` (the spec derived
///   from the customized spec, default tracks, its id remembered)
///   and switches to the editor. The app shell additionally
///   stashes/builds from the customized spec itself (see
///   [`WelcomeAction::UseTemplateCustomized`]); this arm only
///   seeds the intermediate default state.
/// * `PinToggle(path)` changes nothing here and returns `None`:
///   a notification that the welcome render already toggled
///   [`WelcomeState::pinned`] for `path` (this fn has no
///   `WelcomeState` slot to toggle). The screen stays on welcome
///   and `project` is untouched; persisting the pin is the app
///   shell's job on receipt (see [`WelcomeAction::PinToggle`]).
/// * `BrowseProject` changes nothing here and returns `None`:
///   a request for the app shell to show its native open dialog
///   (see [`WelcomeAction::BrowseProject`] for the follow-up
///   snippet); the screen stays on welcome and `project` is
///   untouched until the shell opens the picked path.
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
        WelcomeAction::UseTemplateCustomized(spec) => {
            *project = Some(DefaultProjectState::for_template(&spec));
            *screen = AppScreen::Editor;
            None
        }
        WelcomeAction::PinToggle(_) => None,
        WelcomeAction::BrowseProject => None,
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
    /// Modification time, or `UNIX_EPOCH` when unknown. Sorting
    /// ([`sort_recents`] / [`sort_recent_projects`]) does not rely
    /// on this fallback: it treats `None` explicitly, so undated
    /// projects sort last even behind pre-epoch timestamps.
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

/// Fallback display name for a recent project whose path yields no
/// usable file name (see [`recent_display_name`]).
pub const UNTITLED_PROJECT_DISPLAY_NAME: &str = "Untitled project";

/// Display name derived from a recent project's path (T1798): the
/// lossy, trimmed [`Path::file_stem`]. Using the stem means only the
/// trailing extension is removed — for a project file that is
/// `.oreel`, and earlier dots survive (`my.film.oreel` ->
/// `my.film`) — whatever the extension is; a name with no extension
/// displays whole. When the stem is empty after trimming, the
/// trimmed, lossy full file name is used instead (a dotfile such as
/// `.oreel` displays as `.oreel`). When the path has no file name at
/// all (a root or empty path), the result is
/// [`UNTITLED_PROJECT_DISPLAY_NAME`]. Pure: no filesystem access, and
/// non-UTF-8 components are replaced lossily rather than panicking.
pub fn recent_display_name(path: &Path) -> String {
    if let Some(stem) = path.file_stem() {
        let stem = stem.to_string_lossy();
        let stem = stem.trim();
        if !stem.is_empty() {
            return stem.to_string();
        }
    }
    if let Some(file_name) = path.file_name() {
        let file_name = file_name.to_string_lossy();
        let file_name = file_name.trim();
        if !file_name.is_empty() {
            return file_name.to_string();
        }
    }
    UNTITLED_PROJECT_DISPLAY_NAME.to_string()
}

/// Display name for a recent-project entry (T1798): the trimmed
/// [`RecentProject::name`] when it is non-empty — verbatim apart from
/// trimming, so a scanned name keeps its `.oreel` suffix — otherwise
/// [`recent_display_name`] applied to [`RecentProject::path`].
pub fn recent_display_name_for(entry: &RecentProject) -> String {
    let name = entry.name.trim();
    if !name.is_empty() {
        return name.to_string();
    }
    recent_display_name(&entry.path)
}

/// Sort newest-first by modification time (descending). Projects
/// with a reported time always precede projects whose `modified` is
/// `None` (missing/unreadable on disk): `None` sorts last explicitly
/// rather than via an `UNIX_EPOCH` fallback, so even a pre-epoch
/// timestamp still ranks ahead of an undated project. Equal times
/// (including two `None`s) fall back to path, then name, so the
/// order is deterministic. This is ordering only — it neither
/// de-duplicates nor caps; see [`sort_recents`] for the full
/// pipeline [`scan_recent_projects_in_dir`] applies.
pub fn sort_recent_projects(projects: &mut [RecentProject]) {
    projects.sort_by(|a, b| {
        let by_modified = match (a.modified, b.modified) {
            (Some(a_time), Some(b_time)) => b_time.cmp(&a_time),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        by_modified
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Remove every later entry whose path duplicates an earlier one,
/// keeping the first occurrence in the list's current order and
/// preserving the relative order of the survivors. Returns how many
/// entries were removed. Matching is plain [`Path`] equality — the
/// same rule as [`remove_recent_project`] / [`touch_recent_project`]:
/// no canonicalisation or case-folding, so differently-spelled
/// paths to the same file (relative vs. absolute, `.`/`..` segments,
/// differing case) are *not* de-duplicated. Callers that sort first
/// (see [`sort_recents`]) therefore keep the newest copy of a path.
pub fn dedupe_recent_projects(projects: &mut Vec<RecentProject>) -> usize {
    let before = projects.len();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    projects.retain(|project| seen.insert(project.path.clone()));
    before - projects.len()
}

/// Canonical ordering for a displayed recent-projects list: sort
/// newest-first (see [`sort_recent_projects`]), de-duplicate by
/// path keeping the first — i.e. newest, after the sort — copy of
/// each path (see [`dedupe_recent_projects`]), then truncate to
/// [`MAX_RECENT_PROJECTS`] entries, dropping the oldest tail.
/// De-duplication runs before truncation so duplicate copies do
/// not waste a capped slot. Pure: no filesystem access, so it can
/// be tested with hand-built [`RecentProject`] literals;
/// [`scan_recent_projects_in_dir`] feeds its results through here.
pub fn sort_recents(projects: &mut Vec<RecentProject>) {
    sort_recent_projects(projects);
    dedupe_recent_projects(projects);
    projects.truncate(MAX_RECENT_PROJECTS);
}

/// Scan `dir` for `*.oreel` files (case-insensitive, files only),
/// newest first. Each file's modification time comes from the
/// metadata already read off its directory entry (`None` when the
/// filesystem does not report one, which sorts last). The result
/// goes through [`sort_recents`]: de-duplicated by plain [`Path`]
/// equality (a directory scan normally yields each path once, so
/// this is defensive) and capped at [`MAX_RECENT_PROJECTS`]. A
/// missing or unreadable directory yields an empty list rather
/// than an error.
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

    sort_recents(&mut projects);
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
/// with duplicate entries — which a scan de-duplicates away — is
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
/// The list is then truncated to [`MAX_RECENT_PROJECTS`] entries,
/// dropping any tail beyond the cap — including excess left behind
/// by a hand-built list that was already over the cap — so a touch
/// can never grow the displayed list past the cap. (Touching an
/// already-listed path at the cap keeps the length unchanged;
/// touching a new path into a full list evicts the oldest entry.)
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
    list.truncate(MAX_RECENT_PROJECTS);
}

/// Whether `project` matches the already-trimmed, already-lowercased
/// non-empty `needle`: a substring match against the project
/// [`RecentProject::name`], the file name of [`RecentProject::path`],
/// or the full path string, each lowercased first (see
/// [`filter_recents`]). The three haystacks are checked separately
/// because a hand-built entry's `name` need not equal its path's
/// file name.
fn recent_matches_query(project: &RecentProject, needle: &str) -> bool {
    if project.name.to_lowercase().contains(needle) {
        return true;
    }
    if let Some(file_name) = project.path.file_name() {
        if file_name.to_string_lossy().to_lowercase().contains(needle) {
            return true;
        }
    }
    project.path.to_string_lossy().to_lowercase().contains(needle)
}

/// Indices into `recents` of the projects matching `query` (see
/// [`filter_recents`] for the match rules), in list order. This is
/// the mapping the welcome panel renders through: a visible row's
/// position in the returned `Vec` is *not* its identity — the index
/// itself is, so [`WelcomeState::selected`] and the row actions,
/// which index the full list, keep their meaning when a filter is
/// active. A blank (after trimming) query matches every project, so
/// the result is `0..recents.len()`.
pub fn filtered_recent_indices(recents: &[RecentProject], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return (0..recents.len()).collect();
    }
    recents
        .iter()
        .enumerate()
        .filter_map(|(index, project)| recent_matches_query(project, &needle).then_some(index))
        .collect()
}

/// Clone the projects in `recents` matching `query`, in list order:
/// a trimmed, lowercased substring match against each project's
/// [`RecentProject::name`], the file name of its
/// [`RecentProject::path`], or its full path string (so a directory
/// component such as `"archive"` finds projects under it even when
/// neither the name nor the file name contains the query). Matching
/// is case-insensitive but is otherwise a plain substring test — no
/// tokenising — and a blank (after trimming) query matches every
/// project. Pure and view-only: `recents` is never mutated, and the
/// selection semantics of [`WelcomeState::selected`] are unaffected
/// (see [`filtered_recent_indices`] for the index-preserving form
/// the panel renders through).
pub fn filter_recents(recents: &[RecentProject], query: &str) -> Vec<RecentProject> {
    filtered_recent_indices(recents, query)
        .into_iter()
        .map(|index| recents[index].clone())
        .collect()
}

/// Whether the recents header shows its Clear button (T2449):
/// `true` only for a query that is non-blank after trimming — the
/// same blank-after-trim rule [`filter_recents`] applies (a
/// whitespace-only query already matches every project, so there
/// is nothing to clear) and the media-pool filter's Clear
/// condition (`filter_query.trim()` non-empty, T2231). Pure:
/// mutates nothing. The predicate is deliberately query-only:
/// the search field is disabled while the list is empty (T2252),
/// so in the normal flow a non-blank query could only have been
/// typed against a non-empty list.
pub fn show_recents_clear(query: &str) -> bool {
    !query.trim().is_empty()
}

/// Cap a templates-search query at
/// [`MAX_TEMPLATE_SEARCH_QUERY_CHARS`] characters (counted in
/// `char`s, so the cut always lands on a char boundary): the
/// stored [`WelcomeState::templates_query`] keeps the user's typed
/// case and spacing verbatim while editing — like
/// [`WelcomeState::recents_query`] and the media pool's
/// `filter_query` (T875/T1360), since trimming/lowercasing the
/// stored string per keystroke would eat a trailing space
/// mid-query and fight the cursor — so only the length is bounded
/// here, at store-back time in `show_welcome_with_thumb_loader`.
/// The match needle is sanitized separately by
/// [`sanitize_template_query`]. Pure: mutates nothing.
pub fn cap_template_search_query(query: &str) -> String {
    query
        .chars()
        .take(MAX_TEMPLATE_SEARCH_QUERY_CHARS)
        .collect()
}

/// Sanitize a templates-search query into the match needle
/// [`filter_template_summaries`] applies (T2942): trim, lowercase,
/// then cap at [`MAX_TEMPLATE_SEARCH_QUERY_CHARS`] characters (the
/// cap runs on the sanitized text, so lowercasing cannot push it
/// past the bound). A blank-after-trim query sanitizes to `""`,
/// which matches every template under the active pill (see
/// [`filter_template_summaries`]). Pure.
pub fn sanitize_template_query(query: &str) -> String {
    cap_template_search_query(&query.trim().to_lowercase())
}

/// Whether `summary` matches the already-sanitized non-empty
/// `needle`: a substring test against the summary's name, id, or
/// category label, each lowercased first (see
/// [`filter_template_summaries`]).
fn template_summary_matches_query(summary: &templates::TemplateSummary, needle: &str) -> bool {
    summary.name.to_lowercase().contains(needle)
        || summary.id.to_lowercase().contains(needle)
        || summary.category.label().to_lowercase().contains(needle)
}

/// Clone the summaries matching BOTH `category` and `query`, in
/// list order (T2942): `category` uses
/// [`templates::TemplateCategory::matches`] semantics (`All`
/// matches every category — the gallery pill AND the search text
/// must both pass), and `query` is sanitized by
/// [`sanitize_template_query`] (trim/lowercase/cap) into a plain
/// substring test against each summary's name, id, and category
/// label (`"TikTok"`, `"YouTube"`, …). A blank-after-sanitize
/// query matches every summary under the pill, so query `""` with
/// pill `All` returns the whole list. Pure and view-only:
/// `summaries` is never mutated.
///
/// This is the welcome search semantics: narrower than
/// `templates::filter_templates` (which also matches
/// description/source-category/tags and drives the cards the
/// gallery paints via `show_templates_gallery_with_search_visibility`
/// with its internal search row hidden, T3003), so a
/// description/tag-only term finds nothing here — the welcome
/// panel paints [`no_matching_templates_text`] for that case
/// instead of the gallery.
pub fn filter_template_summaries(
    summaries: &[templates::TemplateSummary],
    query: &str,
    category: templates::TemplateCategory,
) -> Vec<templates::TemplateSummary> {
    let needle = sanitize_template_query(query);
    summaries
        .iter()
        .filter(|summary| {
            category.matches(summary.category)
                && (needle.is_empty() || template_summary_matches_query(summary, &needle))
        })
        .cloned()
        .collect()
}

/// Whether the templates search field shows its Clear button
/// (T2942): `true` only for a query that is non-blank after
/// trimming — the same blank-after-trim rule as
/// [`show_recents_clear`] (T2449), itself mirroring the media
/// pool's T2231 Clear for a non-blank `filter_query`
/// (`media_pool.rs`): a whitespace-only query already matches
/// everything, so there is nothing to clear. Pure: mutates
/// nothing.
pub fn show_templates_clear(query: &str) -> bool {
    !query.trim().is_empty()
}

/// Honest empty-result line for a templates search with no matches
/// (T2942): `Some("No templates match \"<query>\"")` exactly when
/// `query` is non-blank after trimming, with the trimmed query
/// verbatim (case preserved for display; matching itself is
/// case-insensitive via [`sanitize_template_query`]); `None` for a
/// blank query, which matches everything under the pill — an empty
/// grid then is the category case
/// ([`NO_TEMPLATES_IN_CATEGORY_TEXT`]), not a search case. Same
/// text as `templates::gallery_empty_search_label`, repeated here
/// because the welcome panel paints this line itself when it
/// skips the gallery viewport on an empty
/// [`filter_template_summaries`] result. Pure.
pub fn no_matching_templates_text(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("No templates match \"{trimmed}\""))
    }
}

/// Next selection for the recents list after moving by `delta` rows
/// over a list of `len` entries (T989 keyboard navigation: the
/// welcome panel feeds `+1` for `ArrowDown` and `-1` for
/// `ArrowUp`).
///
/// CLAMP, no wrap: the result is clamped into `0..len`, so moving
/// down from the last row stays on the last row and moving up from
/// the first row stays on the first row — the selection never
/// wraps around to the other end. `delta` may be any `i32`
/// (magnitudes past either edge clamp to that edge).
///
/// From no selection (`current == None`) the direction alone picks
/// an end row: any positive `delta` selects `Some(0)` and any
/// negative `delta` selects `Some(len - 1)`; `delta == 0` keeps
/// `None` (no direction was entered). An empty list (`len == 0`)
/// always yields `None`, whatever `current` / `delta` were.
///
/// A stale out-of-bounds `current` (hand-built state, or a list
/// that just shrank) is clamped the same way: the final clamp
/// brings every non-empty result back into `0..len`.
///
/// This indexes the *full* recents list, exactly like
/// [`WelcomeState::selected`]: the T875 search filter only changes
/// which rows are rendered, so keyboard navigation moves the
/// selection through hidden rows too and never consults
/// [`filtered_recent_indices`]. Callers that instead want to step
/// only through the rendered rows should use
/// [`move_recents_selection`], which moves over the
/// pinned-first, filtered view.
pub fn move_recent_selection(current: Option<usize>, len: usize, delta: i32) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = (len - 1) as i128;
    let next = match current {
        None => {
            if delta > 0 {
                0
            } else if delta < 0 {
                last
            } else {
                return None;
            }
        }
        // i128 so a huge stale index plus a large delta cannot
        // overflow before the clamp.
        Some(index) => (index as i128 + delta as i128).clamp(0, last),
    };
    Some(next as usize)
}

/// Move the recents selection by `delta` rendered rows, over the
/// *visible* rows only: the pinned-first order filtered by
/// [`WelcomeState::recents_query`] (see
/// [`WelcomeState::visible_ordered_recent_indices`]). Sets
/// [`WelcomeState::selected`] to the full-list index of the row
/// landed on and returns that same value.
///
/// Unlike [`move_recent_selection`] — the full-list helper the
/// welcome panel's T989 keyboard navigation uses, which steps
/// through hidden rows too — this helper finds the current
/// full-list [`WelcomeState::selected`] index's *position* in the
/// visible list, moves that position by `delta`, and maps the
/// result back through the visible list. So under a filter (or a
/// non-empty pin list) a `+1` step lands on the next rendered row,
/// skipping hidden full-list rows, and the returned/stored index
/// still indexes the full [`WelcomeState::recent`] list.
///
/// CLAMP, no wrap: the visible position is clamped into the
/// visible list, so moving past either rendered end stays on that
/// end row instead of wrapping to the other end.
///
/// No visible entries (an empty `recent`, or a query matching
/// nothing) always clears the selection:
/// [`WelcomeState::selected`] becomes `None` and `None` is
/// returned, whatever `delta` was.
///
/// When the current selection has no visible position — no
/// selection (`None`), a selection the filter hides, or a stale
/// out-of-bounds index — the direction alone picks an end row:
/// any positive `delta` selects the first visible row and any
/// negative `delta` selects the last visible row (however large
/// the magnitude; it does not then step further into the list).
/// This mirrors the `None` start of [`move_recent_selection`],
/// applied to the visible position. A `delta` of `0` is a no-op in
/// that case: the selection is left exactly as it was (still
/// `None`, hidden, or stale) and that unchanged value is returned;
/// with a visible selection, `delta == 0` likewise keeps it. (The
/// empty-visible case above is the one exception: it clears.)
///
/// Pure and view-only apart from `selected`: `recent`, `pinned`
/// and `recents_query` are never mutated.
pub fn move_recents_selection(state: &mut WelcomeState, delta: i32) -> Option<usize> {
    let visible = state.visible_ordered_recent_indices();
    if visible.is_empty() {
        state.selected = None;
        return None;
    }
    let current_position = state
        .selected
        .and_then(|selected| visible.iter().position(|&index| index == selected));
    // Reuse the full-list clamp on the *visible position*: `None`
    // here means no visible position (no/hidden/stale selection),
    // so the direction picks an end row, exactly as documented.
    let next_position = match move_recent_selection(current_position, visible.len(), delta) {
        Some(position) => position,
        // Only reachable for `delta == 0` with no visible position
        // (a non-empty list yields a row for every other case):
        // a zero move is a no-op, so return the untouched selection.
        None => return state.selected,
    };
    let next = visible[next_position];
    state.selected = Some(next);
    Some(next)
}

/// Select the first visible recents row (see
/// [`WelcomeState::visible_ordered_recent_indices`]: pinned-first,
/// filtered by [`WelcomeState::recents_query`]): sets
/// [`WelcomeState::selected`] to that row's full-list index and
/// returns it. With no visible entries the selection is cleared
/// to `None` and `None` is returned.
pub fn select_first_visible(state: &mut WelcomeState) -> Option<usize> {
    let first = state.visible_ordered_recent_indices().first().copied();
    state.selected = first;
    first
}

/// Select the last visible recents row (see
/// [`WelcomeState::visible_ordered_recent_indices`]: pinned-first,
/// filtered by [`WelcomeState::recents_query`]): sets
/// [`WelcomeState::selected`] to that row's full-list index and
/// returns it. With no visible entries the selection is cleared
/// to `None` and `None` is returned.
pub fn select_last_visible(state: &mut WelcomeState) -> Option<usize> {
    let last = state.visible_ordered_recent_indices().last().copied();
    state.selected = last;
    last
}

/// Whether [`WelcomeState::selected`] currently points at a
/// visible row: `true` only when a selection exists and its
/// full-list index appears in
/// [`WelcomeState::visible_ordered_recent_indices`] (pinned-first,
/// filtered by [`WelcomeState::recents_query`]). `false` for no
/// selection, for a selection the current query hides, and for a
/// stale out-of-bounds selection. Pure: mutates nothing.
pub fn recents_selection_is_visible(state: &WelcomeState) -> bool {
    match state.selected {
        Some(selected) => state
            .visible_ordered_recent_indices()
            .iter()
            .any(|&index| index == selected),
        None => false,
    }
}

/// Number of recents rows currently rendered: the length of
/// [`WelcomeState::visible_ordered_recent_indices`] (pinned-first,
/// filtered by [`WelcomeState::recents_query`]). A blank query
/// counts every entry in [`WelcomeState::recent`]; a query hides
/// the entries it does not match (see [`hidden_recent_count`]).
/// Pure: mutates nothing.
pub fn visible_recent_count(state: &WelcomeState) -> usize {
    state.visible_ordered_recent_indices().len()
}

/// Number of entries in [`WelcomeState::recent`] hidden by the
/// current [`WelcomeState::recents_query`] filter:
/// `recent.len()` saturating-subtracting [`visible_recent_count`]
/// (saturating so an inconsistent visible count can never
/// underflow). Zero whenever the query matches everything,
/// including a blank query. Pure: mutates nothing.
pub fn hidden_recent_count(state: &WelcomeState) -> usize {
    state.recent.len().saturating_sub(visible_recent_count(state))
}

/// Move the entry at `from` in [`WelcomeState::recent`] to index
/// `to` (T1871 manual reorder): the entry is removed at `from` and
/// inserted at `to`, so it ends up at `to` and every entry between
/// the two indices shifts by one toward `from`, preserving the
/// relative order of all other entries. For example, on
/// `[a, b, c, d]` moving `0 -> 2` yields `[b, c, a, d]`, and
/// moving `3 -> 1` yields `[a, d, b, c]`. Pure and in-memory only:
/// no filesystem access, nothing is truncated, de-duplicated, or
/// re-sorted, and a later rescan ([`WelcomeState::refresh`] /
/// [`WelcomeState::poll_scan`]) replaces `recent` wholesale, so
/// persisting a manual order across scans/sessions is the
/// caller's job (as for [`touch_recent_project`]).
///
/// Returns `true` when the move was applied — and also for the
/// in-bounds `from == to` no-op, which changes nothing but reports
/// success because the entry is already at its destination.
/// Returns `false`, leaving `recent`,
/// [`WelcomeState::selected`], and [`WelcomeState::pinned`] all
/// untouched, when either index is out of bounds
/// (`from >= recent.len()` or `to >= recent.len()`); the bounds
/// check runs first, so even `0 -> 0` on an empty list is `false`.
///
/// Selection remap: [`WelcomeState::selected`] indexes the full
/// list, so it is remapped to keep pointing at the same project:
/// `Some(from)` (the moved entry was selected) becomes `Some(to)`;
/// a selection strictly between the two indices shifts by one
/// relative to the move (`from < to`: `selected - 1` for
/// `from < selected <= to`; `to < from`: `selected + 1` for
/// `to <= selected < from`); any other selection is outside the
/// shifted range and keeps its index, as does `None`. A stale
/// out-of-bounds selection is likewise left exactly as it was (it
/// cannot fall in the in-bounds remap ranges above) rather than
/// being clamped here.
///
/// [`WelcomeState::pinned`] is never mutated: pin membership and
/// pin order are independent path state, so a moved pinned project
/// stays pinned in its original pin position and
/// [`WelcomeState::ordered_recents`] still renders pinned rows
/// first — only the unpinned rows follow the new `recent` order.
pub fn move_recent_project(state: &mut WelcomeState, from: usize, to: usize) -> bool {
    if from >= state.recent.len() || to >= state.recent.len() {
        return false;
    }
    if from == to {
        return true;
    }
    let entry = state.recent.remove(from);
    state.recent.insert(to, entry);
    if let Some(selected) = state.selected {
        state.selected = Some(if selected == from {
            to
        } else if from < to && selected > from && selected <= to {
            selected - 1
        } else if to < from && selected >= to && selected < from {
            selected + 1
        } else {
            selected
        });
    }
    true
}

/// Move the first entry in [`WelcomeState::recent`] whose path
/// equals `path` to index `to` ([`move_recent_project`]): the
/// by-path twin of the index form, for row actions that carry a
/// path rather than a full-list index.
///
/// Matching is plain [`Path`] equality, as in
/// [`remove_recent_project`] — no canonicalisation or
/// case-folding — and with duplicate paths the *first* match is
/// the one moved (use [`move_recent_project`] directly to move a
/// later duplicate by index). An unknown path returns `false` and
/// leaves the state untouched; a known path delegates entirely,
/// so an out-of-bounds `to` is likewise `false`/untouched, moving
/// the already-there entry (`to` equals its current index) is the
/// documented `true` no-op, and the selection/`pinned` semantics
/// are exactly [`move_recent_project`]'s.
pub fn move_recent_project_by_path(state: &mut WelcomeState, path: &Path, to: usize) -> bool {
    let Some(from) = state
        .recent
        .iter()
        .position(|project| project.path.as_path() == path)
    else {
        return false;
    };
    move_recent_project(state, from, to)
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

/// Whether the welcome screen currently has a recoverable autosave
/// to offer for some project (T842). Set by
/// [`WelcomeState::check_recovery`] from
/// [`autosave::recovery_decision`] (canonical sibling path via
/// [`project_io::autosave_path_for`]); cleared by
/// [`WelcomeState::dismiss_recovery`] /
/// [`WelcomeState::accept_recovery`]. Pure state: loading the
/// autosave on acceptance is the app shell's job.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RecoveryPrompt {
    /// No recovery on offer: no autosave, the project is newer than
    /// (or as new as) its autosave, or the offer was settled.
    #[default]
    None,
    /// A strictly newer autosave (or the only surviving copy, when
    /// the project file itself is missing) is available for
    /// `project_path`.
    Offer {
        /// Project the autosave belongs to.
        project_path: PathBuf,
        /// Autosave file to load on recovery (the
        /// [`project_io::autosave_path_for`] sibling of
        /// `project_path`).
        autosave_path: PathBuf,
        /// Autosave mtime, epoch milliseconds, as reported by
        /// [`autosave::RecoveryDecision::Prompt`].
        autosave_mtime: u64,
    },
}

impl RecoveryPrompt {
    pub fn is_offer(&self) -> bool {
        matches!(self, Self::Offer { .. })
    }

    /// Autosave path of an offer, if any.
    pub fn autosave_path(&self) -> Option<&Path> {
        match self {
            Self::Offer { autosave_path, .. } => Some(autosave_path),
            Self::None => None,
        }
    }
}

/// Map an [`autosave::RecoveryDecision`] for `project_path` onto the
/// welcome-side [`RecoveryPrompt`]: `Prompt` becomes
/// [`RecoveryPrompt::Offer`] (its `project_mtime` is dropped — the
/// offer only carries the autosave mtime), and every other decision
/// (`UseProject` / `NoAutosave`) becomes [`RecoveryPrompt::None`].
/// Pure: the filesystem read lives in
/// [`WelcomeState::check_recovery`].
pub fn recovery_prompt_for_decision(
    project_path: &Path,
    decision: autosave::RecoveryDecision,
) -> RecoveryPrompt {
    match decision {
        autosave::RecoveryDecision::Prompt {
            autosave_path,
            autosave_mtime,
            ..
        } => RecoveryPrompt::Offer {
            project_path: project_path.to_path_buf(),
            autosave_path,
            autosave_mtime,
        },
        autosave::RecoveryDecision::UseProject | autosave::RecoveryDecision::NoAutosave => {
            RecoveryPrompt::None
        }
    }
}

/// Format an autosave mtime (epoch milliseconds, as carried by
/// [`RecoveryPrompt::Offer`]) as UTC `"YYYY-MM-DD HH:MM:SS"`
/// (second precision; any sub-second remainder is truncated by
/// [`format_mtime`]), or `None` when there is no usable time
/// (T2886).
///
/// This mirrors the app status line's handling in `app.rs`
/// (`recovered_autosave_status`, T2705) exactly — `0` counts as
/// unset and an unrepresentable time is omitted, rather than
/// inventing a 1970 date — while reusing this module's own
/// [`format_mtime`] instead of duplicating its civil-date
/// conversion (or importing `app`, which already imports this
/// module, so that would be a cycle; `autosave.rs` would be the
/// other shared home, but the UTC formatter already lives here
/// and `app.rs` consumes it from here).
pub fn format_autosave_mtime(autosave_mtime_ms: u64) -> Option<String> {
    if autosave_mtime_ms == 0 {
        return None;
    }
    UNIX_EPOCH
        .checked_add(Duration::from_millis(autosave_mtime_ms))
        .map(format_mtime)
}

/// Heading text of the crash-recovery banner for an offer whose
/// autosave mtime is `autosave_mtime_ms` (epoch milliseconds,
/// see [`format_autosave_mtime`]): [`RECOVERY_BANNER_TEXT`] with
/// `" · saved YYYY-MM-DD HH:MM:SS"` appended when the mtime is
/// usable, and [`RECOVERY_BANNER_TEXT`] exactly when it is not —
/// so a zero/unrepresentable mtime renders as before, with no
/// invented 1970 timestamp (T2886). The autosave path itself is
/// still rendered on its own line by `show_welcome*`, unchanged.
pub fn recovery_banner_text(autosave_mtime_ms: u64) -> String {
    match format_autosave_mtime(autosave_mtime_ms) {
        Some(saved) => format!("{RECOVERY_BANNER_TEXT} · saved {saved}"),
        None => RECOVERY_BANNER_TEXT.to_string(),
    }
}

/// One-line summary of a recovered (autosave-loaded) project for
/// the crash-recovery banner (T1845):
/// `"{n} clips · {duration} · saved {when}"`, e.g.
/// `"3 clips · 1m 30s · saved 2024-01-01 00:00:00"`. Pure: the
/// caller loads the autosave itself (e.g. via
/// [`autosave::load_autosave_project`], which returns the typed
/// [`model::ProjectFile`] this takes) and passes the result here.
///
/// Adapted to the fields [`model::ProjectFile`] actually carries:
///
/// * `n` is the clip count summed over every track of
///   `project.project.timeline` ([`model::Track::clip_count`]);
///   `1` renders singular (`"1 clip"`).
/// * `{duration}` is the stored [`model::Timeline::duration`]
///   field (seconds; not derived from clip ends), sanitized —
///   non-finite or negative values become `0` — rounded to whole
///   seconds and formatted with
///   [`templates::format_duration_secs`] (`"45s"`, `"1m 30s"`).
/// * `{when}` is `project.project.modified_at` (epoch
///   milliseconds) formatted with [`format_mtime`] (UTC
///   `"YYYY-MM-DD HH:MM:SS"`). A non-positive `modified_at`
///   counts as unset: the whole `· saved …` segment is then
///   omitted rather than inventing a date.
///
/// Fallback: a project with zero clips in total returns
/// [`RECOVERY_NO_CLIPS_TEXT`] (`"No clips yet"`) exactly,
/// whatever its stored duration or `modified_at`.
pub fn recovery_summary(project: &model::ProjectFile) -> String {
    let timeline = &project.project.timeline;
    let clip_count: usize = timeline
        .tracks
        .iter()
        .map(model::Track::clip_count)
        .sum();
    if clip_count == 0 {
        return RECOVERY_NO_CLIPS_TEXT.to_string();
    }
    let duration_secs: u32 = if timeline.duration.is_finite() && timeline.duration > 0.0 {
        timeline.duration.round() as u32
    } else {
        0
    };
    let clips = if clip_count == 1 {
        "1 clip".to_string()
    } else {
        format!("{clip_count} clips")
    };
    let duration = templates::format_duration_secs(duration_secs);
    let saved = if project.project.modified_at > 0 {
        UNIX_EPOCH
            .checked_add(Duration::from_millis(
                project.project.modified_at as u64,
            ))
            .map(|time| format!(" · saved {}", format_mtime(time)))
    } else {
        None
    };
    match saved {
        Some(saved) => format!("{clips} · {duration}{saved}"),
        None => format!("{clips} · {duration}"),
    }
}

/// State owned by the welcome screen: the scanned recent projects,
/// the pinned recent paths (see [`WelcomeState::ordered_recents`]),
/// the recents search query filtering them (see
/// [`WelcomeState::visible_recents`]), the directory they were
/// scanned from, the selected row, the templates gallery's filter
/// pill and search query (see
/// [`WelcomeState::visible_template_summaries`]), and the
/// crash-recovery offer (plus its pending accepted path, see
/// [`WelcomeState::take_recovery_accept`]).
pub struct WelcomeState {
    /// Recent projects, newest first, de-duplicated by path and
    /// capped at [`MAX_RECENT_PROJECTS`] (see
    /// [`scan_recent_projects_in_dir`] / [`sort_recents`]).
    /// [`Self::touch_recent_project`] keeps the cap; hand-built
    /// assignments are the caller's responsibility until the next
    /// refresh/touch — and while a background scan is pending
    /// they race it: the next [`Self::poll_scan`] replaces the
    /// list wholesale. Settle the scan first ([`Self::is_scanned`])
    /// before hand-assigning fixtures.
    pub recent: Vec<RecentProject>,
    /// Pinned recent project paths, in pin order (oldest pin first),
    /// capped at [`MAX_PINNED_RECENT_PROJECTS`] by
    /// [`Self::pin`]. Pinned rows render ahead of the unpinned scan
    /// order (see [`Self::ordered_recents`]); a pinned path with no
    /// entry in `recent` (file deleted, or removed this session) is
    /// skipped by that ordering but kept here. Empty by default
    /// ([`Self::with_dir`]); the app shell seeds it from
    /// `settings.pinned_recent_projects` at construction and writes
    /// it back on a [`WelcomeAction::PinToggle`] (persisting is the
    /// shell's job — this state carries no settings dependency).
    /// Matching is plain [`Path`] equality, as everywhere in this
    /// module: no canonicalisation or case-folding.
    pub pinned: Vec<PathBuf>,
    /// Recents search query (T875): the welcome panel's search field
    /// is bound to this string, and the rendered rows are the
    /// [`Self::visible_ordered_recent_indices`] subset of `recent`
    /// (pinned-first; see [`filter_recents`] for the match rules).
    /// View-only: changing
    /// it never mutates `recent` or [`Self::selected`], which keeps
    /// indexing the full list — so the selection may point at a row
    /// the current query hides, and the panel's Open button still
    /// opens that (unchanged-semantics) selection. `""` (the
    /// default, set by [`Self::with_dir`]) shows every row.
    pub recents_query: String,
    /// Directory `recent` was scanned from; [`Self::refresh`] rescans it.
    pub projects_dir: PathBuf,
    /// Index into `recent` (the full list, even under an active
    /// T875 filter) of the highlighted row, if any. Keyboard
    /// navigation (T989) moves it with [`move_recent_selection`].
    pub selected: Option<usize>,
    /// Templates gallery state (the active category pill).
    pub templates_state: TemplatesState,
    /// Templates search query (T2942): the search field above the
    /// templates gallery is bound to this string, and the gallery
    /// paints its cards only when
    /// [`Self::visible_template_summaries`] (via
    /// [`filter_template_summaries`]: active pill AND sanitized
    /// name/id/category substring) is non-empty — an empty result
    /// paints [`no_matching_templates_text`] instead. Stored
    /// verbatim while editing (capped at
    /// [`MAX_TEMPLATE_SEARCH_QUERY_CHARS`] by
    /// [`cap_template_search_query`] at store-back, like
    /// [`Self::recents_query`]); the trim/lowercase/cap sanitize
    /// runs on the match needle, not the stored text. View-only:
    /// changing it never mutates [`Self::templates_state`]. `""`
    /// (the default, set by [`Self::with_dir`]) matches every
    /// template under whatever pill is active.
    pub templates_query: String,
    /// Last blocked template Use (T2935): the inline validation
    /// error rendered under the gallery when
    /// [`validate_welcome_template_use`] refused a template Use —
    /// its required-slot counts and named missing list ride along
    /// in the snapshot. `None` initially and after any successful
    /// Use (or pill change, which moves away from the refused
    /// card's context; opening a preview also clears it, since the
    /// modal paints its own status). The gate itself runs in the
    /// welcome preview outcome (`show_welcome_template_preview`);
    /// this slot only remembers the refusal for display.
    pub template_validation_error: Option<TemplateUseValidation>,
    /// Welcome-owned template preview state (T2976): whether the
    /// preview modal is open, which template it shows, and its
    /// editable placeholder text. Armed by a gallery card click
    /// ([`Self::open_template_preview`]) and mounted each frame by
    /// `show_welcome_template_preview` via
    /// `templates::show_template_preview`; Cancel/Close discards
    /// the edits ([`Self::close_template_preview`]). Closed with no
    /// template and no edits initially.
    pub template_preview: templates::TemplatePreviewState,
    /// Last invalid customized preview Use blocked with status
    /// (T2976; valid customized emits instead, T2982): the inline
    /// notice ([`TemplatePreviewCustomizedBlock::notice_text`],
    /// carrying [`TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT`]) plus
    /// required-slot status painted under the gallery by
    /// `show_template_preview_customized_block`. `None` initially,
    /// after a successful (uncustomized or customized) preview
    /// Use, and whenever a new preview opens. No action is
    /// emitted for a block.
    pub template_preview_blocked: Option<TemplatePreviewCustomizedBlock>,
    /// Crash-recovery offer for a project (see [`RecoveryPrompt`]);
    /// `refresh_recovery` (run by [`Self::with_dir`] and
    /// [`Self::refresh`]) and [`Self::check_recovery`] (re)set it,
    /// the banner in `show_welcome*` renders an offer, and
    /// [`Self::dismiss_recovery`] / [`Self::accept_recovery`] settle it.
    pub recovery: RecoveryPrompt,
    /// Autosave path accepted via the recovery banner's Recover
    /// button and not yet collected by the app shell; drained by
    /// [`Self::take_recovery_accept`]. Direct
    /// [`Self::accept_recovery`] calls return the path immediately
    /// and do not fill this slot.
    pub pending_recovery_accept: Option<PathBuf>,
    /// Receiver for the in-flight background recents scan (T1132):
    /// the `"openreel-welcome-scan"` thread sends its (already
    /// sorted / de-duplicated / capped) list here and
    /// [`Self::poll_scan`] applies it. `None` when no scan is in
    /// flight. Re-spawning a scan replaces (drops) the previous
    /// receiver, so a superseded thread's send fails silently and
    /// its result can never be applied. Private: a `Receiver`
    /// cannot be `Clone`d, which is why this struct no longer
    /// derives `Clone`/`PartialEq`/`Eq` (no in-crate user relied on
    /// those impls; `Debug` is manual below).
    scan_rx: Option<std::sync::mpsc::Receiver<Vec<RecentProject>>>,
    /// Generation that owns the receiver currently in
    /// [`Self::scan_rx`]. [`Self::poll_scan`] discards a result
    /// whose owning generation is not [`Self::scan_generation`]
    /// (only reachable through hand-staged receivers, since
    /// spawning always installs receiver + generation together).
    scan_rx_generation: u64,
    /// Generation of the most recently issued scan; bumped
    /// (wrapping) on every spawn so a superseded scan's result is
    /// recognisable and dropped (see [`Self::poll_scan`]).
    scan_generation: u64,
    /// Whether a background scan is currently in flight. Cleared
    /// when its result is applied, when the receiver disconnects
    /// (scan thread died without sending), or via the inline
    /// spawn-failure fallback (see module docs).
    scan_pending: bool,
}

impl std::fmt::Debug for WelcomeState {
    /// Manual `Debug` (the `mpsc::Receiver` cannot be shown
    /// meaningfully and the struct no longer derives
    /// `Clone`/`PartialEq`/`Eq`): lists the data fields and
    /// reports scan bookkeeping instead of the receiver.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WelcomeState")
            .field("recent", &self.recent)
            .field("pinned", &self.pinned)
            .field("recents_query", &self.recents_query)
            .field("projects_dir", &self.projects_dir)
            .field("selected", &self.selected)
            .field("templates_state", &self.templates_state)
            .field("templates_query", &self.templates_query)
            .field("template_validation_error", &self.template_validation_error)
            .field("template_preview", &self.template_preview)
            .field("template_preview_blocked", &self.template_preview_blocked)
            .field("recovery", &self.recovery)
            .field("pending_recovery_accept", &self.pending_recovery_accept)
            .field("scan_pending", &self.scan_pending)
            .field("scan_generation", &self.scan_generation)
            .finish_non_exhaustive()
    }
}

/// Spawn the background recents-scan thread running `scan` and
/// return the receiver its result list will arrive on (T1132
/// test seam: production passes a closure calling
/// [`scan_recent_projects_in_dir`], tests pass fakes). The thread
/// is named `"openreel-welcome-scan"` and detached (its
/// `JoinHandle` is dropped); its single send is ignored if the
/// receiver was dropped meanwhile (superseded scan, or the state
/// went away). Returns `None` only when the OS refuses the spawn —
/// callers are expected to fall back to scanning inline (see
/// `WelcomeState::begin_scan_with`).
pub(crate) fn spawn_scan_with<F>(
    scan: F,
) -> Option<std::sync::mpsc::Receiver<Vec<RecentProject>>>
where
    F: FnOnce() -> Vec<RecentProject> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<Vec<RecentProject>>();
    match std::thread::Builder::new()
        .name("openreel-welcome-scan".to_string())
        .spawn(move || {
            let _ = tx.send(scan());
        }) {
        Ok(_handle) => Some(rx),
        Err(_spawn_error) => None,
    }
}

impl WelcomeState {
    /// Start scanning [`default_projects_dir`] for recent
    /// projects in the background (see [`Self::with_dir`]).
    pub fn new() -> Self {
        Self::with_dir(default_projects_dir())
    }

    /// Start scanning `dir` for recent projects on a background
    /// thread (used by tests and embedders that manage the
    /// directory themselves). Returns before the result lands:
    /// `recent` starts empty and [`Self::is_scanned`] is `false`
    /// until [`Self::poll_scan`] (called automatically at the top
    /// of each welcome render) applies the scan — poll (or render)
    /// before reading `recent` / [`Self::selected`]. The one
    /// exception is the documented spawn-failure fallback, where
    /// the scan runs inline and the list is populated on return
    /// (see the module docs). Crash recovery is the deliberate
    /// exception to that asynchrony: `refresh_recovery` runs
    /// synchronously before the scan spawns, so a promptable
    /// autosave in `dir` is already in [`Self::recovery`] on
    /// return and the first render can show the banner before the
    /// recents land (see [`Self::refresh`]).
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        let mut state = Self {
            recent: Vec::new(),
            pinned: Vec::new(),
            recents_query: String::new(),
            projects_dir: dir.into(),
            selected: None,
            templates_state: TemplatesState::new(),
            templates_query: String::new(),
            template_validation_error: None,
            template_preview: templates::TemplatePreviewState::new(),
            template_preview_blocked: None,
            recovery: RecoveryPrompt::None,
            pending_recovery_accept: None,
            scan_rx: None,
            scan_rx_generation: 0,
            scan_generation: 0,
            scan_pending: false,
        };
        state.refresh_recovery();
        state.begin_scan();
        state
    }

    /// Rescan [`Self::projects_dir`] on a background thread. The
    /// current list stays visible (and the selection stays valid)
    /// until the new result is applied by [`Self::poll_scan`] —
    /// stale-while-revalidate; the previous rows are never
    /// cleared up front. Calling `refresh` while a scan is in
    /// flight supersedes it: the older receiver is dropped and
    /// its generation becomes stale, so only the newest result
    /// can apply (see [`Self::poll_scan`]). On application the
    /// selection is clamped exactly as the old synchronous rescan
    /// clamped it (empty → `None`; `Some(i)` → `min(i, len - 1)`;
    /// `None` → `Some(0)` when non-empty).
    ///
    /// Also re-derives the crash-recovery offer synchronously
    /// (`refresh_recovery`, the same prime [`Self::with_dir`]
    /// runs): the recents scan stays on its background thread
    /// (T1132), but recovery is only a bounded `projects_dir`
    /// listing plus [`autosave::recovery_decision`] metadata
    /// reads (mtimes only — no file contents are read), paid
    /// inline here and at prime time rather than per frame, so a
    /// newly appeared autosave is offered on return without
    /// waiting for the respawned scan to poll in. A dismissed
    /// offer is therefore re-offered by a refresh while its
    /// autosave is still promptable.
    pub fn refresh(&mut self) {
        self.refresh_recovery();
        self.begin_scan();
    }

    /// Issue a production recents scan of [`Self::projects_dir`]
    /// on the named background thread (see [`spawn_scan_with`]).
    fn begin_scan(&mut self) {
        let dir = self.projects_dir.clone();
        self.begin_scan_with(move || scan_recent_projects_in_dir(&dir));
    }

    /// Issue a recents scan running the injected `scan` closure
    /// (production passes [`scan_recent_projects_in_dir`] via
    /// [`Self::begin_scan`]; tests pass fakes). Bumps
    /// [`Self::scan_generation`] and replaces [`Self::scan_rx`],
    /// dropping any previous receiver so a superseded scan can
    /// never apply. `recent` is deliberately not cleared: the old
    /// list stays on screen until the new result polls in. If
    /// the thread spawn fails, falls back to scanning
    /// [`Self::projects_dir`] inline with
    /// [`scan_recent_projects_in_dir`] and applying the result
    /// immediately (the injected closure is dropped unused in
    /// that case — in production it *is* that function, so
    /// behaviour is identical).
    fn begin_scan_with<F>(&mut self, scan: F)
    where
        F: FnOnce() -> Vec<RecentProject> + Send + 'static,
    {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let generation = self.scan_generation;
        self.scan_rx = None;
        self.scan_rx_generation = generation;
        self.scan_pending = true;
        match spawn_scan_with(scan) {
            Some(rx) => {
                self.scan_rx = Some(rx);
            }
            None => {
                // Documented synchronous fallback: the OS refused
                // a thread, so pay the scan inline rather than
                // lose the recents list (spawn-failure edge only).
                self.scan_pending = false;
                let results = scan_recent_projects_in_dir(&self.projects_dir);
                self.apply_scan_results(results);
            }
        }
    }

    /// Whether the initial (or latest) recents scan has landed:
    /// its result was applied, its receiver disconnected, or the
    /// inline spawn-failure fallback ran. `false` only while a
    /// scan is in flight.
    pub fn is_scanned(&self) -> bool {
        self.scan_rx.is_none() && !self.scan_pending
    }

    /// Whether a background recents scan is currently in flight
    /// (see [`Self::is_scanned`]).
    pub fn is_scan_pending(&self) -> bool {
        self.scan_pending
    }

    /// Non-blocking poll of the in-flight recents scan; applies a
    /// landed result (already sorted / de-duplicated / capped by
    /// [`scan_recent_projects_in_dir`]) via
    /// `apply_scan_results`, clamping [`Self::selected`] into
    /// bounds with the `refresh` rule. Called once per frame at
    /// the top of `show_welcome_with_thumb_loader`.
    ///
    /// Outcomes: generation mismatch (the receiver was
    /// superseded / hand-staged stale) → the result is discarded
    /// and the scan settles; `Empty` → still running, receiver
    /// restored; `Disconnected` (scan thread died without
    /// sending — [`scan_recent_projects_in_dir`] itself never
    /// errors, it yields an empty list for a missing/unreadable
    /// directory) → settles with the existing list kept, so the
    /// panel can never spin on the loading placeholder forever.
    pub fn poll_scan(&mut self) {
        let Some(rx) = self.scan_rx.take() else {
            return;
        };
        if self.scan_rx_generation != self.scan_generation {
            // Stale: superseded by a newer scan. The newer scan
            // installs its own receiver + generation together, so
            // this receiver can only be a hand-staged leftover —
            // discard it and settle.
            self.scan_pending = false;
            return;
        }
        match rx.try_recv() {
            Ok(results) => {
                self.scan_pending = false;
                self.apply_scan_results(results);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.scan_rx = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.scan_pending = false;
            }
        }
    }

    /// Replace [`Self::recent`] with a landed scan result,
    /// settling the scan and clamping [`Self::selected`] with the
    /// `refresh` rule: empty → `None`; `Some(i)` → clamped into
    /// range; `None` → `Some(0)` when non-empty (so the initial
    /// load lands exactly where the old synchronous `with_dir`
    /// landed). This is index-clamping, not follow-the-project:
    /// the follow logic in [`Self::remove_recent_project`] /
    /// [`Self::touch_recent_project`] is untouched.
    fn apply_scan_results(&mut self, results: Vec<RecentProject>) {
        self.recent = results;
        self.scan_pending = false;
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

    /// The recent projects matching [`Self::recents_query`] (cloned,
    /// in list order; see [`filter_recents`]). The full list stays in
    /// [`Self::recent`]. This is the scan-order filtered view; the
    /// welcome panel renders the pinned-first twin
    /// ([`Self::visible_ordered_recent_indices`] over
    /// [`Self::ordered_recents`]), which coincides with this view
    /// whenever nothing is pinned.
    pub fn visible_recents(&self) -> Vec<RecentProject> {
        filter_recents(&self.recent, &self.recents_query)
    }

    /// The built-in template summaries matching BOTH the active
    /// gallery pill ([`Self::templates_state`]) and
    /// [`Self::templates_query`] (see [`filter_template_summaries`]
    /// for the match rules; T2942). The full catalogue stays in
    /// `templates::BUILTIN_TEMPLATES` — this is the view-only
    /// filtered projection the welcome panel renders (and, when
    /// empty, replaces with [`no_matching_templates_text`]).
    pub fn visible_template_summaries(&self) -> Vec<templates::TemplateSummary> {
        filter_template_summaries(
            &templates::summaries_for(templates::BUILTIN_TEMPLATES),
            &self.templates_query,
            self.templates_state.filter,
        )
    }

    /// Open the welcome template preview for `spec` (T2976): arms
    /// [`Self::template_preview`] via
    /// [`templates::TemplatePreviewState::open_for`] (always
    /// resetting any prior edits to `spec`'s authored defaults,
    /// even for the same template) and clears a stored
    /// blocked-customized notice — the reopened modal supersedes
    /// it. The modal itself is mounted by the welcome render
    /// (`show_welcome_template_preview`); a stale
    /// [`Self::template_validation_error`] is cleared by the
    /// gallery-click handling that arms the preview, since the
    /// modal paints its own T2940 status.
    pub fn open_template_preview(&mut self, spec: &TemplateSpec) {
        self.template_preview.open_for(spec);
        self.template_preview_blocked = None;
    }

    /// Close the welcome template preview, discarding its edits
    /// (T2976 Cancel semantics): the preview state is reset to
    /// closed with no template and no placeholder values — unlike
    /// [`templates::TemplatePreviewState::close`], which retains
    /// the edits until the next open. Also used after a Use click
    /// resolves (emitted, validation-blocked, or
    /// customized-blocked) so no edits linger into a later open.
    /// Stored validation/blocked snapshots are left untouched for
    /// their inline paints (the outcome resolution sets them).
    pub fn close_template_preview(&mut self) {
        self.template_preview = templates::TemplatePreviewState::new();
    }

    /// The built-in spec the welcome preview currently shows, if
    /// it is armed for a resolvable template id (T2976). `None`
    /// when the preview is closed/unset or its id matches no
    /// builtin (hand-staged state only).
    pub fn template_preview_spec(&self) -> Option<&'static TemplateSpec> {
        self.template_preview
            .template_id
            .as_deref()
            .and_then(templates::template_by_id)
    }

    /// Indices into [`Self::recent`] of the [`Self::visible_recents`]
    /// rows (see [`filtered_recent_indices`]), in scan order. The
    /// panel iterates the pinned-first twin
    /// ([`Self::visible_ordered_recent_indices`]) for the same
    /// reason these exist: each rendered row's
    /// click/Open/Remove/Pin acts on its original full-list index —
    /// [`Self::selected`] (and therefore [`Self::selected_project`]
    /// and the bottom Open button) keeps indexing the full list with
    /// the query active, and a row's position within the filtered
    /// view is never used as an index.
    pub fn visible_recent_indices(&self) -> Vec<usize> {
        filtered_recent_indices(&self.recent, &self.recents_query)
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
    /// selection to its project's new index. The list is truncated
    /// to [`MAX_RECENT_PROJECTS`] by the touch, so if that evicts
    /// the selected project off the tail the selection becomes
    /// `None` rather than pointing at a different row. A missing
    /// selection stays missing; select row 0 explicitly if wanted.
    pub fn touch_recent_project(&mut self, entry: RecentProject) {
        let selected_path = self.selected_project().map(|project| project.path.clone());
        touch_recent_project(&mut self.recent, entry);
        self.selected = selected_path
            .and_then(|path| self.recent.iter().position(|project| project.path == path));
    }

    /// Whether `path` is pinned (see [`Self::pinned`]). Matching is
    /// plain [`Path`] equality against the stored paths exactly as
    /// pinned — no canonicalisation, no case-folding — so a
    /// differently-spelled equivalent (relative vs. absolute, `.` /
    /// `..` segments, differing case) does not match; pass the path
    /// exactly as scanned (e.g. [`RecentProject::path`]).
    pub fn is_pinned(&self, path: &Path) -> bool {
        self.pinned.iter().any(|pinned| pinned.as_path() == path)
    }

    /// Pin `path`: append it to [`Self::pinned`] (pin order is
    /// append order, oldest pin first) and return `true`. Returns
    /// `false` and leaves `pinned` untouched when `path` is empty,
    /// already pinned (de-duplication: a pin never repeats), or the
    /// list is already at [`MAX_PINNED_RECENT_PROJECTS`] (the cap
    /// never evicts an existing pin — unpin something first). The
    /// path need not be in [`Self::recent`]: pinning shields a
    /// project from falling out of the displayed head of the list,
    /// and a pinned path missing from the scan is simply skipped by
    /// [`Self::ordered_recents`] until it reappears. Persisting the
    /// new pin list is the app shell's job (see
    /// [`WelcomeAction::PinToggle`]).
    pub fn pin(&mut self, path: &Path) -> bool {
        if path.as_os_str().is_empty() || self.is_pinned(path) {
            return false;
        }
        if self.pinned.len() >= MAX_PINNED_RECENT_PROJECTS {
            return false;
        }
        self.pinned.push(path.to_path_buf());
        true
    }

    /// Unpin `path`: remove every [`Self::pinned`] entry equal to it
    /// (plain [`Path`] equality, as [`Self::is_pinned`]) and return
    /// `true` when anything was removed; a miss returns `false` and
    /// changes nothing. The project itself is untouched — it simply
    /// falls back to its scan position in
    /// [`Self::ordered_recents`]. Persisting is the app shell's job
    /// (see [`WelcomeAction::PinToggle`]).
    pub fn unpin(&mut self, path: &Path) -> bool {
        let before = self.pinned.len();
        self.pinned.retain(|pinned| pinned.as_path() != path);
        self.pinned.len() != before
    }

    /// `recent` in display order (T1652): pinned projects first, in
    /// pin order (the order of [`Self::pinned`]), then the remaining
    /// projects in their scan order. The [`RecentProject`] data
    /// (name/mtime/thumbnail state) always comes from the scan
    /// entry — a pin contributes only the ordering. A pinned path
    /// with no entry in `recent` (the file was deleted, or the row
    /// was removed this session via
    /// [`Self::remove_recent_project`]) is skipped here but kept in
    /// `pinned`, so it reappears at the top on the next scan that
    /// lists it again. Paths are de-duplicated (first occurrence
    /// wins, as in [`dedupe_recent_projects`]), so a hand-built
    /// `recent`/`pinned` with repeats still yields each project
    /// once. Pure view: neither `recent`, `pinned`, nor
    /// [`Self::selected`] is mutated — selection keeps indexing the
    /// full `recent` list (see [`Self::visible_recents`]); the panel
    /// renders through [`Self::visible_ordered_recent_indices`] so
    /// row clicks still select full-list indices.
    pub fn ordered_recents(&self) -> Vec<RecentProject> {
        let mut ordered: Vec<RecentProject> = Vec::with_capacity(self.recent.len());
        let mut emitted: HashSet<PathBuf> = HashSet::new();
        for pinned_path in &self.pinned {
            if let Some(project) = self
                .recent
                .iter()
                .find(|project| &project.path == pinned_path)
            {
                if emitted.insert(project.path.clone()) {
                    ordered.push(project.clone());
                }
            }
        }
        for project in &self.recent {
            if emitted.insert(project.path.clone()) {
                ordered.push(project.clone());
            }
        }
        ordered
    }

    /// Indices into [`Self::recent`] in display order (see
    /// [`Self::ordered_recents`]): the pinned-first ordering
    /// expressed as full-list indices, so the panel can render rows
    /// pinned-first while [`Self::selected`], the thumb-texture
    /// lookup, and the row Open/Remove/Pin actions keep their
    /// full-list-index / path meaning exactly as under
    /// [`Self::visible_recent_indices`].
    pub fn ordered_recent_indices(&self) -> Vec<usize> {
        self.ordered_recents()
            .iter()
            .filter_map(|project| {
                self.recent
                    .iter()
                    .position(|recent| recent.path == project.path)
            })
            .collect()
    }

    /// [`Self::ordered_recent_indices`] filtered by
    /// [`Self::recents_query`] (see [`filter_recents`] for the match
    /// rules): the rows the welcome panel renders, pinned-first,
    /// as indices into the full [`Self::recent`] list. A blank query
    /// yields exactly [`Self::ordered_recent_indices`].
    pub fn visible_ordered_recent_indices(&self) -> Vec<usize> {
        let ordered = self.ordered_recents();
        filtered_recent_indices(&ordered, &self.recents_query)
            .into_iter()
            .filter_map(|position| {
                self.recent
                    .iter()
                    .position(|recent| recent.path == ordered[position].path)
            })
            .collect()
    }

    /// (Re)check whether `project_path` has a recoverable autosave
    /// and store the outcome in [`Self::recovery`]: the autosave
    /// sibling path comes from [`project_io::autosave_path_for`] and
    /// the decision from [`autosave::recovery_decision`] (see
    /// [`recovery_prompt_for_decision`] for the mapping): a `Prompt`
    /// (autosave strictly newer, or present while the project file
    /// is missing — the autosave is then the only copy) becomes
    /// [`RecoveryPrompt::Offer`]; `UseProject` (older/equal
    /// autosave) and `NoAutosave` become [`RecoveryPrompt::None`],
    /// replacing any previous offer.
    ///
    /// Best-effort and non-panicking: filesystem errors degrade
    /// inside `recovery_decision` exactly as documented there.
    /// [`Self::with_dir`] (prime) and [`Self::refresh`] already
    /// run the directory-wide version of this check via
    /// `refresh_recovery`; call this directly when a specific
    /// project's recoverability should be (re)checked, not once
    /// per frame: re-checking would resurrect an offer the user
    /// just dismissed via [`Self::dismiss_recovery`] (a later
    /// `refresh` likewise re-offers a still-promptable autosave).
    pub fn check_recovery(&mut self, project_path: &Path) {
        let autosave_path = project_io::autosave_path_for(project_path);
        let decision = autosave::recovery_decision(project_path, &autosave_path);
        self.recovery = recovery_prompt_for_decision(project_path, decision);
    }

    /// Re-derive [`Self::recovery`] from the autosaves currently
    /// in [`Self::projects_dir`] — the shared prime behind
    /// [`Self::with_dir`] and [`Self::refresh`] (T1310). Lists
    /// that one directory for `*.autosave.oreel` files (matched
    /// case-insensitively, files only, mirroring
    /// [`scan_recent_projects_in_dir`]), reconstructs each
    /// autosave's project (`<stem>` + `PROJECT_EXTENSION`, next
    /// to it; `autosave_path_for` writes exactly that suffix, so
    /// [`Self::check_recovery`] re-derives the same autosave
    /// path), and runs [`Self::check_recovery`] for it. The
    /// single [`Self::recovery`] slot can hold only one offer, so
    /// the promptable autosave with the newest mtime wins (ties
    /// broken by autosave path, for determinism); when none
    /// prompts — no autosave files, every autosave stale or
    /// equal, or the directory missing/unreadable —
    /// [`Self::recovery`] becomes [`RecoveryPrompt::None`],
    /// replacing any previous offer. Enumerating autosaves
    /// (rather than checking the scanned recents) also finds the
    /// autosave-only case where the project file itself is gone,
    /// and does not depend on the T1132 scan having landed.
    ///
    /// Synchronous by design: it runs once at prime time and on
    /// each [`Self::refresh`], never per frame — one directory
    /// listing plus `recovery_decision` metadata reads (mtimes
    /// only; no file contents are read), acceptable inline next
    /// to the background recents scan in exchange for the banner
    /// being available on the first render / immediately after a
    /// refresh. Never touches [`Self::pending_recovery_accept`].
    fn refresh_recovery(&mut self) {
        const AUTOSAVE_SUFFIX: &str = ".autosave.oreel";
        let entries = match std::fs::read_dir(&self.projects_dir) {
            Ok(entries) => entries,
            Err(_) => {
                self.recovery = RecoveryPrompt::None;
                return;
            }
        };
        let mut best: Option<RecoveryPrompt> = None;
        for entry in entries.flatten() {
            let is_file = entry
                .file_type()
                .map(|file_type| file_type.is_file())
                .unwrap_or(false);
            if !is_file {
                continue;
            }
            let autosave_path = entry.path();
            let Some(file_name) = autosave_path.file_name().and_then(|name| name.to_str())
            else {
                continue;
            };
            if file_name.len() <= AUTOSAVE_SUFFIX.len()
                || !file_name.to_lowercase().ends_with(AUTOSAVE_SUFFIX)
            {
                continue;
            }
            // The suffix is ASCII, so byte-slicing at its start
            // is a char boundary and preserves the stem's case.
            let stem = &file_name[..file_name.len() - AUTOSAVE_SUFFIX.len()];
            let project_path =
                autosave_path.with_file_name(format!("{stem}.{PROJECT_EXTENSION}"));
            self.check_recovery(&project_path);
            let RecoveryPrompt::Offer {
                autosave_path: offered_path,
                autosave_mtime,
                ..
            } = &self.recovery
            else {
                continue;
            };
            let is_newest = match &best {
                None => true,
                Some(RecoveryPrompt::Offer {
                    autosave_path: best_path,
                    autosave_mtime: best_mtime,
                    ..
                }) => {
                    *autosave_mtime > *best_mtime
                        || (*autosave_mtime == *best_mtime && *offered_path > *best_path)
                }
                Some(RecoveryPrompt::None) => true,
            };
            if is_newest {
                best = Some(self.recovery.clone());
            }
        }
        self.recovery = best.unwrap_or(RecoveryPrompt::None);
    }

    /// Whether [`Self::recovery`] currently holds an offer.
    pub fn has_recovery_offer(&self) -> bool {
        self.recovery.is_offer()
    }

    /// Dismiss the current recovery offer, if any: [`Self::recovery`]
    /// becomes [`RecoveryPrompt::None`] (idempotent; a later
    /// [`Self::refresh`] re-derives the offer and may re-offer a
    /// still-promptable autosave). The autosave file itself is
    /// never deleted or modified, and a still-pending
    /// [`Self::pending_recovery_accept`] from an earlier Recover
    /// click is left for [`Self::take_recovery_accept`] to drain.
    pub fn dismiss_recovery(&mut self) {
        self.recovery = RecoveryPrompt::None;
    }

    /// Accept the current recovery offer: clears [`Self::recovery`]
    /// and returns the autosave path for the caller (app shell) to
    /// load, or `None` when there was no offer. Offers primed by
    /// [`Self::with_dir`] / re-derived by [`Self::refresh`] accept
    /// exactly like a [`Self::check_recovery`] offer. Does not fill
    /// [`Self::pending_recovery_accept`] — direct callers get the
    /// path from this return value; the welcome banner stashes it
    /// there instead (see [`Self::take_recovery_accept`]) because
    /// [`show_welcome_with_thumb_loader`] reports through
    /// [`WelcomeAction`], which is unchanged.
    pub fn accept_recovery(&mut self) -> Option<PathBuf> {
        match std::mem::take(&mut self.recovery) {
            RecoveryPrompt::Offer { autosave_path, .. } => Some(autosave_path),
            RecoveryPrompt::None => None,
        }
    }

    /// Drain an autosave path stashed by the recovery banner's
    /// Recover button ([`Self::pending_recovery_accept`]), returning
    /// it exactly once. The app shell polls this after each
    /// `show_welcome_panel` call (the banner never loads a file
    /// itself) and owns loading the autosave — e.g. via its existing
    /// open-project hook, since an autosave is the same `.oreel`
    /// envelope written by `project_io::save_project_model`, or via
    /// [`autosave::load_autosave_project`] for the typed model:
    ///
    /// ```ignore
    /// let action = welcome::show_welcome_panel(ctx, &mut self.welcome);
    /// if let Some(autosave_path) = self.welcome.take_recovery_accept() {
    ///     if !self.open_project_path(autosave_path) {
    ///         self.screen = welcome::AppScreen::Welcome;
    ///         self.welcome.refresh();
    ///     }
    /// } else {
    ///     self.handle_welcome_action(action);
    /// }
    /// ```
    pub fn take_recovery_accept(&mut self) -> Option<PathBuf> {
        self.pending_recovery_accept.take()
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
/// [`ThumbTextureLoader`]). Below the format cards, a search field
/// bound to [`WelcomeState::templates_query`] (T2942) sits above
/// the templates gallery
/// ([`templates::show_templates_gallery_with_search_visibility`]
/// with `hide_internal_search_row: true` — T3003, so the gallery
/// paints no second search box of its own — driven by
/// [`WelcomeState::templates_state`] and the same query string),
/// whose click outcome opens the welcome template preview (T2976):
/// a picked card arms [`WelcomeState::template_preview`] and the
/// modal's gated Use emits [`WelcomeAction::UseTemplate`] for an
/// uncustomized valid preview and
/// [`WelcomeAction::UseTemplateCustomized`] for a customized
/// valid one (see the module docs); an empty
/// pill+search result paints
/// [`no_matching_templates_text`] instead of the cards. The
/// gallery renders in its own both-axis `ScrollArea` viewport
/// (T2202, height-capped to leave room for the recents section),
/// so cards past the window's edges stay scrollable-reachable
/// instead of clipped with no affordance — the gallery grid's
/// single-row layout itself is `templates.rs`-side state. The
/// whole welcome column additionally renders inside a page-level
/// vertical `ScrollArea` (T2401): at small window heights the
/// recents / actions rows below the gallery stay reachable by
/// scrolling the page (wheel over the gallery still goes to the
/// gallery's own viewport), and the gallery cap is computed from
/// the outer height captured before that scroll area; its bar
/// is widened to [`WELCOME_SCROLLBAR_WIDTH`] for this page only
/// (T2698). Content a
/// caller renders above `show_welcome` in the same panel (the app
/// shell's new-project form) sits outside the page scroll area
/// and stays fixed. Each
/// recent row also has a small Remove button: clicking it removes
/// that row from `state.recent` for this session (via
/// [`WelcomeState::remove_recent_project`], applied after the
/// layout closure like the other deferred state changes); the
/// project file itself is not deleted. Each row also has a
/// Pin/Unpin button (labelled by [`WelcomeState::is_pinned`]):
/// clicking it toggles that row's path in `state.pinned` through
/// the same deferred mechanism (`pin` / `unpin` after the layout
/// closure) and emits [`WelcomeAction::PinToggle`] as a
/// notification for the app shell to persist; the rows render
/// pinned-first in pin order via
/// [`WelcomeState::ordered_recents`] (through
/// [`WelcomeState::visible_ordered_recent_indices`], so selection
/// and the row actions keep their full-list-index meaning), while
/// a pinned path missing from the scan is skipped. When
/// [`WelcomeState::recovery`] holds a [`RecoveryPrompt::Offer`], a
/// banner ([`recovery_banner_text`] of the offer's autosave mtime
/// — [`RECOVERY_BANNER_TEXT`] plus `" · saved …"` when the mtime
/// is usable, T2886 — the autosave path, and
/// Recover / Dismiss buttons) is rendered at the top of the panel:
/// Dismiss calls [`WelcomeState::dismiss_recovery`] after the
/// layout closure, and Recover calls
/// [`WelcomeState::accept_recovery`], stashing the returned path
/// for [`WelcomeState::take_recovery_accept`] (the banner never
/// loads a file itself and does not go through [`WelcomeAction`]). The
/// recent-projects header carries a search field bound to
/// [`WelcomeState::recents_query`] (T875): only rows matching the
/// query (see [`filter_recents`]) are rendered, iterated through
/// [`WelcomeState::visible_ordered_recent_indices`] (pinned-first
/// order, full-list indices) so selection and the row
/// Open/Remove/Pin buttons keep acting on full-list indices, and a
/// non-empty list with no matches shows
/// [`NO_MATCHING_RECENT_TEXT`] instead of the rows. A non-blank
/// query (see [`show_recents_clear`], T2449) also shows a small
/// Clear button beside the search field — mirroring the media
/// pool's T2231 Clear — whose click is deferred like Refresh:
/// `recents_query.clear()` is applied after the layout closure,
/// so the full list reappears next frame. Keyboard
/// navigation (T989) runs alongside the mouse flags: while no
/// text edit holds focus (so the focused search field keeps its
/// arrows / Enter; a focused button no longer blocks nav, T2282),
/// `ArrowDown` / `ArrowUp` key events move
/// [`WelcomeState::selected`] by one row over the full list via
/// [`move_recent_selection`] (applied after the layout closure,
/// after any refresh / remove / row-click selection), and
/// `Enter` opens the then-selected project through the same
/// deferred `open_path` flag as the Open buttons
/// ([`WelcomeAction::OpenProject`]). The actions area beside the
/// bottom Open button also carries the [`BROWSE_PROJECT_TEXT`]
/// button (T2196): clicking it emits [`WelcomeAction::BrowseProject`]
/// and this module opens no dialog (the app shell picks/opens; see
/// that variant). The asynchronous recents
/// scan is polled at the top of every call
/// ([`WelcomeState::poll_scan`], T1132) before the thumbnail loop
/// reads the list, and while the first scan is pending with
/// nothing listed yet the recents section shows
/// [`LOADING_RECENT_TEXT`]; a pending refresh keeps the previous
/// rows on screen.
pub fn show_welcome_with_thumb_loader(
    ui: &mut egui::Ui,
    state: &mut WelcomeState,
    load_thumb: &mut ThumbTextureLoader<'_>,
) -> WelcomeAction {
    // Poll the asynchronous recents scan first (T1132), before
    // the thumbnail loop reads `state.recent`, so a result that
    // lands this frame is what gets painted; while a scan is in
    // flight, schedule a near-term repaint so the loading
    // placeholder settles without waiting for the next input
    // event (mirrors the waveform poll's 50 ms cadence).
    let ctx = ui.ctx().clone();
    state.poll_scan();
    if state.is_scan_pending() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    // Resolve textures before entering the layout closure, so the
    // loader is called from plain code (freshness-gated, in row
    // order) and the closure only paints what it is handed.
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

    // The templates search field (T2942) likewise runs on a copy
    // of `state.templates_query` inside the layout closure — the
    // welcome field above the gallery edits it, and the gallery
    // call below binds this one string as its matcher query with
    // its internal search row hidden (T3003), so this copy is the
    // single search box in the welcome context — stored back
    // (capped, and cleared if its Clear button was clicked)
    // afterwards, like the pill filter above.
    let mut templates_query = state.templates_query.clone();

    let mut action = WelcomeAction::None;
    let mut clicked_row: Option<usize> = None;
    let mut open_path: Option<PathBuf> = None;
    let mut refresh_requested = false;
    let mut clear_recents_query_requested = false;
    let mut clear_templates_query_requested = false;
    let mut remove_path: Option<PathBuf> = None;
    let mut pin_toggle_path: Option<PathBuf> = None;
    let mut recovery_accept_requested = false;
    let mut recovery_dismiss_requested = false;
    let mut browse_requested = false;
    // Deferred template-validation outcome (T2935): `Some(Some(..))`
    // stores a blocked Use, `Some(None)` clears a previous block on
    // a successful Use, `None` leaves the stored error untouched.
    // Applied to `state` after the layout closure like the flags
    // above (so the inline error paints from the next frame).
    let mut template_validation_update: Option<Option<TemplateUseValidation>> = None;
    // Deferred template-preview open (T2976): a gallery card click
    // records the picked template id here; after the layout
    // closure it arms `state.template_preview` (see
    // `WelcomeState::open_template_preview`) and the preview mount
    // below paints the modal in the same frame. No action is
    // emitted for the click itself any more.
    let mut preview_open_id: Option<String> = None;
    let mut keyboard_nav_delta: i32 = 0;
    let mut keyboard_enter_requested = false;

    // Keyboard navigation (T989): read this frame's arrow/Enter
    // key events before the layout closure (so no widget below
    // can consume them first), recording only deferred flags like
    // the mouse clicks below — applied to `state.selected` /
    // `action` after the closure. The text-edit guard keeps the
    // keys away from a focused text field: the T875 recents search
    // field (and egui's in-field editing) keeps its arrows / Enter.
    // T2282: the probe is `shortcuts_help`'s text-edit-only check,
    // not egui 0.29's `wants_keyboard_input` (any focused widget),
    // which also blocked nav whenever any button held focus — e.g.
    // after clicking a recents row. Key-repeat presses count, so a
    // held arrow moves one row per repeat event; Ctrl/Alt/Cmd-
    // modified presses are left alone (app-level chords, not
    // list navigation). T2976: while the template preview is open
    // the recents keys stay out entirely (Enter there belongs to
    // the modal's fields/buttons, not to opening a recent behind
    // it).
    if !state.template_preview.is_open() && !shortcuts_help::focused_widget_is_text_edit(&ctx) {
        let (delta, enter) = ui.input(|input| {
            let mut delta: i32 = 0;
            let mut enter = false;
            for event in &input.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                {
                    if modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd
                    {
                        continue;
                    }
                    match *key {
                        egui::Key::ArrowDown => delta = delta.saturating_add(1),
                        egui::Key::ArrowUp => delta = delta.saturating_sub(1),
                        egui::Key::Enter => enter = true,
                        _ => {}
                    }
                }
            }
            (delta, enter)
        });
        keyboard_nav_delta = delta;
        keyboard_enter_requested = enter;
    }

    // Page-level scroll (T2401, T2384 residual): wrap the whole
    // welcome column in a vertical `ScrollArea` so the recents /
    // actions rows below the gallery stay reachable at small
    // window heights (previously they fell below the fold with no
    // scroll affordance; only the gallery had its own viewport,
    // T2202). The gallery's nested both-axis `ScrollArea` inside
    // keeps its own viewport: egui routes the wheel to the
    // innermost hovered scroll area, so wheel-over-gallery still
    // scrolls the gallery and wheel elsewhere scrolls the page.
    // `auto_shrink([false, true])` mirrors the gallery viewport's
    // params (T2202): full width, and the height shrinks to the
    // content when it fits (so a caller rendering below this
    // column in the same panel keeps that content in place when
    // the column fits) while filling the available height and
    // scrolling when it does not. Content a caller renders
    // *above* `show_welcome` in the same panel (the app shell's
    // new-project form, `show_welcome_with_new_project_form`) is
    // outside this scroll area and stays fixed — acceptable: the
    // form is the primary action and stays always visible. The
    // keyboard-navigation read above runs before this wrapper and
    // is unaffected: a vertical `ScrollArea` consumes the wheel
    // only (arrows/Enter are read pre-layout, above).
    //
    // The gallery height cap below must not read the inner
    // `ui.available_height()` alone: inside a scroll area that is
    // the viewport height minus what is above the cursor on some
    // egui generations and unbounded on others, so capture the
    // outer available height before entering the scroll area and
    // subtract the height consumed above the gallery (measured
    // inside, from the column top — scroll-offset invariant) at
    // the cap site, preserving the pre-T2401 cap semantics.
    let page_height = ui.available_height();
    // T3002: capture the page *width* at the same pre-scroll site
    // for the same reason — the preset-card row fit, the hint
    // wrap widths and (T3077) the title/subtitle/heading centring
    // below are computed from this viewport width,
    // not from `ui.available_width()` read inside the scroll
    // area's `vertical_centered`/`horizontal` placers, whose
    // cursor-derived width is what pushed the card row off the
    // right edge in the 1454 px DX12 screenshot. The scroll
    // bar floats with zero allocated gutter (T2698), so the
    // content width equals this width.
    let page_width = ui.available_width();
    // T2698 (T2632 N8): widen this page's scroll bar from the
    // floating default's 2 px at-rest sliver to
    // `WELCOME_SCROLLBAR_WIDTH`, scoped to this `ScrollArea`
    // only. `Ui::style_mut` is clone-on-write
    // (`Arc::make_mut`, vendored egui `ui.rs:398-400`), so the
    // context-global style is never touched (no
    // `ctx.style_mut` / `all_styles_mut` here, unlike the
    // theme-wide pin in `settings::apply_theme`); saving the
    // parent `Ui`'s style `Arc` first and restoring it with
    // `Ui::set_style` (`ui.rs:405-407`) right after the
    // `show` call keeps siblings rendered after this screen
    // in the same panel (the app shell's status line) on the
    // ambient style. The override must sit on this parent
    // `ui` before `show` (see `apply_welcome_scrollbar_width`).
    // Visibility is unchanged: the default
    // `ScrollBarVisibility::VisibleWhenNeeded` still applies.
    let saved_style = ui.style().clone();
    apply_welcome_scrollbar_width(ui.style_mut());
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                // T3077: centre the title/subtitle on the captured
                // pre-scroll `page_width` (leading-space row, the
                // T3002 preset-row pattern) instead of the
                // `vertical_centered` placer's cursor-derived
                // available width inside this scroll area — the
                // DX12 screenshots put both lines right of centre.
                // Same RichText/heading calls as before.
                add_page_centered_label(
                    ui,
                    egui::RichText::new("OpenEditor").size(36.0).strong(),
                    egui::TextStyle::Heading,
                    page_width,
                    true,
                );
                add_page_centered_label(
                    ui,
                    egui::RichText::new(
                        "Create a new project, start from a template, or open a recent one.",
                    ),
                    egui::TextStyle::Body,
                    page_width,
                    false,
                );

                // Crash-recovery offer banner (T842), at the top of the
                // panel. Deferred like the other state changes: the buttons
                // only record the click here; accept/dismiss are applied
                // after the layout closure below.
                if let RecoveryPrompt::Offer {
                    autosave_path,
                    autosave_mtime,
                    ..
                } = &state.recovery
                {
                    ui.add_space(8.0);
                    // T2886: heading carries the autosave mtime
                    // when the offer has one (zero/unrepresentable
                    // mtimes fall back to the static heading).
                    // T3077: centred on `page_width` like the
                    // title above, not the placer's available width.
                    add_page_centered_label(
                        ui,
                        egui::RichText::new(recovery_banner_text(*autosave_mtime)).strong(),
                        egui::TextStyle::Body,
                        page_width,
                        false,
                    );
                    ui.label(autosave_path.display().to_string());
                    ui.horizontal(|ui| {
                        if ui.button(RECOVERY_RECOVER_TEXT).clicked() {
                            recovery_accept_requested = true;
                        }
                        if ui.button(RECOVERY_DISMISS_TEXT).clicked() {
                            recovery_dismiss_requested = true;
                        }
                    });
                    ui.add_space(8.0);
                }
                ui.add_space(16.0);

                // T2693 (T2632 R1 remainder): "New project presets",
                // not bare "New project" — the app shell's custom
                // form above this screen is headed "Custom size"
                // and both paths emit `WelcomeAction::NewProject`,
                // so the old heading made them read as one action
                // twice. These cards are the web-parity preset flow
                // (see `NEW_PROJECT_PRESETS_HEADING_TEXT`).
                // T3077: same page-width centring as the title —
                // this heading shared the placer's available width
                // with it (and must stay centred over the T3002
                // preset row below, which already centres on
                // `page_width`).
                add_page_centered_label(
                    ui,
                    egui::RichText::new(NEW_PROJECT_PRESETS_HEADING_TEXT)
                        .size(18.0)
                        .strong(),
                    egui::TextStyle::Body,
                    page_width,
                    false,
                );
                // T2883 (T2730 R1): name the hierarchy the heading
                // rename only implied — these cards create right away
                // at the fixed preset, the form above is the typed path.
                // T3002: wrap at the captured page width — the
                // plain label extended past the right edge.
                add_wrapped_hint_label(ui, NEW_PROJECT_PRESETS_HINT_TEXT, page_width);
                ui.add_space(8.0);
                // T3002: chunked centred rows sized from the
                // captured pre-scroll `page_width`, replacing the
                // single non-wrapping row whose leading space was
                // read from the nested placers' cursor-derived
                // `available_width()` (the 1454 px screenshot put
                // the Vertical card at the far right and the other
                // two off-screen). T2384 (R1) centring intent is
                // kept: each chunk leads with half its slack via
                // the pure helper; a width fitting only some cards
                // wraps to further centred rows, and a degenerate
                // width renders the one-per-row column.
                let item_spacing_x = ui.ctx().style().spacing.item_spacing.x;
                let per_row = preset_cards_per_row(
                    page_width,
                    ProjectFormat::ALL.len(),
                    item_spacing_x,
                );
                let all_formats = ProjectFormat::ALL;
                for chunk in all_formats.chunks(per_row) {
                    ui.horizontal(|ui| {
                        let leading_space = preset_cards_leading_space(
                            page_width,
                            chunk.len(),
                            item_spacing_x,
                        );
                        ui.add_space(leading_space);
                        for &format in chunk {
                            let spec = format.spec();
                            // T2883 (T2730 R13): whole-card scope mirroring
                            // the templates-gallery card (`templates.rs`
                            // `show_templates_gallery_inner`): the scope's
                            // `Sense::click` sits behind its children, so
                            // the painted shape slot, the labels' gaps and
                            // the Create button below all create — every
                            // path emits the identical
                            // `WelcomeAction::NewProject(spec)` the old
                            // bare-text `Button` emitted. The button stays
                            // the keyboard-focusable path inside the card.
                            //
                            // T3002: pin the scope's `max_rect` to one
                            // card width at the row cursor. Unpinned, the
                            // scope inherited all remaining row width and
                            // its `top_down(Center)` layout centred the
                            // 190 px slot in that remainder, pushing each
                            // successive card right (the gallery cards
                            // avoid this via their grid cells). The
                            // height is not a clip — the placer expands
                            // past it — it only needs to be finite; the
                            // width is the constraint that matters.
                            let card_origin = ui.cursor().min;
                            let card_max_rect = egui::Rect::from_min_size(
                                card_origin,
                                egui::vec2(PRESET_CARD_WIDTH, 512.0),
                            );
                            let card = ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(card_max_rect)
                                    .layout(egui::Layout::top_down(egui::Align::Center))
                                    .sense(egui::Sense::click()),
                                |ui| {
                                    let mut create_clicked = false;
                                    let (slot_rect, slot_response) = ui.allocate_exact_size(
                                        egui::vec2(
                                            PRESET_CARD_WIDTH,
                                            PRESET_CARD_ASPECT_SLOT_HEIGHT,
                                        ),
                                        egui::Sense::click(),
                                    );
                                    let shape_box = egui::Rect::from_center_size(
                                        slot_rect.center(),
                                        egui::vec2(
                                            PRESET_CARD_ASPECT_MAX_WIDTH,
                                            PRESET_CARD_ASPECT_MAX_HEIGHT,
                                        ),
                                    );
                                    let shape_rect = preset_card_aspect_rect(
                                        spec.width,
                                        spec.height,
                                        shape_box,
                                    );
                                    let painter = ui.painter();
                                    painter.rect_filled(
                                        shape_rect,
                                        4.0,
                                        egui::Color32::from_gray(72),
                                    );
                                    painter.rect_stroke(
                                        shape_rect,
                                        4.0,
                                        egui::Stroke::new(1.5, egui::Color32::from_gray(170)),
                                    );
                                    if slot_response
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        create_clicked = true;
                                    }
                                    ui.add_space(4.0);
                                    ui.label(egui::RichText::new(format.label()).strong());
                                    ui.label(format.aspect_label());
                                    ui.label(format!(
                                        "{} · {} fps",
                                        format.dimensions_label(),
                                        spec.fps
                                    ));
                                    ui.label(egui::RichText::new(format.description()).weak());
                                    ui.add_space(4.0);
                                    if ui.button(PRESET_CARD_CREATE_TEXT).clicked() {
                                        create_clicked = true;
                                    }
                                    create_clicked
                                },
                            );
                            let scope_clicked = !card.inner
                                && card
                                    .response
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked();
                            if card.inner || scope_clicked {
                                action = WelcomeAction::NewProject(spec);
                            }
                        }
                    });
                }

                // Templates gallery (T631), below the format cards. It
                // renders its own heading/pills/grid; a picked template maps
                // to `WelcomeAction::UseTemplate` (see the `From` impl).
                //
                // T2202 scroll viewport: this call used to be bare in the
                // panel (no `ScrollArea` anywhere on the welcome path), and
                // live GUI checks (`gui-check-3.png` / `gui-check-7.png`)
                // showed the card row running past the window's bottom and
                // right edges with no scroll affordance — later cards were
                // clipped unreachable. The gallery grid wraps cards to its
                // computed column count via `end_row()` (see the
                // `templates.rs` gallery), so the welcome side mainly
                // bounds the gallery height (both-axes scroll absorbs
                // overflow): cards past the right edge stay
                // reachable, and the height cap (remaining height minus a
                // reserve for the recents section below, floored so the
                // gallery keeps a usable viewport at small heights) keeps
                // the gallery from painting over the fold.
                //
                // T2401: this viewport now nests inside the page-level
                // vertical `ScrollArea` wrapping the whole column (see
                // the wrapper comment at the layout entry). Wheel over
                // the gallery goes to this innermost area; wheel
                // elsewhere scrolls the page to the recents below. The
                // cap therefore no longer reads the inner
                // `ui.available_height()` (see below).
                ui.add_space(24.0);
                // Templates search (T2942, T2903 S6(a)): a field
                // above the gallery viewport (so it stays put while
                // the gallery itself scrolls), bound to the same
                // copied `templates_query` the gallery below binds
                // as its matcher query (its internal search row
                // hidden, T3003 — this is the only search box in
                // this context). Label/hint mirror the media pool's Search
                // row (`media_pool.rs`: "Search:" / "Filter by
                // name") and the recents field; the Clear button
                // beside it (shown only for a non-blank query, see
                // `show_templates_clear`) mirrors the recents T2449
                // Clear — itself the media pool T2231 pattern — and
                // is deferred like Refresh (`templates_query` is
                // cleared after the layout closure). The filtered
                // projection decides this frame's gallery paint: an
                // empty result paints the honest no-match line (plus
                // the pill row, so the user can switch pill without
                // clearing the search) inside the viewport below
                // instead of the cards.
                // T2976: a card click opens the preview instead of
                // creating directly (see the module docs), so say
                // so above the gallery it applies to.
                // T3002: same unwrapped-label overflow as the
                // presets hint — wrap at the captured page width.
                add_wrapped_hint_label(ui, TEMPLATES_PREVIEW_HINT_TEXT, page_width);
                ui.horizontal(|ui| {
                    ui.label("Search:");
                    ui.add(
                        egui::TextEdit::singleline(&mut templates_query)
                            .hint_text(TEMPLATES_SEARCH_HINT_TEXT)
                            .desired_width(240.0),
                    );
                    if show_templates_clear(&templates_query) && ui.button("Clear").clicked() {
                        clear_templates_query_requested = true;
                    }
                });
                ui.add_space(6.0);
                let templates_search_empty = filter_template_summaries(
                    &templates::summaries_for(templates::BUILTIN_TEMPLATES),
                    &templates_query,
                    templates_state.filter,
                )
                .is_empty();
                // T2384 (R1): the reserve below the gallery is measured
                // from the recents section that actually follows (see the
                // layout after the `ScrollArea`) instead of the flat
                // 200 px T2202 used. The flat reserve over-estimated the
                // empty-list section (the first-run screenshot case: its
                // true height is ~120 px, so the cap landed on the
                // then-240 px floor and cut the first template row after
                // its title line) and under-estimated a populated list
                // (each row is a [`THUMB_SLOT_HEIGHT`] thumbnail), which
                // pushed recents past the fold. T2693 (T2632 R1
                // remainder) lowers that floor from 240 px to
                // [`GALLERY_MIN_HEIGHT`] (160 px; layout math there):
                // whenever the remaining budget fell under the floor,
                // the floor stole the difference from the reserve and
                // pushed the templates row + recents below the fold —
                // the lower floor cuts that forced overflow by 80 px
                // while the two nested scroll areas (gallery, then
                // page, T2401) keep both sections reachable. Pieces,
                // top to bottom:
                // the 24 px space above "Recent projects", its header
                // row, the 8 px space, the rows (or the single
                // loading/empty/no-match label), the 16 px space and
                // the Open/Browse actions row; the 28 px figures cover
                // the tallest widget in each horizontal row (18 pt
                // heading / buttons), and the final term covers the
                // inter-widget item spacing between those blocks. The
                // visible-row count is the same query the rows below
                // render through, read before the gallery paints.
                let visible_recent_rows = state.visible_ordered_recent_indices().len();
                let recents_rows_height = if visible_recent_rows > 0 {
                    visible_recent_rows as f32 * THUMB_SLOT_HEIGHT
                        + (visible_recent_rows - 1) as f32 * ui.ctx().style().spacing.item_spacing.y
                } else {
                    // One status label line (loading / empty / no-match).
                    24.0
                };
                let gallery_recents_reserve_height =
                    24.0 + 28.0 + 8.0 + recents_rows_height + 16.0 + 28.0 + 12.0;
                // T2401 cap basis: `page_height` was captured before
                // the page-level `ScrollArea::vertical` (inside it,
                // `available_height()` is the scroll viewport's
                // remainder — generation-dependent — not the panel's).
                // Subtracting the cursor advance from the column top
                // to this point (scroll-offset invariant: both ends
                // shift together) recovers the pre-T2401
                // `available_height()` the old formula used, so the
                // reserve + floor semantics are unchanged. No
                // `templates.rs` change is needed: the gallery
                // (`show_templates_gallery_with_search_visibility`,
                // T2942/T3003) takes no height parameter and reads no height (only
                // the width, for its column count) — this welcome-side
                // `ScrollArea::both().max_height(..)` is the sole cap.
                let consumed_above_gallery =
                    ui.next_widget_position().y - ui.min_rect().min.y;
                let gallery_cap_height = gallery_max_height(
                    page_height,
                    consumed_above_gallery,
                    gallery_recents_reserve_height,
                );
                let templates_action = egui::ScrollArea::both()
                    .auto_shrink([false, true])
                    .max_height(gallery_cap_height)
                    .show(ui, |ui| {
                        if templates_search_empty {
                            // T2942 empty result (search and/or pill
                            // filtered everything out): the honest
                            // line replaces the cards, under the
                            // same heading/pill chrome the gallery
                            // paints (mirrored here so switching
                            // pill stays possible without clearing
                            // the search; pill clicks mutate the
                            // copied `templates_state` directly,
                            // written back after the closure like
                            // the gallery's own deferred pill change).
                            // T3077: the mirror gallery heading
                            // centres on `page_width` like the
                            // other welcome headings (this closure
                            // inherits the same placer-derived
                            // available width the title had). The
                            // gallery's own heading on the
                            // non-empty path lives in
                            // `templates.rs` and is unchanged.
                            add_page_centered_label(
                                ui,
                                egui::RichText::new("Templates"),
                                egui::TextStyle::Heading,
                                page_width,
                                true,
                            );
                            ui.separator();
                            ui.horizontal(|ui| {
                                for category in templates::TemplateCategory::ALL_PILLS {
                                    let label = format!(
                                        "{} {}",
                                        category.label(),
                                        templates::count_for(category)
                                    );
                                    if ui
                                        .selectable_label(
                                            templates_state.filter == category,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        templates_state.select(category);
                                    }
                                }
                            });
                            ui.add_space(8.0);
                            match no_matching_templates_text(&templates_query) {
                                Some(text) => {
                                    ui.label(egui::RichText::new(text).weak());
                                }
                                None => {
                                    ui.label(NO_TEMPLATES_IN_CATEGORY_TEXT);
                                }
                            }
                            templates::TemplatesAction::None
                        } else {
                            // Cards under pill + query (T2942): the
                            // search-aware gallery variant binds the
                            // same copied `templates_query` as the
                            // welcome field above, with its internal
                            // search row hidden (T3003:
                            // `hide_internal_search_row: true` —
                            // always in this welcome context, where
                            // the welcome field above is already
                            // painted; standalone contexts such as
                            // the editor Templates window pass
                            // `false` via the plain
                            // `show_templates_gallery_with_search`
                            // and keep the row — see the module
                            // docs). Its matcher is a superset of
                            // `filter_template_summaries` (it also
                            // searches description/tags), so this
                            // branch can never paint the gallery's
                            // own empty label.
                            templates::show_templates_gallery_with_search_visibility(
                                ui,
                                &mut templates_state,
                                &mut templates_query,
                                true,
                            )
                        }
                    })
                    .inner;
                let mapped_action = WelcomeAction::from(templates_action);
                // T2976 preview mount: a gallery click no longer
                // creates directly (and no longer runs the T2935
                // absent-form gate here) — it arms the welcome
                // preview instead. The gallery's one click outcome
                // (card/name/"Use template" button all report the
                // same pending id in `templates.rs`) is recorded in
                // the deferred `preview_open_id`; after the layout
                // closure `state.open_template_preview` arms the
                // modal and `show_welcome_template_preview` mounts
                // it this same frame. Its Use then re-gates through
                // `welcome_template_preview_use_outcome` (T2935
                // validation over the preview filled vector, media
                // honestly unfilled — the slideshow opens the modal
                // with its named missing photos and a disabled Use
                // instead of the old inline refusal) and emits
                // `WelcomeAction::UseTemplate` when uncustomized
                // or `WelcomeAction::UseTemplateCustomized` when
                // validly customized (T2982). Opening clears a stored inline
                // validation error (`Some(None)`): the modal paints
                // its own status now. An unknown id (unreachable
                // from the gallery, which only emits builtins)
                // proceeds as before; non-Use mappings are untouched.
                let preview_builtin = match &mapped_action {
                    WelcomeAction::UseTemplate(id) if templates::template_by_id(id).is_some() => {
                        Some(id.clone())
                    }
                    _ => None,
                };
                if let Some(id) = preview_builtin {
                    template_validation_update = Some(None);
                    preview_open_id = Some(id);
                } else if !mapped_action.is_none() {
                    action = mapped_action;
                }

                // Blocked template Use (T2935): the stored refusal
                // paints inline under the gallery (exact
                // `validate_template_slots` error + required counts
                // + named missing list). Read from `state`, so a
                // block recorded this frame appears next frame,
                // like the other deferred effects.
                if let Some(validation) = &state.template_validation_error {
                    show_template_use_validation(ui, validation);
                }

                // Blocked customized preview Use (T2976): the stored
                // honest notice + slot status paints inline under
                // the gallery the same way (see
                // `show_template_preview_customized_block`).
                if let Some(block) = &state.template_preview_blocked {
                    show_template_preview_customized_block(ui, block);
                }

                ui.add_space(24.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Recent projects").size(18.0).strong());
                    if ui.button("Refresh").clicked() {
                        refresh_requested = true;
                    }
                    // Recents search (T875), in the section header: bound
                    // directly to the query the rows below filter through.
                    // Disabled while the list is empty (T2252, from the T2202
                    // audit): egui still paints the field — greyed text/hint,
                    // like the bottom Open button below — but it cannot take
                    // focus or edits that would only filter nothing.
                    ui.add_enabled(
                        !state.recent.is_empty(),
                        egui::TextEdit::singleline(&mut state.recents_query)
                            .hint_text(RECENTS_SEARCH_HINT_TEXT)
                            .desired_width(220.0),
                    );
                    // Clear affordance (T2449), beside the search
                    // field: shown only for a non-blank query (see
                    // `show_recents_clear` — whitespace-only already
                    // matches everything, like the media pool's
                    // T2231 Clear for a non-blank `filter_query`).
                    // Deferred like Refresh above: the click only
                    // records the flag; `recents_query.clear()` is
                    // applied after the layout closure.
                    if show_recents_clear(&state.recents_query) {
                        if ui.button("Clear").clicked() {
                            clear_recents_query_requested = true;
                        }
                    }
                });
                ui.add_space(8.0);

                // Render through full-list indices in pinned-first display
                // order (see `WelcomeState::visible_ordered_recent_indices`,
                // built on [`WelcomeState::ordered_recents`]), so
                // `clicked_row`, the row Open/Remove/Pin buttons and the
                // thumb-texture lookup (resolved over the full list above)
                // all keep their original-index meaning under an active
                // filter and a non-empty pin list.
                let visible_indices = state.visible_ordered_recent_indices();
                if state.is_scan_pending() && state.recent.is_empty() {
                    // First async scan still in flight (T1132): loading
                    // placeholder, not the empty text. A pending refresh
                    // with rows already listed falls through to them.
                    ui.label(LOADING_RECENT_TEXT);
                } else if state.recent.is_empty() {
                    ui.label(EMPTY_RECENT_TEXT);
                } else if visible_indices.is_empty() {
                    ui.label(NO_MATCHING_RECENT_TEXT);
                } else {
                    let selected_index = state.selected;
                    for index in visible_indices {
                        let project = &state.recent[index];
                        // Read before the row closure (like `selected_index`
                        // above), so the nested closure only captures the
                        // `bool`, never `state` itself.
                        let project_is_pinned = state.is_pinned(&project.path);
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
                            // Pin/Unpin toggle (labelled from the current
                            // pin state): deferred like Remove — the click
                            // only records the path here; `pin` / `unpin`
                            // (and the `PinToggle` action) are applied
                            // after the layout closure.
                            let pin_label = if project_is_pinned { "Unpin" } else { "Pin" };
                            let pin_hover = if project_is_pinned {
                                "Unpin from the top of the recent list"
                            } else {
                                "Pin to the top of the recent list"
                            };
                            if ui.button(pin_label).on_hover_text(pin_hover).clicked() {
                                pin_toggle_path = Some(project.path.clone());
                            }
                        });
                    }
                }

                ui.add_space(16.0);
                // Welcome actions (T2196): Open (selection-gated, as before)
                // beside Browse (always enabled — it is the way to open a
                // project outside the scanned recents list). Browse only
                // records the deferred flag; the action is resolved after
                // the closure like the Open path below.
                ui.horizontal(|ui| {
                    let can_open = state.selected_project().is_some();
                    if ui
                        .add_enabled(can_open, egui::Button::new("Open"))
                        .clicked()
                    {
                        if let Some(project) = state.selected_project() {
                            open_path = Some(project.path.clone());
                        }
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        if ui.button(BROWSE_PROJECT_TEXT).clicked() {
                            browse_requested = true;
                        }
                    }
                    #[cfg(target_os = "android")]
                    {
                        ui.add_enabled(false, egui::Button::new(BROWSE_PROJECT_TEXT))
                            .on_hover_text("File picker not available on Android yet");
                    }
                });
            });
        });
    // T2698: restore the ambient style (see the save site above
    // the page `ScrollArea`); the widened scroll spacing
    // applied only to that scroll area's subtree.
    ui.set_style(saved_style);

    // Persist the gallery's pill selection (see the copy note above).
    // A pill change also clears a stored template-validation error
    // (T2935): the refusal belongs to a card in the previous
    // filter's grid, and hopping pills is the user's move-away
    // signal — unless this very frame's gallery click recorded a
    // fresh validation outcome, which wins.
    let gallery_filter_changed = state.templates_state.filter != templates_state.filter;
    if let Some(update) = template_validation_update {
        state.template_validation_error = update;
    } else if gallery_filter_changed {
        state.template_validation_error = None;
    }
    state.templates_state = templates_state;

    // Templates search (T2942): store the above-gallery field's
    // text back (capped verbatim — see `cap_template_search_query`),
    // applying a deferred Clear first. Independent of the recents
    // query clear below: `refresh()` touches neither query.
    if clear_templates_query_requested {
        templates_query.clear();
    }
    state.templates_query = cap_template_search_query(&templates_query);

    // Template preview (T2976): arm a gallery click recorded this
    // frame, then mount the modal for an open preview (see
    // `show_welcome_template_preview`). A Use click this frame
    // resolves to `UseTemplate(id)` when uncustomized and valid
    // or `UseTemplateCustomized(spec)` when customized and valid
    // (T2982); invalid Uses store their inline snapshots in
    // `state` and emit nothing, and a
    // Cancel/Close discards the edits. The mount runs here, after
    // the layout closure, on the panel `ui` (the modal centres on
    // screen from its context alone); a later deferred
    // Browse/Pin/Open resolution below still takes precedence over
    // its action, exactly as over a gallery Use before T2976.
    if let Some(id) = &preview_open_id {
        if let Some(spec) = templates::template_by_id(id) {
            state.open_template_preview(spec);
        }
    }
    let preview_action = show_welcome_template_preview(ui, state);
    if !preview_action.is_none() {
        action = preview_action;
    }

    // Recovery banner (T842): dismiss clears the offer; accept
    // clears it through `accept_recovery` and stashes the returned
    // autosave path in the pending slot for the app shell to drain
    // via `take_recovery_accept` (recovery does not go through
    // `WelcomeAction`, so the returned action stays `None` for a
    // Recover click).
    if recovery_dismiss_requested {
        state.dismiss_recovery();
    }
    if recovery_accept_requested {
        if let Some(path) = state.accept_recovery() {
            state.pending_recovery_accept = Some(path);
        }
    }

    // Recents-search Clear (T2449), deferred like Refresh: the
    // header button only records the flag; clearing here (after
    // the layout closure) keeps this frame's filtered rows
    // consistent — the full list reappears next frame. Independent
    // of refresh below: `refresh()` does not touch the query.
    if clear_recents_query_requested {
        state.recents_query.clear();
    }
    if refresh_requested {
        state.refresh();
    }
    // Removal is path-based (not index-based), so it stays correct
    // even when a refresh above rebuilt the list in the same frame.
    if let Some(path) = &remove_path {
        state.remove_recent_project(path);
    }
    // Browse-for-project (T2196), deferred like the clicks above:
    // the flag becomes the unit `BrowseProject` action (no dialog
    // here — the app shell picks/opens; see the variant docs). A
    // `PinToggle`/`OpenProject` resolved below still takes
    // precedence over this request.
    if browse_requested {
        action = WelcomeAction::BrowseProject;
    }
    // Pin/Unpin toggle (T1652), deferred exactly like removal
    // above: path-based, so a refresh/remove in the same frame does
    // not skew it. The state change happens here; the returned
    // `PinToggle` is only the notification for the app shell to
    // persist `state.pinned` (it never enters the editor). A toggle
    // that changes nothing (pin at the cap) emits no action. An
    // `OpenProject` resolved below (mouse Open / Enter) still takes
    // precedence over this notification.
    if let Some(path) = &pin_toggle_path {
        let changed = if state.is_pinned(path) {
            state.unpin(path)
        } else {
            state.pin(path)
        };
        if changed {
            action = WelcomeAction::PinToggle(path.clone());
        }
    }
    if let Some(index) = clicked_row {
        state.select(index);
    }
    // Keyboard navigation (T989), deferred like the clicks above
    // and applied to the selection the refresh / remove / row-
    // click flags left behind, over the full list
    // (`state.recent.len()` — never the T875 filtered view, so an
    // active search filter does not change where arrows land).
    if keyboard_nav_delta != 0 {
        state.selected =
            move_recent_selection(state.selected, state.recent.len(), keyboard_nav_delta);
    }
    // Enter activates the selected recent: a row click only
    // selects (`clicked_row` above), whereas activation is the
    // Open buttons' deferred `open_path` (which becomes
    // `WelcomeAction::OpenProject` below), so Enter fills that
    // same flag with the post-move selected project, when one is
    // present. A mouse Open click in the same frame keeps
    // precedence (`open_path` already set); no selection or an
    // empty list is a no-op.
    if keyboard_enter_requested && open_path.is_none() {
        if let Some(project) = state.selected_project() {
            open_path = Some(project.path.clone());
        }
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
    use std::time::{Duration, Instant};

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

    /// Poll `state` until its background recents scan settles
    /// (T1132: `with_dir`/`refresh` no longer scan synchronously,
    /// so tests that read `recent` immediately — or hand-assign a
    /// fixture a later render-time poll would overwrite — must
    /// settle the scan first). Deadline-bounded so a wedged scan
    /// fails the test instead of hanging it.
    fn poll_until_scanned(state: &mut WelcomeState) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !state.is_scanned() {
            state.poll_scan();
            assert!(
                Instant::now() < deadline,
                "background welcome scan never settled"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // -- specs -------------------------------------------------------

    #[test]
    fn spec_dimensions_and_fps_for_each_format() {
        let vertical = NewProjectSpec::vertical();
        assert_eq!(
            (vertical.width, vertical.height, vertical.fps),
            (1080, 1920, 30.0)
        );
        assert_eq!(vertical.aspect_label(), "9:16");
        assert_eq!(vertical.dimensions_label(), "1080 × 1920");
        assert_eq!(vertical.format(), Some(ProjectFormat::Vertical));

        let horizontal = NewProjectSpec::horizontal();
        assert_eq!(
            (horizontal.width, horizontal.height, horizontal.fps),
            (1920, 1080, 30.0)
        );
        assert_eq!(horizontal.aspect_label(), "16:9");
        assert_eq!(horizontal.format(), Some(ProjectFormat::Horizontal));

        let square = NewProjectSpec::square();
        assert_eq!((square.width, square.height, square.fps), (1080, 1080, 30.0));
        assert_eq!(square.aspect_label(), "1:1");
        assert_eq!(square.format(), Some(ProjectFormat::Square));

        // Constructors and for_format agree; cards cover
        // exactly the three formats in display order.
        assert_eq!(NewProjectSpec::vertical(), vertical);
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
            name: "Custom".to_string(),
            width: 1280,
            height: 720,
            fps: 24.0,
        };
        assert_eq!(custom.aspect_label(), "16:9");
        assert_eq!(custom.format(), None);
    }

    #[test]
    fn spec_defaults_to_untitled_at_30fps_and_builders_store_verbatim() {
        // Every pre-existing constructor path keeps the byte-identical
        // Untitled/30 behaviour the app shell used to hard-code.
        for spec in [
            NewProjectSpec::vertical(),
            NewProjectSpec::horizontal(),
            NewProjectSpec::square(),
            NewProjectSpec::default(),
            NewProjectSpec::for_format(ProjectFormat::Vertical),
            ProjectFormat::Square.spec(),
        ] {
            assert_eq!(spec.name, NewProjectSpec::DEFAULT_NAME);
            assert_eq!(spec.name, "Untitled");
            assert_eq!(spec.fps, 30.0);
        }
        let custom = NewProjectSpec::new(1280, 720, 29.97);
        assert_eq!(custom.name, "Untitled");
        assert_eq!(custom.fps, 29.97);

        // Builders store verbatim; sanitizing is the caller's step.
        let renamed = NewProjectSpec::vertical()
            .with_name("  My Film  ")
            .with_fps(23.976);
        assert_eq!(renamed.name, "  My Film  ");
        assert_eq!(renamed.fps, 23.976);
        // format() ignores the name but not the frame rate.
        assert_eq!(renamed.format(), None);
        let named_only = NewProjectSpec::vertical().with_name("My Film");
        assert_eq!(named_only.format(), Some(ProjectFormat::Vertical));
    }

    #[test]
    fn sanitize_spec_trims_names_and_clamps_fps() {
        // (raw name, raw fps, expected name, expected fps)
        let cases: [(&str, f64, &str, f64); 10] = [
            ("  My Film  ", 29.97, "My Film", 29.97),
            ("", 30.0, "Untitled", 30.0),
            ("   ", 0.0, "Untitled", 1.0),
            ("x", f64::NAN, "x", 30.0),
            ("x", f64::INFINITY, "x", 30.0),
            ("x", f64::NEG_INFINITY, "x", 30.0),
            ("x", -5.0, "x", 1.0),
            ("x", 0.5, "x", 1.0),
            ("x", 241.0, "x", 240.0),
            ("x", 240.0, "x", 240.0),
        ];
        for (raw_name, raw_fps, expected_name, expected_fps) in cases {
            let spec = sanitize_spec(
                NewProjectSpec::new(1920, 1080, raw_fps).with_name(raw_name),
            );
            assert_eq!(spec.name, expected_name, "name={raw_name:?}");
            assert_eq!(spec.fps, expected_fps, "fps={raw_fps}");
            // Dimensions pass through untouched.
            assert_eq!((spec.width, spec.height), (1920, 1080));
        }
        // The method form agrees with the free function.
        assert_eq!(
            NewProjectSpec::vertical()
                .with_name(" ")
                .with_fps(f64::NAN)
                .sanitized(),
            sanitize_spec(
                NewProjectSpec::vertical()
                    .with_name(" ")
                    .with_fps(f64::NAN)
            )
        );
    }

    #[test]
    fn new_project_fps_presets_are_unique_sorted_web_parity() {
        let expected = [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0];
        assert_eq!(NEW_PROJECT_FPS_PRESETS.len(), expected.len());
        for (actual, expected) in NEW_PROJECT_FPS_PRESETS.iter().zip(expected.iter()) {
            assert_eq!(actual, expected);
        }
        assert!(NEW_PROJECT_FPS_PRESETS.contains(&NewProjectSpec::DEFAULT_FPS));
        assert!(NEW_PROJECT_FPS_PRESETS
            .windows(2)
            .all(|pair| pair[0] < pair[1]));
        // Each preset occurs exactly once (`f64` is not `Hash`, so
        // no HashSet-based uniqueness check).
        for fps in NEW_PROJECT_FPS_PRESETS {
            assert_eq!(
                NEW_PROJECT_FPS_PRESETS.iter().filter(|preset| *preset == fps).count(),
                1,
                "duplicate preset {fps}"
            );
        }
        assert!(NEW_PROJECT_FPS_PRESETS
            .iter()
            .all(|fps| fps.is_finite() && (1.0..=240.0).contains(fps)));
    }

    // -- new-project form (T1815) -------------------------------------
    //
    // Headless, no-click renders (the neighbouring smoke tests'
    // pattern): widget *interaction* — typing, dragging, opening
    // the combo popup — needs pointer coordinates these test
    // frames do not provide, so these pin the no-change contract,
    // the preset count/labels the combo renders, and that
    // rendering never resets fps.

    /// One no-click frame of [`render_new_project_form`] in a
    /// central panel. The `true` sentinel proves the run actually
    /// called the form and overwrote the return value.
    fn run_new_project_form(ctx: &egui::Context, spec: &mut NewProjectSpec) -> bool {
        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = render_new_project_form(ui, &mut *spec);
            });
        });
        changed
    }

    #[test]
    fn render_smoke_new_project_form_without_clicks() {
        // Sanitize-idempotent spec: a no-click render is inert.
        let mut spec = NewProjectSpec::horizontal()
            .with_name("My Film")
            .with_fps(30.0);
        let before = spec.clone();
        let ctx = egui::Context::default();
        assert!(
            !run_new_project_form(&ctx, &mut spec),
            "no clicks: the form reports no change"
        );
        assert_eq!(spec, before, "no clicks: spec is unchanged");
        // A second frame is equally inert.
        assert!(!run_new_project_form(&ctx, &mut spec));
        assert_eq!(spec, before);

        // A non-preset (custom) fps also survives a no-click
        // render verbatim — shown as a custom `"{fps} fps"` label,
        // never snapped to a preset or a whole number.
        let mut custom = NewProjectSpec::new(1280, 720, 24.5);
        assert!(!run_new_project_form(&ctx, &mut custom));
        assert_eq!(custom.fps, 24.5);
        assert_eq!((custom.width, custom.height), (1280, 720));
    }

    #[test]
    fn new_project_form_fps_presets_count_and_labels_pinned() {
        // Preset count pin (the exact-values pin above covers the
        // contents; this guards the form's combo cardinality).
        assert_eq!(NEW_PROJECT_FPS_PRESETS.len(), 8);
        assert_eq!(new_project_fps_label(29.97), "29.97 fps");
        assert_eq!(new_project_fps_label(NewProjectSpec::DEFAULT_FPS), "30 fps");
        assert_eq!(
            new_project_fps_label(24.5),
            "24.5 fps",
            "custom (non-preset) fps shown verbatim"
        );
        // Dimension DragValue range bounds.
        assert_eq!(NewProjectSpec::MIN_DIMENSION, 16);
        assert_eq!(NewProjectSpec::MAX_DIMENSION, 7680);
        assert!(NewProjectSpec::MIN_DIMENSION < NewProjectSpec::MAX_DIMENSION);
    }

    #[test]
    fn new_project_form_sanitize_interaction_keeps_29_97_preset() {
        assert!(NEW_PROJECT_FPS_PRESETS.contains(&29.97));
        let mut spec = NewProjectSpec::new(1920, 1080, 29.97);
        let ctx = egui::Context::default();
        assert!(!run_new_project_form(&ctx, &mut spec));
        // sanitize_spec clamps fps into 1.0..=240.0 only on change,
        // and 29.97 is inside that range, so rendering must not
        // reset it to the 30.0 default (or any other preset): it
        // remains selectable in the combo afterwards.
        assert_eq!(spec.fps, 29.97, "29.97 is not reset by a render");
        assert!(
            NEW_PROJECT_FPS_PRESETS.contains(&spec.fps),
            "29.97 remains a selectable preset after render"
        );
        assert_eq!(spec, NewProjectSpec::new(1920, 1080, 29.97));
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

    // -- recent display names (T1798) --------------------------------

    #[test]
    fn recent_display_name_derives_from_the_path_file_stem() {
        // `.oreel` (and any other trailing extension) is stripped via
        // the stem; earlier dots survive.
        assert_eq!(
            recent_display_name(Path::new("projects/my-film.oreel")),
            "my-film"
        );
        assert_eq!(
            recent_display_name(Path::new("projects/my.film.oreel")),
            "my.film"
        );
        assert_eq!(
            recent_display_name(Path::new("projects/notes.txt")),
            "notes"
        );
        assert_eq!(
            recent_display_name(Path::new("projects/archive.tar.gz")),
            "archive.tar"
        );
        // No extension displays whole; surrounding whitespace trims.
        assert_eq!(
            recent_display_name(Path::new("projects/no-extension")),
            "no-extension"
        );
        assert_eq!(
            recent_display_name(Path::new("projects/  padded name.oreel")),
            "padded name"
        );
        // Unicode survives losslessly.
        assert_eq!(
            recent_display_name(Path::new("projects/café-日本語.oreel")),
            "café-日本語"
        );
        assert_eq!(
            recent_display_name(Path::new("projects/🎬 film.oreel")),
            "🎬 film"
        );
    }

    #[test]
    fn recent_display_name_falls_back_for_dotfiles_and_root_paths() {
        // Dotfiles: the stem is the whole name (or, failing that, the
        // full file name is used), never empty.
        assert_eq!(recent_display_name(Path::new(".hidden")), ".hidden");
        assert_eq!(
            recent_display_name(Path::new(".hidden.oreel")),
            ".hidden"
        );
        assert_eq!(recent_display_name(Path::new(".oreel")), ".oreel");
        // No file name at all (root / empty path): documented const.
        assert_eq!(UNTITLED_PROJECT_DISPLAY_NAME, "Untitled project");
        assert_eq!(
            recent_display_name(Path::new("/")),
            UNTITLED_PROJECT_DISPLAY_NAME
        );
        assert_eq!(
            recent_display_name(Path::new("")),
            UNTITLED_PROJECT_DISPLAY_NAME
        );
    }

    #[test]
    fn recent_display_name_for_prefers_a_nonblank_entry_name() {
        // A non-blank `name` wins verbatim (trimmed only, extension
        // kept), even when it disagrees with the path.
        let entry = RecentProject {
            name: "  My Film.oreel  ".to_string(),
            path: PathBuf::from("projects/other.oreel"),
            modified: None,
        };
        assert_eq!(recent_display_name_for(&entry), "My Film.oreel");

        let entry = RecentProject {
            name: " 🎬 東京 ".to_string(),
            path: PathBuf::from("projects/other.oreel"),
            modified: None,
        };
        assert_eq!(recent_display_name_for(&entry), "🎬 東京");

        // A blank name falls back to the path-derived display name.
        let entry = RecentProject {
            name: "   ".to_string(),
            path: PathBuf::from("projects/café.oreel"),
            modified: None,
        };
        assert_eq!(recent_display_name_for(&entry), "café");

        // Blank name plus a nameless path: the fallback const.
        let entry = RecentProject {
            name: String::new(),
            path: PathBuf::from("/"),
            modified: None,
        };
        assert_eq!(
            recent_display_name_for(&entry),
            UNTITLED_PROJECT_DISPLAY_NAME
        );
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
        // a/c tie at t=30 -> path order (here name == path); the
        // undated project sorts last.
        assert_eq!(names, ["a.oreel", "c.oreel", "b.oreel", "z.oreel"]);
        assert_eq!(projects[3].modified_label(), "unknown");
    }

    // -- recents sort / dedupe / cap (T770) ------------------------------

    #[test]
    fn sort_recents_newest_first_none_last_with_path_tiebreak() {
        // `name` deliberately disagrees with `path` on the tied pair:
        // the tiebreak is path ("a.oreel" before "z.oreel"), not name
        // ("aaa.oreel" would come first by name).
        let mut projects = vec![
            RecentProject {
                name: "aaa.oreel".to_string(),
                path: PathBuf::from("z.oreel"),
                modified: Some(at(30)),
            },
            recent("m.oreel", None),
            RecentProject {
                name: "zzz.oreel".to_string(),
                path: PathBuf::from("a.oreel"),
                modified: Some(at(30)),
            },
            recent("b.oreel", Some(at(10))),
            // Pre-epoch but reported: still ahead of the undated entry,
            // because `None` sorts last explicitly (not via an epoch
            // fallback, which would rank the undated entry first here).
            recent("pre.oreel", Some(UNIX_EPOCH - Duration::from_secs(1))),
        ];
        sort_recents(&mut projects);

        let paths: Vec<&str> = projects
            .iter()
            .map(|p| p.path.to_str().expect("utf8 fixture path"))
            .collect();
        assert_eq!(
            paths,
            ["a.oreel", "z.oreel", "b.oreel", "pre.oreel", "m.oreel"]
        );
        assert_eq!(projects.last().map(|p| p.modified), Some(None));
        assert_eq!(projects.len(), 5, "below the cap: nothing dropped");
    }

    #[test]
    fn sort_recents_dedupes_by_path_keeping_newest() {
        // Three copies of one path at different times: after sorting,
        // the newest copy is first and is the survivor.
        let mut projects = vec![
            recent("dup.oreel", Some(at(10))),
            recent("other.oreel", Some(at(20))),
            recent("dup.oreel", Some(at(50))),
            recent("dup.oreel", Some(at(30))),
        ];
        sort_recents(&mut projects);
        assert_eq!(
            projects,
            vec![
                recent("dup.oreel", Some(at(50))),
                recent("other.oreel", Some(at(20))),
            ]
        );

        // `dedupe_recent_projects` alone keeps the first occurrence
        // in the current order (callers sort first to keep newest)
        // and reports how many entries it removed.
        let mut list = vec![
            recent("dup.oreel", Some(at(10))),
            recent("dup.oreel", Some(at(50))),
            recent("x.oreel", None),
        ];
        assert_eq!(dedupe_recent_projects(&mut list), 1);
        assert_eq!(
            list,
            vec![recent("dup.oreel", Some(at(10))), recent("x.oreel", None)]
        );
        assert_eq!(dedupe_recent_projects(&mut list), 0);
    }

    #[test]
    fn sort_recents_caps_at_max_recent_projects_after_dedupe() {
        assert_eq!(MAX_RECENT_PROJECTS, 10);
        let mut projects: Vec<RecentProject> = (0..15)
            .map(|i| recent(&format!("p{i:02}.oreel"), Some(at(i))))
            .collect();
        // An older duplicate of the newest path must not consume a
        // capped slot: de-duplication runs before truncation.
        projects.push(recent("p14.oreel", Some(at(1))));

        sort_recents(&mut projects);

        assert_eq!(projects.len(), MAX_RECENT_PROJECTS);
        // Newest ten survive (p14 down to p05); p00..=p04 are dropped.
        assert_eq!(projects[0], recent("p14.oreel", Some(at(14))));
        assert_eq!(
            projects.last().map(|p| (p.name.as_str(), p.modified)),
            Some(("p05.oreel", Some(at(5))))
        );
        let unique: std::collections::HashSet<&Path> =
            projects.iter().map(|p| p.path.as_path()).collect();
        assert_eq!(unique.len(), projects.len(), "no duplicate paths");
    }

    #[test]
    fn scan_recent_projects_caps_at_max_recent_projects() {
        let dir = temp_fixture_dir("scan-cap");
        for i in 0..(MAX_RECENT_PROJECTS + 3) {
            std::fs::write(dir.join(format!("p{i:02}.oreel")), b"{}")
                .expect("write fixture file");
        }

        let projects = scan_recent_projects_in_dir(&dir);
        assert_eq!(projects.len(), MAX_RECENT_PROJECTS);
        let unique: std::collections::HashSet<&Path> =
            projects.iter().map(|p| p.path.as_path()).collect();
        assert_eq!(unique.len(), projects.len(), "no duplicate paths");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn touch_recent_project_truncates_to_max_recent_projects() {
        let mut list: Vec<RecentProject> = (0..MAX_RECENT_PROJECTS)
            .map(|i| recent(&format!("p{i:02}.oreel"), Some(at(100 - i as u64))))
            .collect();

        // Touching the tail entry of a full list: length unchanged,
        // survivor order otherwise preserved.
        touch_recent_project(&mut list, recent("p09.oreel", Some(at(200))));
        assert_eq!(list.len(), MAX_RECENT_PROJECTS);
        assert_eq!(list[0], recent("p09.oreel", Some(at(200))));
        assert_eq!(list.last().map(|p| p.name.as_str()), Some("p08.oreel"));

        // Touching a new path into a full list evicts the oldest tail.
        touch_recent_project(&mut list, recent("new.oreel", Some(at(300))));
        assert_eq!(list.len(), MAX_RECENT_PROJECTS);
        assert_eq!(list[0].name, "new.oreel");
        assert!(
            list.iter().all(|p| p.path != Path::new("p08.oreel")),
            "tail entry beyond the cap is dropped"
        );

        // Even a hand-built over-cap list is truncated by a touch.
        let mut over_cap: Vec<RecentProject> = (0..MAX_RECENT_PROJECTS + 2)
            .map(|i| recent(&format!("p{i:02}.oreel"), Some(at(100 - i as u64))))
            .collect();
        touch_recent_project(&mut over_cap, recent("p00.oreel", Some(at(200))));
        assert_eq!(over_cap.len(), MAX_RECENT_PROJECTS);
        assert_eq!(over_cap[0].name, "p00.oreel");
    }

    #[test]
    fn welcome_state_touch_truncates_to_cap_and_clears_evicted_selection() {
        let dir = temp_fixture_dir("touch-cap-state");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = (0..MAX_RECENT_PROJECTS)
            .map(|i| recent(&format!("p{i:02}.oreel"), Some(at(100 - i as u64))))
            .collect();

        // The selected tail row is evicted when a new entry is
        // touched into the full list: selection clears to `None`
        // instead of silently pointing at a different project.
        state.selected = Some(MAX_RECENT_PROJECTS - 1);
        state.touch_recent_project(recent("new.oreel", Some(at(200))));
        assert_eq!(state.recent.len(), MAX_RECENT_PROJECTS);
        assert_eq!(state.recent[0].name, "new.oreel");
        assert!(
            state.recent.iter().all(|p| p.path != Path::new("p09.oreel")),
            "evicted tail entry is gone"
        );
        assert_eq!(state.selected, None);

        // Touching the selected project itself keeps it (at the
        // front) and the selection follows it there.
        state.selected = Some(1);
        let entry = state.recent[1].clone();
        state.touch_recent_project(entry);
        assert_eq!(state.recent.len(), MAX_RECENT_PROJECTS);
        assert_eq!(state.selected, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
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

    // -- recent-project manual reorder (T1871) -------------------------
    //
    // `move_recent_project` / `move_recent_project_by_path` are pure
    // in-memory remove+insert moves on the full `recent` list: the
    // moved entry lands exactly at `to`, entries between `from`
    // and `to` shift by one, `selected` is remapped onto the same
    // project, and `pinned` (path-only state) is untouched.

    #[test]
    fn move_recent_project_down_up_exact_order_and_selection_follows() {
        let dir = temp_fixture_dir("move-recent-order");
        let mut state = WelcomeState::with_dir(&dir);
        let fixture = vec![
            recent("a.oreel", Some(at(40))),
            recent("b.oreel", Some(at(30))),
            recent("c.oreel", Some(at(20))),
            recent("d.oreel", Some(at(10))),
        ];
        let names = |state: &WelcomeState| -> Vec<String> {
            state.recent.iter().map(|p| p.name.clone()).collect()
        };

        // Down, moved row selected: the selection follows it to `to`.
        state.recent = fixture.clone();
        state.selected = Some(0);
        assert!(move_recent_project(&mut state, 0, 2));
        assert_eq!(
            names(&state),
            ["b.oreel", "c.oreel", "a.oreel", "d.oreel"]
        );
        assert_eq!(state.selected, Some(2));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("a.oreel")
        );

        // Up, moved row selected: the selection follows it back.
        assert!(move_recent_project(&mut state, 2, 0));
        assert_eq!(
            names(&state),
            ["a.oreel", "b.oreel", "c.oreel", "d.oreel"]
        );
        assert_eq!(state.selected, Some(0));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("a.oreel")
        );

        // Down, selected row between `from` and `to`: it shifts
        // toward the front (`from < selected <= to` -> `selected - 1`).
        state.recent = fixture.clone();
        state.selected = Some(2); // c.oreel
        assert!(move_recent_project(&mut state, 0, 2));
        assert_eq!(
            names(&state),
            ["b.oreel", "c.oreel", "a.oreel", "d.oreel"]
        );
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("c.oreel")
        );

        // Up, selected row between `to` and `from`: it shifts
        // toward the back (`to <= selected < from` -> `selected + 1`).
        state.recent = fixture.clone();
        state.selected = Some(1); // b.oreel
        assert!(move_recent_project(&mut state, 3, 1));
        assert_eq!(
            names(&state),
            ["a.oreel", "d.oreel", "b.oreel", "c.oreel"]
        );
        assert_eq!(state.selected, Some(2));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("b.oreel")
        );

        // Outside the shifted range: index and project are unchanged.
        state.recent = fixture.clone();
        state.selected = Some(0); // a.oreel, before `to == 1`
        assert!(move_recent_project(&mut state, 3, 1));
        assert_eq!(
            names(&state),
            ["a.oreel", "d.oreel", "b.oreel", "c.oreel"]
        );
        assert_eq!(state.selected, Some(0));

        // No selection stays `None`; a stale out-of-bounds selection
        // is left exactly as it was rather than clamped.
        state.recent = fixture.clone();
        state.selected = None;
        assert!(move_recent_project(&mut state, 1, 3));
        assert_eq!(
            names(&state),
            ["a.oreel", "c.oreel", "d.oreel", "b.oreel"]
        );
        assert_eq!(state.selected, None);
        state.selected = Some(99);
        assert!(move_recent_project(&mut state, 3, 0));
        assert_eq!(
            names(&state),
            ["b.oreel", "a.oreel", "c.oreel", "d.oreel"]
        );
        assert_eq!(state.selected, Some(99));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_recent_project_oob_untouched_and_same_index_is_true_noop() {
        let dir = temp_fixture_dir("move-recent-oob");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];
        assert!(state.pin(Path::new("c.oreel")));
        state.selected = Some(1);
        let before_recent = state.recent.clone();
        let before_pinned = state.pinned.clone();

        // Any out-of-bounds index (`>= len`, on either side) is a
        // `false` miss that leaves list, selection, and pins alone.
        for (from, to) in [(0, 3), (3, 0), (99, 0), (0, 99), (99, 99)] {
            assert!(
                !move_recent_project(&mut state, from, to),
                "{from} -> {to} is out of bounds"
            );
            assert_eq!(state.recent, before_recent);
            assert_eq!(state.selected, Some(1));
            assert_eq!(state.pinned, before_pinned);
        }

        // In bounds, `from == to` is the documented `true` no-op:
        // success (already at the destination), nothing changes.
        assert!(move_recent_project(&mut state, 1, 1));
        assert_eq!(state.recent, before_recent);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.pinned, before_pinned);

        // Empty list: every move is out of bounds — the bounds
        // check runs before the `from == to` no-op, so `0 -> 0`
        // is `false` here, not `true`.
        state.recent.clear();
        state.selected = None;
        assert!(!move_recent_project(&mut state, 0, 0));
        assert!(!move_recent_project(&mut state, 0, 1));
        assert!(state.recent.is_empty());
        assert_eq!(state.selected, None);
        assert_eq!(state.pinned, before_pinned);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_recent_project_by_path_moves_and_leaves_pinned_untouched() {
        let dir = temp_fixture_dir("move-recent-by-path");
        let mut state = WelcomeState::with_dir(&dir);
        let fixture = vec![
            recent("a.oreel", Some(at(40))),
            recent("b.oreel", Some(at(30))),
            recent("c.oreel", Some(at(20))),
            recent("d.oreel", Some(at(10))),
        ];
        state.recent = fixture.clone();
        // Pin order is append order: [c, a]. Reordering `recent`
        // must never disturb these paths or their order.
        assert!(state.pin(Path::new("c.oreel")));
        assert!(state.pin(Path::new("a.oreel")));
        let before_pinned = state.pinned.clone();
        let names = |state: &WelcomeState| -> Vec<String> {
            state.recent.iter().map(|p| p.name.clone()).collect()
        };

        // Unknown path: `false`, state untouched.
        state.selected = Some(1);
        assert!(!move_recent_project_by_path(
            &mut state,
            Path::new("nope.oreel"),
            0
        ));
        assert_eq!(
            names(&state),
            ["a.oreel", "b.oreel", "c.oreel", "d.oreel"]
        );
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.pinned, before_pinned);

        // Known path down to the last index; the selected entry (b
        // at 1) follows the move, and the pins survive verbatim.
        assert!(move_recent_project_by_path(
            &mut state,
            Path::new("b.oreel"),
            3
        ));
        assert_eq!(
            names(&state),
            ["a.oreel", "c.oreel", "d.oreel", "b.oreel"]
        );
        assert_eq!(state.selected, Some(3));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("b.oreel")
        );
        assert_eq!(
            state.pinned, before_pinned,
            "pinned paths/order are unchanged by a reorder"
        );
        // Display order is still pinned-first in pin order, then
        // the (new) scan order of the unpinned rows.
        let ordered = state.ordered_recents();
        let ordered_names: Vec<&str> = ordered
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(
            ordered_names,
            ["c.oreel", "a.oreel", "d.oreel", "b.oreel"]
        );

        // Already at `to`: the delegating `true` no-op.
        assert!(move_recent_project_by_path(
            &mut state,
            Path::new("b.oreel"),
            3
        ));
        assert_eq!(
            names(&state),
            ["a.oreel", "c.oreel", "d.oreel", "b.oreel"]
        );

        // Out-of-bounds destination: `false`, untouched (delegated).
        assert!(!move_recent_project_by_path(
            &mut state,
            Path::new("b.oreel"),
            99
        ));
        assert_eq!(
            names(&state),
            ["a.oreel", "c.oreel", "d.oreel", "b.oreel"]
        );
        assert_eq!(state.selected, Some(3));
        assert_eq!(state.pinned, before_pinned);

        // Up by path with a shifted selection: b (at 1) is between
        // `to == 1` and d's `from == 3`, so it shifts to 2.
        state.recent = fixture.clone();
        state.selected = Some(1); // b.oreel
        assert!(move_recent_project_by_path(
            &mut state,
            Path::new("d.oreel"),
            1
        ));
        assert_eq!(
            names(&state),
            ["a.oreel", "d.oreel", "b.oreel", "c.oreel"]
        );
        assert_eq!(state.selected, Some(2));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("b.oreel")
        );
        assert_eq!(state.pinned, before_pinned);

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- pinned recents (T1652) ----------------------------------------
    //
    // Pins are path-only ordering state on `WelcomeState`: `pin` /
    // `unpin` / `is_pinned` use plain `Path` equality exactly as
    // stored, `ordered_recents` puts pinned scan entries first in
    // pin order (skipping pins missing from the scan), and the
    // panel renders through `visible_ordered_recent_indices` so
    // `selected` keeps indexing the full `recent` list.

    #[test]
    fn pin_unpin_dedupe_is_pinned_and_raw_path_equality() {
        let dir = temp_fixture_dir("pin-state");
        let mut state = WelcomeState::with_dir(&dir);
        assert!(state.pinned.is_empty(), "constructors start unpinned");
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];

        assert!(!state.is_pinned(Path::new("a.oreel")));
        assert!(state.pin(Path::new("a.oreel")));
        assert!(state.is_pinned(Path::new("a.oreel")));
        // Raw `Path` equality as stored: a differently-spelled
        // equivalent does not match (no canonicalisation).
        assert!(!state.is_pinned(Path::new("./a.oreel")));
        // Dedupe: re-pinning a pinned path changes nothing.
        assert!(!state.pin(Path::new("a.oreel")));
        assert_eq!(state.pinned, vec![PathBuf::from("a.oreel")]);
        // Empty paths never pin.
        assert!(!state.pin(Path::new("")));
        assert_eq!(state.pinned.len(), 1);

        assert!(state.pin(Path::new("c.oreel")));
        assert_eq!(
            state.pinned,
            vec![PathBuf::from("a.oreel"), PathBuf::from("c.oreel")],
            "pin order is append order"
        );

        assert!(state.unpin(Path::new("a.oreel")));
        assert!(!state.is_pinned(Path::new("a.oreel")));
        assert!(!state.unpin(Path::new("a.oreel")), "second unpin is a miss");
        assert!(!state.unpin(Path::new("nope.oreel")));
        assert_eq!(state.pinned, vec![PathBuf::from("c.oreel")]);
        // Pinning/unpinning never touches the scanned list.
        assert_eq!(state.recent.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_at_cap_returns_false_and_leaves_pins_untouched() {
        let dir = temp_fixture_dir("pin-cap");
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(MAX_PINNED_RECENT_PROJECTS, 20);
        for i in 0..MAX_PINNED_RECENT_PROJECTS {
            let path = format!("p{i:02}.oreel");
            assert!(state.pin(Path::new(&path)), "pin {path} under the cap");
        }
        assert_eq!(state.pinned.len(), MAX_PINNED_RECENT_PROJECTS);

        // At the cap: a new pin is refused untouched (no eviction),
        // while unpinning frees a slot that pin can then take.
        assert!(!state.pin(Path::new("overflow.oreel")));
        assert_eq!(state.pinned.len(), MAX_PINNED_RECENT_PROJECTS);
        assert!(!state.is_pinned(Path::new("overflow.oreel")));
        assert!(state.is_pinned(Path::new("p00.oreel")), "oldest pin kept");
        assert!(state.unpin(Path::new("p00.oreel")));
        assert!(state.pin(Path::new("overflow.oreel")));
        assert_eq!(
            state.pinned.last().map(|path| path.as_path()),
            Some(Path::new("overflow.oreel"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordered_recents_pinned_first_in_pin_order_and_missing_pinned_skipped() {
        let dir = temp_fixture_dir("pin-ordered");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];
        let names = |state: &WelcomeState| {
            state
                .ordered_recents()
                .iter()
                .map(|project| project.name.clone())
                .collect::<Vec<_>>()
        };

        // No pins: plain scan order, as `recent` itself.
        assert_eq!(names(&state), ["a.oreel", "b.oreel", "c.oreel"]);
        assert_eq!(state.ordered_recent_indices(), [0, 1, 2]);

        // Pinned first, in pin order (c pinned before a), with the
        // scan data (name/mtime) carried through.
        assert!(state.pin(Path::new("c.oreel")));
        assert!(state.pin(Path::new("a.oreel")));
        assert_eq!(names(&state), ["c.oreel", "a.oreel", "b.oreel"]);
        assert_eq!(state.ordered_recents()[0], recent("c.oreel", Some(at(10))));
        // Display order expressed as full-list indices, and the
        // scan-order views are unchanged.
        assert_eq!(state.ordered_recent_indices(), [2, 0, 1]);
        assert_eq!(state.visible_recent_indices(), [0, 1, 2]);
        assert_eq!(state.visible_ordered_recent_indices(), [2, 0, 1]);

        // A pinned path missing from the scan (deleted file) is
        // skipped in the ordering but kept in `pinned`.
        state.pinned.push(PathBuf::from("gone.oreel"));
        assert!(state.is_pinned(Path::new("gone.oreel")));
        assert_eq!(names(&state), ["c.oreel", "a.oreel", "b.oreel"]);

        // Unpinning c restores a to the head; b keeps its scan slot.
        assert!(state.unpin(Path::new("c.oreel")));
        assert_eq!(names(&state), ["a.oreel", "b.oreel", "c.oreel"]);

        // Filtering composes with the ordering: the visible
        // ordered indices are full-list indices of the matches.
        state.recents_query = "b.oreel".to_string();
        assert_eq!(state.visible_ordered_recent_indices(), [1]);
        state.recents_query = "no-such-project".to_string();
        assert!(state.visible_ordered_recent_indices().is_empty());

        // Ordering is a pure view: neither list changed.
        assert_eq!(state.recent.len(), 3);
        assert_eq!(
            state.pinned,
            vec![PathBuf::from("a.oreel"), PathBuf::from("gone.oreel")]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_toggle_action_stays_on_welcome_and_touches_no_project() {
        let action = WelcomeAction::PinToggle(PathBuf::from("a.oreel"));
        assert!(!action.is_none());
        assert!(!action.enters_editor(), "a pin toggle stays on welcome");

        let mut screen = AppScreen::Welcome;
        assert!(!screen.apply_action(&action));
        assert!(screen.is_welcome());

        let mut project = Some(DefaultProjectState::new(NewProjectSpec::vertical()));
        let before = project.clone();
        let hook = apply_welcome_action(&mut screen, &mut project, action);
        assert_eq!(hook, None);
        assert!(screen.is_welcome());
        assert_eq!(project, before, "PinToggle leaves the project slot alone");
    }

    #[test]
    fn browse_project_action_is_unit_and_stays_on_welcome() {
        // T2196: the unit variant is constructible, is not `None`,
        // and — like PinToggle — never enters the editor nor touches
        // the project slot (the app shell owns the dialog/open).
        let action = WelcomeAction::BrowseProject;
        assert!(!action.is_none());
        assert!(
            !action.enters_editor(),
            "BrowseProject waits for the app-shell dialog"
        );

        let mut screen = AppScreen::Welcome;
        assert!(!screen.apply_action(&action));
        assert!(screen.is_welcome());

        let mut project = Some(DefaultProjectState::new(NewProjectSpec::vertical()));
        let before = project.clone();
        let hook = apply_welcome_action(&mut screen, &mut project, action);
        assert_eq!(hook, None);
        assert!(screen.is_welcome());
        assert_eq!(
            project, before,
            "BrowseProject leaves the project slot alone"
        );
    }

    #[test]
    fn render_smoke_browse_button_renders_without_clicks() {
        // T2196 render smoke (mirrors the pinned/filter smokes):
        // with no recents at all — the case Browse exists for — a
        // no-input frame renders the actions area, emits no action,
        // and leaves state unchanged.
        assert_eq!(BROWSE_PROJECT_TEXT, "Browse for project…");
        let dir = temp_fixture_dir("browse-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert!(state.recent.is_empty());

        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert!(state.recent.is_empty());
        assert_eq!(state.selected, None);
        assert!(state.pinned.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_templates_gallery_scroll_viewport_without_clicks() {
        // T2202 render smoke (mirrors the browse/pinned smokes):
        // the templates gallery now renders inside its own
        // both-axis `ScrollArea` viewport (height-capped, floored
        // at small heights). A no-input frame — the headless
        // harness has a zero-size viewport, exercising the floor —
        // renders without panicking, emits no action, and leaves
        // state (including the gallery pill filter written back
        // after the layout closure) unchanged.
        let dir = temp_fixture_dir("templates-scroll-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert!(state.recent.is_empty());

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                action = show_welcome_panel(ctx, &mut state);
            });
            assert_eq!(action, WelcomeAction::None);
            assert!(state.recent.is_empty());
            assert_eq!(state.selected, None);
            assert_eq!(state.templates_state, TemplatesState::default());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_welcome_page_scroll_without_clicks() {
        // T2401 render smoke (mirrors the templates-scroll smoke
        // above): the whole welcome column now renders inside a
        // page-level vertical `ScrollArea` (with the gallery's own
        // both-axis viewport nested inside it, its height cap now
        // derived from the outer height captured before the page
        // scroll). A no-input frame — the headless harness has a
        // zero-size viewport, exercising the page scroll area at
        // zero height and the gallery cap's floor — renders without
        // panicking, emits no action, and leaves state (including
        // the gallery pill filter written back after the layout
        // closure) unchanged. Populated recents exercise the
        // cap's non-empty reserve branch.
        let dir = temp_fixture_dir("page-scroll-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        state.recent = vec![
            recent("a.oreel", Some(at(20))),
            recent("b.oreel", Some(at(10))),
        ];
        state.selected = Some(0);

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                action = show_welcome_panel(ctx, &mut state);
            });
            assert_eq!(action, WelcomeAction::None);
            assert_eq!(state.recent.len(), 2);
            assert_eq!(state.selected, Some(0));
            assert_eq!(state.templates_state, TemplatesState::default());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn welcome_scrollbar_width_is_wide_at_rest_and_paint_only() {
        // T2698 (T2632 N8): the page bar painted at the egui
        // floating default's `floating_width` (2.0 logical px,
        // the reported sliver) because the global theme pin
        // sets only the hover-expanded `bar_width`. Pin the
        // welcome width and both fields it sets, and that the
        // change is paint-only: `floating_allocated_width`
        // (hence `allocated_width`, the space reserved from
        // the content, vendored `style.rs:593-599`) is exactly
        // the default's, so no layout-gutter change sneaks in
        // and the render smokes above are unchanged. The
        // existing zero-size page-scroll smoke exercises the
        // widened style path in `show_welcome_with_thumb_loader`.
        assert_eq!(WELCOME_SCROLLBAR_WIDTH, 12.0);
        let mut style = egui::Style::default();
        let default_widths = (
            style.spacing.scroll.floating_width,
            style.spacing.scroll.bar_width,
            style.spacing.scroll.allocated_width(),
        );
        assert!(
            default_widths.0 < WELCOME_SCROLLBAR_WIDTH,
            "default at-rest floating width ({}) is the sliver being fixed",
            default_widths.0
        );
        apply_welcome_scrollbar_width(&mut style);
        assert_eq!(
            style.spacing.scroll.floating_width, WELCOME_SCROLLBAR_WIDTH,
            "at-rest floating paint width"
        );
        assert_eq!(
            style.spacing.scroll.bar_width, WELCOME_SCROLLBAR_WIDTH,
            "hover-expanded paint width"
        );
        assert!(style.spacing.scroll.floating, "still floating bars");
        assert_eq!(
            style.spacing.scroll.allocated_width(),
            default_widths.2,
            "paint-only: no allocated gutter added"
        );
    }

    #[test]
    fn gallery_height_floor_is_160_and_budget_wins_above_it() {
        // T2693 (T2632 R1 remainder): the gallery floor was lowered
        // 240 -> 160 px. Pin the value so raising it back is a
        // deliberate test change, and pin the budget semantics of
        // `gallery_max_height`: remaining height (page - consumed
        // above - recents reserve) wins whenever it is at/above
        // the floor; below it the floor is the cap (the gallery
        // scrolls internally, recents stay page-scroll reachable).
        // No test previously pinned the 240 floor (the only 240s
        // in this module are the unrelated fps clamp).
        assert_eq!(GALLERY_MIN_HEIGHT, 160.0);
        // Tall page: budget wins — 1200 - 400 - 140 = 660.
        assert_eq!(gallery_max_height(1200.0, 400.0, 140.0), 660.0);
        // Exactly at the floor: budget == floor.
        assert_eq!(gallery_max_height(700.0, 400.0, 140.0), 160.0);
        // Short page (the screenshot shape): budget 650-400-140 =
        // 110 < floor, so the floor binds — but by 50 px of forced
        // overflow, not the 130 px the old 240 floor forced.
        assert_eq!(gallery_max_height(650.0, 400.0, 140.0), 160.0);
        // Headless zero-size viewport (the render smokes above):
        // negative budget still floors instead of going <= 0.
        assert_eq!(gallery_max_height(0.0, 0.0, 140.0), GALLERY_MIN_HEIGHT);
    }

    #[test]
    fn preset_cards_heading_is_distinct_from_custom_size_form() {
        // T2693: both create paths emit `WelcomeAction::NewProject`
        // (presets here, typed custom size in the app shell's form),
        // so their headings must not collide. The preset heading
        // names the web-parity flow and is not the form's heading.
        assert_eq!(NEW_PROJECT_PRESETS_HEADING_TEXT, "New project presets");
        assert_ne!(NEW_PROJECT_PRESETS_HEADING_TEXT, "Custom size");
        assert_ne!(NEW_PROJECT_PRESETS_HEADING_TEXT, "New project");
        // Both paths converge on the same spec construction outcome:
        // a preset card and a hand-built custom spec with the same
        // dimensions/fps/name are the same `NewProject` payload.
        assert_eq!(
            WelcomeAction::NewProject(ProjectFormat::Horizontal.spec()),
            WelcomeAction::NewProject(
                NewProjectSpec::new(1920, 1080, 30.0),
            )
        );
    }

    #[test]
    fn preset_cards_hint_names_quick_start_vs_custom_size() {
        // T2883 (T2730 R1): the T2693 heading rename stopped the two
        // create paths sharing a title, but nothing on screen said
        // they differ in inputs/timing — a card creates immediately
        // (Untitled, 30 fps preset), the app shell's Custom size form
        // above collects typed values first. Pin the hint copy (and
        // the card CTA it sits over) so dropping back to a bare
        // heading is a deliberate test change, not a silent regression.
        assert_eq!(PRESET_CARD_CREATE_TEXT, "Create project");
        assert_eq!(
            NEW_PROJECT_PRESETS_HINT_TEXT,
            "Quick-start presets create an Untitled project at 30 fps. For your own name, frame rate, or dimensions, use the Custom size form above."
        );
        assert!(NEW_PROJECT_PRESETS_HINT_TEXT.contains("Custom size"));
        assert!(NEW_PROJECT_PRESETS_HINT_TEXT.contains("Untitled"));
        assert!(NEW_PROJECT_PRESETS_HINT_TEXT.contains("30 fps"));
    }

    #[test]
    fn preset_card_aspect_rect_is_proportional_centered_and_degenerate_safe() {
        // T2883 (T2730 R13): pin the pure geometry the card paint
        // uses — each format's shape keeps its own proportions
        // (9:16 tall, 16:9 wide, 1:1 square), fits the offered box,
        // and is centred in it; degenerate inputs paint a
        // zero-size rect instead of panicking or inverting.
        // Epsilon comparisons: the 16:9 width (`36 * 16/9`) is not
        // exact in f32.
        let slot = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(84.0, 36.0));
        for (width, height) in [(1080, 1920), (1920, 1080), (1080, 1080)] {
            let rect = preset_card_aspect_rect(width, height, slot);
            assert!(rect.width() > 0.0 && rect.height() > 0.0);
            assert!(
                (rect.center().x - slot.center().x).abs() < 0.01
                    && (rect.center().y - slot.center().y).abs() < 0.01,
                "centred in the slot for {width}x{height}"
            );
            let want_ratio = width as f32 / height as f32;
            assert!(
                (rect.width() / rect.height() - want_ratio).abs() < 0.01,
                "proportional for {width}x{height}: {}x{}",
                rect.width(),
                rect.height()
            );
            assert!(
                rect.width() <= slot.width() + 0.01 && rect.height() <= slot.height() + 0.01,
                "fits the slot for {width}x{height}"
            );
        }
        // The bounding dimension flips with the box shape.
        let vertical = preset_card_aspect_rect(1080, 1920, slot);
        assert!((vertical.width() - 20.25).abs() < 0.01);
        assert_eq!(vertical.height(), 36.0);
        let square = preset_card_aspect_rect(1080, 1080, slot);
        assert_eq!(square.width(), 36.0);
        assert_eq!(square.height(), 36.0);
        let horizontal = preset_card_aspect_rect(1920, 1080, slot);
        assert!((horizontal.width() - 64.0).abs() < 0.1);
        assert_eq!(horizontal.height(), 36.0);
        let tall_slot = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(36.0, 84.0));
        let tall = preset_card_aspect_rect(1080, 1920, tall_slot);
        assert_eq!(tall.width(), 36.0);
        assert!((tall.height() - 64.0).abs() < 0.1);
        // Degenerate: zero dimension or empty slot -> zero-size rect.
        let zero_dim = preset_card_aspect_rect(0, 1080, slot);
        assert_eq!(zero_dim.width(), 0.0);
        assert_eq!(zero_dim.height(), 0.0);
        let empty = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(0.0, 0.0));
        let zero_slot = preset_card_aspect_rect(1920, 1080, empty);
        assert_eq!(zero_slot.width(), 0.0);
        assert_eq!(zero_slot.height(), 0.0);
        // Card constants: width keeps the pre-T2883 190 px the
        // centred-row leading-space math used (now shared, not a
        // second literal), and the shape box fits its slot row.
        assert_eq!(PRESET_CARD_WIDTH, 190.0);
        assert!(PRESET_CARD_ASPECT_MAX_WIDTH <= PRESET_CARD_WIDTH);
        assert!(PRESET_CARD_ASPECT_MAX_HEIGHT <= PRESET_CARD_ASPECT_SLOT_HEIGHT);
    }

    #[test]
    fn preset_cards_row_fit_table_1454_900_600() {
        // T3002: pin the pure row-fit math extracted from the
        // render site (gallery_grid_leading_space's welcome twin).
        // Row of three 190 px cards + two 8 px gaps = 586 px.
        let gap = 8.0;
        assert_eq!(PRESET_CARD_WIDTH, 190.0);
        assert_eq!(preset_cards_row_width(3, gap), 586.0);
        assert_eq!(preset_cards_row_width(2, gap), 388.0);
        assert_eq!(preset_cards_row_width(1, gap), 190.0);
        assert_eq!(preset_cards_row_width(0, gap), 0.0);
        // Degenerate spacing counts as 0, never negative width.
        assert_eq!(preset_cards_row_width(3, f32::NAN), 570.0);
        assert_eq!(preset_cards_row_width(3, -8.0), 570.0);

        // Leading space: half the slack, clamped at 0; degenerate
        // widths (incl. the headless zero-size smokes' 0) lead 0.
        assert_eq!(preset_cards_leading_space(1454.0, 3, gap), 434.0);
        assert_eq!(preset_cards_leading_space(900.0, 3, gap), 157.0);
        assert_eq!(preset_cards_leading_space(600.0, 3, gap), 7.0);
        assert_eq!(preset_cards_leading_space(586.0, 3, gap), 0.0);
        assert_eq!(preset_cards_leading_space(585.0, 3, gap), 0.0);
        assert_eq!(preset_cards_leading_space(1454.0, 1, gap), 632.0);
        assert_eq!(preset_cards_leading_space(1454.0, 0, gap), 0.0);
        assert_eq!(preset_cards_leading_space(0.0, 3, gap), 0.0);
        assert_eq!(preset_cards_leading_space(-100.0, 3, gap), 0.0);
        assert_eq!(preset_cards_leading_space(f32::INFINITY, 3, gap), 0.0);
        assert_eq!(preset_cards_leading_space(f32::NAN, 3, gap), 0.0);

        // Single-row fit + per-row chunking: three across down to
        // exactly 586 px, then 2 + 1, then the 1-per-row column;
        // degenerate widths always fall back to the column.
        for width in [1454.0, 900.0, 600.0, 586.0] {
            assert!(
                preset_cards_fit_single_row(width, 3, gap),
                "width {width} fits one row"
            );
            assert_eq!(preset_cards_per_row(width, 3, gap), 3, "width {width}");
        }
        assert!(!preset_cards_fit_single_row(585.0, 3, gap));
        assert!(!preset_cards_fit_single_row(0.0, 3, gap));
        assert!(!preset_cards_fit_single_row(f32::INFINITY, 3, gap));
        assert!(!preset_cards_fit_single_row(f32::NAN, 3, gap));
        for (width, want) in [
            (585.0, 2usize),
            (400.0, 2),
            (388.0, 2),
            (387.0, 1),
            (200.0, 1),
            (190.0, 1),
            (100.0, 1),
            (0.0, 1),
            (f32::INFINITY, 1),
            (f32::NAN, 1),
        ] {
            assert_eq!(
                preset_cards_per_row(width, 3, gap),
                want,
                "width {width}"
            );
        }
        assert_eq!(preset_cards_per_row(1454.0, 0, gap), 0);

        // Invariant the render relies on: a chunked row never
        // starts past the point where its own width fits, unless
        // it is the single-card column in a sub-card width.
        for width in [1454.0, 900.0, 600.0, 586.0, 585.0, 400.0, 200.0] {
            let per_row = preset_cards_per_row(width, 3, gap);
            let row_width = preset_cards_row_width(per_row, gap);
            let leading = preset_cards_leading_space(width, per_row, gap);
            assert!(
                leading + row_width <= width || (per_row == 1 && width < PRESET_CARD_WIDTH),
                "width {width}: leading {leading} + row {row_width} must fit"
            );
        }
    }

    #[test]
    fn centered_line_leading_space_centres_on_page_width() {
        // T3077: pin the pure one-line centring math behind
        // `add_page_centered_label` (the title/subtitle/heading
        // lines): half the slack between the captured pre-scroll
        // `page_width` and the measured text width, clamped at 0.
        // Widths mirror the 1454/1550 px DX12 captures.
        assert_eq!(centered_line_leading_space(1454.0, 228.0), 613.0);
        assert_eq!(centered_line_leading_space(1454.0, 466.0), 494.0);
        assert_eq!(centered_line_leading_space(1550.0, 230.0), 660.0);
        assert_eq!(centered_line_leading_space(900.0, 100.0), 400.0);
        assert_eq!(centered_line_leading_space(600.0, 600.0), 0.0);
        // Text wider than the page never leads negative.
        assert_eq!(centered_line_leading_space(600.0, 700.0), 0.0);
        // Degenerate inputs (incl. the headless zero-size smokes'
        // 0 page width) lead 0: left-packed, never off-screen.
        assert_eq!(centered_line_leading_space(0.0, 100.0), 0.0);
        assert_eq!(centered_line_leading_space(-100.0, 100.0), 0.0);
        assert_eq!(centered_line_leading_space(f32::INFINITY, 100.0), 0.0);
        assert_eq!(centered_line_leading_space(f32::NAN, 100.0), 0.0);
        assert_eq!(centered_line_leading_space(1454.0, 0.0), 0.0);
        assert_eq!(centered_line_leading_space(1454.0, -10.0), 0.0);
        assert_eq!(centered_line_leading_space(1454.0, f32::INFINITY), 0.0);
        assert_eq!(centered_line_leading_space(1454.0, f32::NAN), 0.0);
    }

    #[test]
    fn render_smoke_preset_cards_at_sized_widths_render_without_clicks() {
        // T3002: sized-viewport counterpart to the zero-size
        // smoke below — exercises the wrapped-hint allocation,
        // the chunked centred rows (3 across at 1454/900/600,
        // wrapping at 400) and the pinned-width card scopes. A
        // no-input frame at each width emits no action and
        // leaves the (empty) recents state unchanged: cards
        // create only on an actual click, at any width.
        let dir = temp_fixture_dir("preset-cards-sized");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert!(state.recent.is_empty());

        let ctx = egui::Context::default();
        for width in [1454.0, 900.0, 600.0, 400.0] {
            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    action = show_welcome_panel(ctx, &mut state);
                },
            );
            assert_eq!(action, WelcomeAction::None, "width {width}");
            assert!(state.recent.is_empty(), "width {width}");
            assert_eq!(state.selected, None, "width {width}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_preset_cards_render_without_clicks() {
        // T2883 (T2730 R13/R1) render smoke (mirrors the browse /
        // page-scroll smokes): a no-input frame renders the new
        // scope preset cards (shape-slot allocation + painter rect
        // per card at the headless harness's zero-size viewport),
        // emits no action, and leaves state unchanged — the cards
        // create only on an actual click (shape, gap, or their
        // Create button), never as a render side effect.
        // T3002: at this zero-size viewport the captured page
        // width is degenerate, so the cards take the
        // one-per-row column and the hints the plain-label
        // fallback — both must still render without panicking
        // (sized-width rendering is covered by
        // `render_smoke_preset_cards_at_sized_widths_…` above).
        let dir = temp_fixture_dir("preset-cards-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert!(state.recent.is_empty());

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                action = show_welcome_panel(ctx, &mut state);
            });
            assert_eq!(action, WelcomeAction::None);
            assert!(state.recent.is_empty());
            assert_eq!(state.selected, None);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_pinned_recents_render_without_clicks() {
        let dir = temp_fixture_dir("pin-render");
        let mut state = WelcomeState::with_dir(&dir);
        // T1132: settle the async scan before hand-assigning (see
        // the filter render smoke).
        poll_until_scanned(&mut state);
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];
        assert!(state.pin(Path::new("c.oreel")));
        state.selected = Some(0);
        assert_eq!(state.visible_ordered_recent_indices(), [2, 0, 1]);

        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        // No clicks: nothing toggles, opens, or moves; the pinned
        // ordering and the full-list selection survive the render.
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(state.pinned, vec![PathBuf::from("c.oreel")]);
        assert_eq!(state.recent.len(), 3);
        assert_eq!(state.selected, Some(0));
        assert_eq!(
            state.selected_project().map(|project| project.name.as_str()),
            Some("a.oreel"),
            "selection still indexes the full scan list, not the display order"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- recents filter (T875) -----------------------------------------
    //
    // Mapping decision: filtering is view-only. The panel renders
    // `filtered_recent_indices` (full-list indices) instead of
    // positions in the filtered view, so `selected`, the row
    // Open/Remove buttons and `selected_project` keep indexing the
    // full `recent` list; a query that hides the selected row does
    // not move or clear the selection (see
    // `welcome_state_visible_recents_preserves_full_list_and_selection`).

    /// Three projects whose match sources differ on purpose:
    /// `[0]` matches `"film"` only via `name`, `[1]` matches
    /// `"beta"` only via its path's file name, and `[2]` matches
    /// `"archive"` only via a directory component of its full path.
    fn filter_fixture() -> Vec<RecentProject> {
        vec![
            RecentProject {
                name: "My Film.oreel".to_string(),
                path: PathBuf::from("projects/alpha.oreel"),
                modified: Some(at(30)),
            },
            RecentProject {
                name: "b.oreel".to_string(),
                path: PathBuf::from("projects/Beta Reel.oreel"),
                modified: Some(at(20)),
            },
            RecentProject {
                name: "c.oreel".to_string(),
                path: PathBuf::from("archive/Gamma.oreel"),
                modified: Some(at(10)),
            },
        ]
    }

    #[test]
    fn filter_recents_substring_case_trim_and_blank_query() {
        let list = filter_fixture();

        // Blank/whitespace-only queries match everything, cloned:
        // mutating a returned entry does not touch the source list.
        for query in ["", "   ", "\t"] {
            let cloned = filter_recents(&list, query);
            assert_eq!(cloned, list, "blank query {query:?} returns all");
        }
        let mut cloned = filter_recents(&list, "");
        cloned[0].name = "changed.oreel".to_string();
        assert_eq!(list[0].name, "My Film.oreel", "results are clones");

        // Trimmed, case-insensitive substring match on the name.
        assert_eq!(filter_recents(&list, "  film "), list[0..1].to_vec());
        assert_eq!(filter_recents(&list, "FILM"), list[0..1].to_vec());
        assert_eq!(filter_recents(&list, "my fi"), list[0..1].to_vec());

        // No match at all -> empty, and an empty source stays empty.
        assert!(filter_recents(&list, "no-such-project").is_empty());
        assert!(filter_recents(&[], "film").is_empty());
        assert!(filter_recents(&[], "").is_empty());
    }

    #[test]
    fn filter_recents_matches_file_name_and_full_path() {
        let list = filter_fixture();

        // File name of the path (`Beta Reel.oreel`), which the
        // hand-built `name` (`b.oreel`) does not contain.
        assert_eq!(filter_recents(&list, "beta reel"), list[1..2].to_vec());
        assert_eq!(filter_recents(&list, "BETA"), list[1..2].to_vec());

        // Directory components only present in the full path string.
        assert_eq!(filter_recents(&list, "archive"), list[2..3].to_vec());
        assert_eq!(filter_recents(&list, "projects"), list[0..2].to_vec());

        // A query hitting every entry via the shared extension.
        assert_eq!(filter_recents(&list, "OREEL"), list);
    }

    #[test]
    fn filtered_recent_indices_maps_to_original_positions() {
        let list = filter_fixture();

        assert_eq!(filtered_recent_indices(&list, ""), [0, 1, 2]);
        assert_eq!(filtered_recent_indices(&list, "  film "), [0]);
        assert_eq!(filtered_recent_indices(&list, "BETA"), [1]);
        assert_eq!(filtered_recent_indices(&list, "archive"), [2]);
        assert_eq!(filtered_recent_indices(&list, "projects"), [0, 1]);
        assert_eq!(filtered_recent_indices(&list, "nope"), Vec::<usize>::new());
        assert_eq!(filtered_recent_indices(&[], "film"), Vec::<usize>::new());

        // The two forms agree for every query shape: `filter_recents`
        // is exactly the indexed subset, in original (ascending)
        // order — so a rendered row can always recover its
        // full-list index via `filtered_recent_indices`.
        for query in ["", "film", "BETA", "archive", "projects", "oreel", "nope"] {
            let indices = filtered_recent_indices(&list, query);
            let filtered = filter_recents(&list, query);
            assert_eq!(filtered.len(), indices.len(), "{query}");
            for (project, &index) in filtered.iter().zip(&indices) {
                assert_eq!(project, &list[index], "{query} via index {index}");
            }
            assert!(
                indices.windows(2).all(|pair| pair[0] < pair[1]),
                "{query}: indices ascending, got {indices:?}"
            );
        }
    }

    #[test]
    fn show_recents_clear_non_blank_trimmed_only() {
        // T2449 table: blank-after-trim hides Clear (a
        // whitespace-only query already matches everything — see
        // `filter_recents`), any non-blank trimmed content shows
        // it (the media pool's T2231 non-blank `filter_query`
        // condition, mirrored).
        for query in ["", "   ", "\t", " \n "] {
            assert!(!show_recents_clear(query), "{query:?} hides Clear");
        }
        for query in ["film", " film ", "a", "\tbeta\n"] {
            assert!(show_recents_clear(query), "{query:?} shows Clear");
        }
    }

    #[test]
    fn welcome_state_visible_recents_preserves_full_list_and_selection() {
        let dir = temp_fixture_dir("filter-state");
        let fixture = filter_fixture();
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(state.recents_query, "", "default query is blank");

        state.recent = fixture.clone();
        assert_eq!(state.visible_recents(), fixture, "blank query shows all");
        assert_eq!(state.visible_recent_indices(), [0, 1, 2]);

        // Selecting the last row, then filtering it out of view:
        // the full list and the (full-list) selection are untouched.
        state.selected = Some(2);
        state.recents_query = "film".to_string();
        assert_eq!(state.visible_recents(), fixture[0..1].to_vec());
        assert_eq!(state.visible_recent_indices(), [0]);
        assert_eq!(state.recent, fixture, "filtering never mutates the list");
        assert_eq!(state.selected, Some(2), "hidden selection is preserved");
        assert_eq!(state.selected_project(), Some(&fixture[2]));

        // The panel's row-click mapping: take the original index
        // from `visible_recent_indices` and `select` it — the
        // selection lands on that project in the full list, not on
        // the row at the same position in the filtered view.
        assert!(state.select(state.visible_recent_indices()[0]));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.selected_project(), Some(&fixture[0]));

        state.recents_query = "archive".to_string();
        assert_eq!(state.visible_recent_indices(), [2]);
        assert!(state.select(state.visible_recent_indices()[0]));
        assert_eq!(state.selected, Some(2));
        assert_eq!(state.selected_project(), Some(&fixture[2]));

        // Clearing the query restores every row, selection intact.
        state.recents_query.clear();
        assert_eq!(state.visible_recents(), fixture);
        assert_eq!(state.selected, Some(2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_welcome_with_filtered_and_unmatched_recents() {
        let dir = temp_fixture_dir("filter-render");
        let mut state = WelcomeState::with_dir(&dir);
        // T1132: settle the async scan before hand-assigning the
        // fixture, or its (empty) result would clear it at the
        // render-time poll.
        poll_until_scanned(&mut state);
        state.recent = filter_fixture();
        state.selected = Some(2);
        let ctx = egui::Context::default();
        // Sentinel: proves each `run` actually produced its action.
        let sentinel = WelcomeAction::NewProject(NewProjectSpec::vertical());

        // No-match query: the `NO_MATCHING_RECENT_TEXT` branch
        // renders, nothing is clicked, the query field round-trips
        // and the full list/selection are preserved.
        state.recents_query = "no-such-project".to_string();
        let mut action = sentinel.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(state.recents_query, "no-such-project");
        assert_eq!(state.recent.len(), 3);
        assert_eq!(state.selected, Some(2));

        // Matching query: the single filtered row renders.
        state.recents_query = "film".to_string();
        let mut action = sentinel.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(state.visible_recent_indices(), [0]);
        assert_eq!(state.selected, Some(2), "selection survives rendering");

        // Blank query: the full list renders again.
        state.recents_query = String::new();
        let mut action = sentinel;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(state.visible_recent_indices(), [0, 1, 2]);
        assert_eq!(state.selected, Some(2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_recents_clear_button_renders_without_clicks() {
        // T2449 render smoke (mirrors the filtered-recents smoke
        // above): a non-blank query renders the header Clear
        // button, a blank one does not (see `show_recents_clear`);
        // a no-click frame emits no action and does not clear the
        // query — the click itself is the deferred flag +
        // `recents_query.clear()` after the layout closure, which
        // the headless harness cannot click, so this smoke proves
        // the render/no-click round-trip only (like the browse
        // smoke). Both the matching and no-match queries show
        // Clear; the no-match case is the T2231 media-pool shape.
        let dir = temp_fixture_dir("clear-render");
        let mut state = WelcomeState::with_dir(&dir);
        // T1132: settle the async scan before hand-assigning the
        // fixture, or its (empty) result would clear it at the
        // render-time poll.
        poll_until_scanned(&mut state);
        state.recent = filter_fixture();
        state.selected = Some(2);
        let ctx = egui::Context::default();
        // Sentinel: proves each `run` actually produced its action.
        let sentinel = WelcomeAction::NewProject(NewProjectSpec::vertical());

        for (query, visible) in [
            ("film", vec![0usize]),
            ("no-such-project", Vec::<usize>::new()),
            ("", vec![0usize, 1, 2]),
        ] {
            state.recents_query = query.to_string();
            assert_eq!(
                show_recents_clear(&state.recents_query),
                !query.trim().is_empty(),
                "{query:?} Clear visibility"
            );
            let mut action = sentinel.clone();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                action = show_welcome_panel(ctx, &mut state);
            });
            assert_eq!(action, WelcomeAction::None, "{query:?} no-click action");
            assert_eq!(
                state.recents_query, query,
                "{query:?} survives a no-click render"
            );
            assert_eq!(state.visible_recent_indices(), visible, "{query:?} rows");
            assert_eq!(state.selected, Some(2), "{query:?} selection preserved");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- recents keyboard navigation (T989) ---------------------------
    //
    // CLAMP semantics (no wrap): see `move_recent_selection`.

    #[test]
    fn move_recent_selection_clamps_no_wrap_none_start_and_empty() {
        // (current, len, delta, expected)
        let cases = [
            // Empty list: always `None`.
            (None, 0, 1, None),
            (None, 0, -1, None),
            (None, 0, 0, None),
            (Some(0), 0, 1, None),
            (Some(2), 0, -1, None),
            // No selection yet: direction picks an end row, any
            // magnitude; zero keeps `None`.
            (None, 3, 1, Some(0)),
            (None, 3, 99, Some(0)),
            (None, 3, -1, Some(2)),
            (None, 3, -99, Some(2)),
            (None, 3, 0, None),
            (None, 1, 1, Some(0)),
            (None, 1, -1, Some(0)),
            // Ordinary moves, including a zero delta.
            (Some(0), 3, 1, Some(1)),
            (Some(1), 3, 1, Some(2)),
            (Some(1), 3, -1, Some(0)),
            (Some(1), 3, 0, Some(1)),
            // Clamp at the edges — never wrap to the other end.
            (Some(2), 3, 1, Some(2)),
            (Some(0), 3, -1, Some(0)),
            (Some(2), 3, 99, Some(2)),
            (Some(0), 3, -99, Some(0)),
            (Some(1), 3, 99, Some(2)),
            (Some(1), 3, -99, Some(0)),
            // Single row: every move stays put.
            (Some(0), 1, 1, Some(0)),
            (Some(0), 1, -1, Some(0)),
            (Some(0), 1, 0, Some(0)),
            // Stale out-of-bounds selection clamps back in bounds.
            (Some(99), 3, 0, Some(2)),
            (Some(99), 3, 1, Some(2)),
            (Some(99), 3, -1, Some(2)),
            (Some(4), 3, -99, Some(0)),
        ];
        for (current, len, delta, expected) in cases {
            assert_eq!(
                move_recent_selection(current, len, delta),
                expected,
                "current={current:?} len={len} delta={delta}"
            );
        }
    }

    // -- recents visible selection (T1826) ------------------------------
    //
    // Visible-ordered stepping over `visible_ordered_recent_indices`
    // (pinned-first, filtered by the recents query), mapping back to
    // full-list indices in `selected`: see `move_recents_selection`.
    // CLAMP, no wrap, as in T989 above.

    #[test]
    fn move_recents_selection_unfiltered_clamps_both_ends_and_none_start() {
        let dir = temp_fixture_dir("visible-selection-unfiltered");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = filter_fixture();
        assert_eq!(state.visible_ordered_recent_indices(), [0, 1, 2]);
        assert!(state.pinned.is_empty());
        assert_eq!(state.recents_query, "");

        // Ordinary moves; the return value is the new selection.
        state.selected = Some(0);
        assert_eq!(move_recents_selection(&mut state, 1), Some(1));
        assert_eq!(state.selected, Some(1));
        assert_eq!(move_recents_selection(&mut state, 1), Some(2));

        // Clamp at the last row — never wrap to the first.
        assert_eq!(move_recents_selection(&mut state, 1), Some(2));
        assert_eq!(
            move_recents_selection(&mut state, 99),
            Some(2),
            "a large positive delta clamps at the last row"
        );

        // Back up, then clamp at the first row.
        assert_eq!(move_recents_selection(&mut state, -1), Some(1));
        assert_eq!(move_recents_selection(&mut state, -99), Some(0));
        assert_eq!(
            move_recents_selection(&mut state, -1),
            Some(0),
            "moving up from the first row clamps, never wraps"
        );

        // From no selection the direction picks an end row.
        state.selected = None;
        assert_eq!(move_recents_selection(&mut state, 1), Some(0));
        state.selected = None;
        assert_eq!(move_recents_selection(&mut state, -1), Some(2));

        // A zero delta keeps a visible selection, and keeps `None`.
        state.selected = Some(1);
        assert_eq!(move_recents_selection(&mut state, 0), Some(1));
        state.selected = None;
        assert_eq!(move_recents_selection(&mut state, 0), None);
        assert_eq!(state.selected, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_recents_selection_filtered_and_pinned_maps_to_full_indices() {
        let dir = temp_fixture_dir("visible-selection-filtered");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = vec![
            RecentProject {
                name: "alpha one.oreel".to_string(),
                path: PathBuf::from("alpha-one.oreel"),
                modified: Some(at(40)),
            },
            RecentProject {
                name: "beta.oreel".to_string(),
                path: PathBuf::from("beta.oreel"),
                modified: Some(at(30)),
            },
            RecentProject {
                name: "alpha two.oreel".to_string(),
                path: PathBuf::from("alpha-two.oreel"),
                modified: Some(at(20)),
            },
            RecentProject {
                name: "gamma.oreel".to_string(),
                path: PathBuf::from("gamma.oreel"),
                modified: Some(at(10)),
            },
        ];
        // "alpha" renders full-list rows 0 and 2 only.
        state.recents_query = "alpha".to_string();
        assert_eq!(state.visible_ordered_recent_indices(), [0, 2]);

        // +1 from visible row 0 lands on full-list row 2, skipping
        // the hidden row 1 — positions are not identities.
        state.selected = Some(0);
        assert_eq!(move_recents_selection(&mut state, 1), Some(2));
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("alpha two.oreel")
        );
        // Clamps at the last *visible* row: no step to hidden row 3
        // and no wrap back to row 0.
        assert_eq!(move_recents_selection(&mut state, 1), Some(2));
        assert_eq!(move_recents_selection(&mut state, 99), Some(2));
        assert_eq!(move_recents_selection(&mut state, -1), Some(0));
        assert_eq!(
            move_recents_selection(&mut state, -1),
            Some(0),
            "clamps at the first visible row"
        );

        // A selection the filter hides has no visible position: the
        // sign of the delta picks the first/last visible row,
        // whatever the magnitude.
        state.selected = Some(1);
        assert!(!recents_selection_is_visible(&state));
        assert_eq!(
            move_recents_selection(&mut state, 1),
            Some(0),
            "positive delta from a hidden selection selects the first visible row"
        );
        state.selected = Some(3);
        assert_eq!(
            move_recents_selection(&mut state, -1),
            Some(2),
            "negative delta from a hidden selection selects the last visible row"
        );
        state.selected = Some(1);
        assert_eq!(
            move_recents_selection(&mut state, 99),
            Some(0),
            "a large delta from hidden still lands on the end row, not deeper"
        );
        // ... except a zero delta, which is a documented no-op.
        state.selected = Some(1);
        assert_eq!(move_recents_selection(&mut state, 0), Some(1));
        assert_eq!(state.selected, Some(1));
        assert!(!recents_selection_is_visible(&state));

        // Pinned-first is the order stepped over: with c (full-list
        // row 2) pinned and a blank query the rendered order is
        // [2, 0, 1], and moves map back to those full-list indices.
        state.recent = vec![
            recent("a.oreel", Some(at(30))),
            recent("b.oreel", Some(at(20))),
            recent("c.oreel", Some(at(10))),
        ];
        state.recents_query.clear();
        assert!(state.pin(Path::new("c.oreel")));
        assert_eq!(state.visible_ordered_recent_indices(), [2, 0, 1]);
        state.selected = Some(2);
        assert_eq!(move_recents_selection(&mut state, 1), Some(0));
        assert_eq!(move_recents_selection(&mut state, 1), Some(1));
        assert_eq!(
            move_recents_selection(&mut state, 1),
            Some(1),
            "clamps at the last rendered row"
        );
        assert_eq!(move_recents_selection(&mut state, -1), Some(0));
        assert_eq!(move_recents_selection(&mut state, -1), Some(2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_recents_selection_empty_clears_and_stale_picks_visible_end() {
        let dir = temp_fixture_dir("visible-selection-empty-stale");
        let mut state = WelcomeState::with_dir(&dir);

        // Empty list: every move clears the selection, even a stale
        // one, and the first/last helpers agree.
        state.recent = vec![];
        state.selected = Some(0);
        assert_eq!(move_recents_selection(&mut state, 1), None);
        assert_eq!(state.selected, None);
        state.selected = Some(0);
        assert_eq!(move_recents_selection(&mut state, -1), None);
        assert_eq!(state.selected, None);
        assert_eq!(select_first_visible(&mut state), None);
        assert_eq!(select_last_visible(&mut state), None);
        assert_eq!(state.selected, None);
        assert!(!recents_selection_is_visible(&state));

        // Non-empty list whose query matches nothing: no visible
        // entries, so the selection is cleared the same way.
        state.recent = filter_fixture();
        state.recents_query = "no-such-project".to_string();
        assert!(state.visible_ordered_recent_indices().is_empty());
        state.selected = Some(0);
        assert_eq!(move_recents_selection(&mut state, -1), None);
        assert_eq!(state.selected, None);
        assert!(!recents_selection_is_visible(&state));

        // Stale out-of-bounds selection (blank query again): it has
        // no visible position, so the delta sign picks an end row.
        state.recents_query.clear();
        assert_eq!(state.visible_ordered_recent_indices(), [0, 1, 2]);
        state.selected = Some(99);
        assert!(!recents_selection_is_visible(&state));
        assert_eq!(
            move_recents_selection(&mut state, 1),
            Some(0),
            "positive delta from a stale selection selects the first visible row"
        );
        state.selected = Some(99);
        assert_eq!(
            move_recents_selection(&mut state, -1),
            Some(2),
            "negative delta from a stale selection selects the last visible row"
        );
        state.selected = Some(99);
        assert_eq!(move_recents_selection(&mut state, 99), Some(0));
        // A zero delta is a no-op and leaves the stale index as-is.
        state.selected = Some(99);
        assert_eq!(move_recents_selection(&mut state, 0), Some(99));
        assert_eq!(state.selected, Some(99));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_first_last_visible_and_selection_is_visible() {
        let dir = temp_fixture_dir("visible-selection-helpers");
        let fixture = filter_fixture();
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = fixture.clone();

        // No selection is never visible.
        state.selected = None;
        assert!(!recents_selection_is_visible(&state));

        // "projects" renders full-list rows 0 and 1 (row 2 is under
        // `archive/`); the helpers select by full-list index.
        state.recents_query = "projects".to_string();
        assert_eq!(state.visible_ordered_recent_indices(), [0, 1]);
        assert_eq!(select_first_visible(&mut state), Some(0));
        assert_eq!(state.selected, Some(0));
        assert!(recents_selection_is_visible(&state));
        assert_eq!(state.selected_project(), Some(&fixture[0]));
        assert_eq!(select_last_visible(&mut state), Some(1));
        assert_eq!(state.selected, Some(1));
        assert!(recents_selection_is_visible(&state));
        assert_eq!(state.selected_project(), Some(&fixture[1]));

        // A hidden selection is not visible, until a helper (or a
        // move) puts the selection back on a rendered row.
        state.selected = Some(2);
        assert!(!recents_selection_is_visible(&state));
        assert_eq!(select_first_visible(&mut state), Some(0));
        assert!(recents_selection_is_visible(&state));

        // First/last follow the pinned-first rendered order, not
        // scan order: pinning row 2 makes it the first visible row.
        state.recents_query.clear();
        assert!(state.pin(Path::new("archive/Gamma.oreel")));
        assert_eq!(state.visible_ordered_recent_indices(), [2, 0, 1]);
        assert_eq!(select_first_visible(&mut state), Some(2));
        assert_eq!(select_last_visible(&mut state), Some(1));

        // No visible rows: both helpers clear the selection.
        state.recents_query = "no-such-project".to_string();
        assert_eq!(select_first_visible(&mut state), None);
        assert_eq!(state.selected, None);
        assert!(!recents_selection_is_visible(&state));
        state.selected = Some(0);
        assert_eq!(select_last_visible(&mut state), None);
        assert_eq!(state.selected, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn visible_and_hidden_recent_count_filtered_and_unfiltered() {
        let dir = temp_fixture_dir("visible-hidden-counts");
        let mut state = WelcomeState::with_dir(&dir);
        state.recent = filter_fixture();

        // Unfiltered (blank and whitespace-only queries match
        // everything): all rows visible, none hidden.
        for query in ["", "   "] {
            state.recents_query = query.to_string();
            assert_eq!(state.visible_ordered_recent_indices(), [0, 1, 2]);
            assert_eq!(visible_recent_count(&state), 3, "query {query:?}");
            assert_eq!(hidden_recent_count(&state), 0, "query {query:?}");
            assert_eq!(
                visible_recent_count(&state) + hidden_recent_count(&state),
                state.recent.len(),
                "query {query:?}"
            );
        }

        // Filtered: "projects" renders rows 0 and 1 only (row 2 is
        // under `archive/`), so one entry is hidden.
        state.recents_query = "projects".to_string();
        assert_eq!(state.visible_ordered_recent_indices(), [0, 1]);
        assert_eq!(visible_recent_count(&state), 2);
        assert_eq!(hidden_recent_count(&state), 1);

        // A query matching nothing hides every entry.
        state.recents_query = "no-such-project".to_string();
        assert_eq!(visible_recent_count(&state), 0);
        assert_eq!(hidden_recent_count(&state), 3);

        // Pinning reorders but never hides: unfiltered counts are
        // unchanged, and the hidden count only tracks the filter.
        state.recents_query.clear();
        assert!(state.pin(Path::new("archive/Gamma.oreel")));
        assert_eq!(state.visible_ordered_recent_indices(), [2, 0, 1]);
        assert_eq!(visible_recent_count(&state), 3);
        assert_eq!(hidden_recent_count(&state), 0);
        state.recents_query = "projects".to_string();
        assert_eq!(visible_recent_count(&state), 2);
        assert_eq!(hidden_recent_count(&state), 1);

        // Pure views: counting never mutated the full list.
        assert_eq!(state.recent, filter_fixture());

        // Empty list: both counts are zero, filtered or not.
        state.recent = vec![];
        assert_eq!(visible_recent_count(&state), 0);
        assert_eq!(hidden_recent_count(&state), 0);
        state.recents_query.clear();
        assert_eq!(visible_recent_count(&state), 0);
        assert_eq!(hidden_recent_count(&state), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_recents_keyboard_navigation_moves_and_opens() {
        use egui::{Event, Modifiers, RawInput};

        // One synthetic key tap per `ctx.run` frame (release then
        // press, the transport-tests pattern: egui tracks
        // `keys_down` across frames and would rewrite a re-press
        // of a still-down synthetic key to a repeat). The sentinel
        // proves each run actually produced its action.
        fn run_key(
            ctx: &egui::Context,
            state: &mut WelcomeState,
            key: egui::Key,
        ) -> WelcomeAction {
            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let ev = |pressed: bool| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            let _ = ctx.run(
                RawInput {
                    events: vec![ev(false), ev(true)],
                    ..Default::default()
                },
                |ctx| {
                    action = show_welcome_panel(ctx, &mut *state);
                },
            );
            action
        }

        let dir = temp_fixture_dir("keyboard-nav-render");
        let mut state = WelcomeState::with_dir(&dir);
        // T1132: settle the async scan before hand-assigning the
        // fixture (see `render_smoke_welcome_with_filtered...`).
        poll_until_scanned(&mut state);
        let fixture = filter_fixture();
        state.recent = fixture.clone();
        state.selected = Some(0);
        let ctx = egui::Context::default();

        // Down moves, then clamps at the last row (no wrap to 0).
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowDown),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowDown),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(2));
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowDown),
            WelcomeAction::None
        );
        assert_eq!(
            state.selected,
            Some(2),
            "ArrowDown at the last row clamps, never wraps"
        );

        // Up moves back and clamps at the first row.
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowUp),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowUp),
            WelcomeAction::None
        );
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowUp),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(0));

        // From no selection: Down picks the first row, Up the last.
        state.selected = None;
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowDown),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(0));
        state.selected = None;
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowUp),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(2));

        // Enter opens the selected recent (full-list index 2) and
        // leaves the selection where it was.
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::Enter),
            WelcomeAction::OpenProject(fixture[2].path.clone())
        );
        assert_eq!(state.selected, Some(2));

        // T875 filter active: navigation still moves over the
        // *full* list (selected row 2 is hidden by "film", and
        // row 1 is hidden too), and Enter opens that hidden
        // selection exactly like the Open button does. The query
        // itself is untouched.
        state.recents_query = "film".to_string();
        assert_eq!(state.visible_recent_indices(), [0]);
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowUp),
            WelcomeAction::None
        );
        assert_eq!(state.selected, Some(1), "full-list move under a filter");
        assert_eq!(state.recents_query, "film");
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::Enter),
            WelcomeAction::OpenProject(fixture[1].path.clone())
        );
        state.recents_query.clear();

        // Empty list: arrows and Enter are no-ops.
        state.recent.clear();
        state.selected = None;
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::ArrowDown),
            WelcomeAction::None
        );
        assert_eq!(state.selected, None);
        assert_eq!(
            run_key(&ctx, &mut state, egui::Key::Enter),
            WelcomeAction::None
        );
        assert_eq!(state.selected, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_recents_keyboard_navigation_blocks_only_text_edit_focus() {
        use egui::{Event, Modifiers, RawInput};

        // One synthetic key tap (release then press, as in
        // `render_smoke_recents_keyboard_navigation_moves_and_opens`)
        // for the key frame of each arm below.
        fn key_tap_input(key: egui::Key) -> RawInput {
            let ev = |pressed: bool| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            RawInput {
                events: vec![ev(false), ev(true)],
                ..Default::default()
            }
        }

        let dir = temp_fixture_dir("keyboard-nav-focus-gate");
        let mut state = WelcomeState::with_dir(&dir);
        // T1132: settle the async scan before hand-assigning the
        // fixture (see `render_smoke_recents_keyboard_navigation_moves_and_opens`).
        poll_until_scanned(&mut state);
        let fixture = filter_fixture();
        state.recent = fixture.clone();
        state.selected = Some(0);
        let ctx = egui::Context::default();

        // T2282: a focused button must not block nav. There is no
        // welcome-side focus harness that can focus a widget inside
        // `show_welcome_panel` (it returns no response handles), so
        // mirror the T2272 poll-level harness (`shortcuts_help` /
        // `timeline`): stand-in `request_focus()` in one frame, an
        // EMPTY-input probe frame that re-renders the stand-in, then
        // a separate key frame. The probe is id-agnostic — any
        // non-text focused id reads the same.
        //
        // T2293: the probe and the key must not share a frame (the
        // old harness did, without re-rendering the stand-in, and
        // CI read the gate focus as `None`). In egui 0.29.1 an
        // un-locked `ArrowDown` press only records a focus
        // direction at pass start; at `end_pass` egui moves focus
        // in that direction and its dead-man switch clears focus
        // whose id was not used that pass — so on a discarded
        // re-pass of the same `ctx.run` the closure re-reads focus
        // after it has already been moved/cleared. The empty probe
        // frame (no direction, stand-in re-rendered, id used)
        // holds focus deterministically and is where the focus /
        // probe / `wants_keyboard_input` asserts live; the key
        // frame asserts only the selection outcome.
        //
        // Frame 1 (both arms): render the stand-in, request focus.
        let mut button_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });

        // Frame 2 (button, empty probe — the `timeline` mirror):
        // read focus/probe at the top, re-render the stand-in.
        let mut focused_at_gate: Option<egui::Id> = None;
        let mut wants_any_focus = false;
        let mut text_focused = true;
        let _ = ctx.run(RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            wants_any_focus = ctx.wants_keyboard_input();
            text_focused = crate::shortcuts_help::focused_widget_is_text_edit(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.button("Activate");
            });
        });
        assert_eq!(
            focused_at_gate, button_id,
            "harness: button must hold focus at the gate"
        );
        assert!(
            wants_any_focus,
            "harness: a focused button makes egui 0.29 wants_keyboard_input true (the old gate would have blocked)"
        );
        assert!(!text_focused, "focused button must not read as text focus");
        assert_eq!(state.selected, Some(0), "empty probe frame must not navigate");

        // Frame 3 (button, key): `show_welcome_panel` owns the
        // frame's `CentralPanel`, so the stand-in cannot be
        // re-rendered inside it as in the `app`/`keyframes`
        // harnesses; re-render it in an `Area` before the panel
        // and re-request focus, so the gate inside
        // `show_welcome_panel` reads a genuinely focused button
        // on the pass carrying the arrow event. No focus-id assert
        // here: `end_pass` focus movement after the gate is
        // expected and irrelevant to the outcome.
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(key_tap_input(egui::Key::ArrowDown), |ctx| {
            egui::Area::new(egui::Id::new("focus-gate-button-stand-in")).show(ctx, |ui| {
                let response = ui.button("Activate");
                response.request_focus();
            });
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(
            state.selected,
            Some(1),
            "T2282: ArrowDown must move with a button focused"
        );

        // A focused text edit still blocks: this stands in for the
        // recents search field, whose response `show_welcome_panel`
        // does not return (see above) — the probe only asks whether
        // the focused id carries a `TextEditState`. Enter shares
        // the same gate block, so one arrow proves both keys.
        //
        // Frame 1 (text): render the stand-in, request focus.
        let mut text = String::from("hi");
        let mut text_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });

        // Frame 2 (text, empty probe — the `timeline` mirror).
        focused_at_gate = None;
        wants_any_focus = false;
        text_focused = false;
        let _ = ctx.run(RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            wants_any_focus = ctx.wants_keyboard_input();
            text_focused = crate::shortcuts_help::focused_widget_is_text_edit(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.add(egui::TextEdit::singleline(&mut text));
            });
        });
        assert_eq!(
            focused_at_gate, text_id,
            "harness: text edit must hold focus at the gate"
        );
        assert!(
            wants_any_focus,
            "harness: a focused text edit makes egui 0.29 wants_keyboard_input true"
        );
        assert!(text_focused, "focused text edit must read as text focus");
        assert_eq!(state.selected, Some(1), "empty probe frame must not navigate");

        // Frame 3 (text, key): same `Area` stand-in as the button
        // arm, reusing the frame-1 id explicitly so the re-rendered
        // widget is the focused one; the gate must still block.
        let text_id = text_id.expect("harness: text stand-in id from frame 1");
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(key_tap_input(egui::Key::ArrowDown), |ctx| {
            egui::Area::new(egui::Id::new("focus-gate-text-stand-in")).show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
                response.request_focus();
            });
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(
            state.selected,
            Some(1),
            "focused text edit keeps its arrows: no nav move"
        );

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
        // T1132: the scan is async now; poll it in instead of
        // reading `recent` synchronously off the constructor.
        poll_until_scanned(&mut state);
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
        // Refresh is stale-while-revalidate: the old list stays
        // until the new scan polls in.
        assert_eq!(state.recent.len(), 1, "refresh keeps old rows until polled");
        poll_until_scanned(&mut state);
        assert_eq!(state.recent.len(), 2);
        assert!(state.selected.is_some_and(|i| i < state.recent.len()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- async recents scan (T1132) ------------------------------------
    //
    // The fake-scan seam is `begin_scan_with` / `spawn_scan_with`:
    // a blocking fake (waits on a test control channel, then
    // returns a canned list) makes the pending state
    // deterministic without sleeps; `poll_until_scanned` covers
    // the real-thread cases. Fakes replace the whole scan
    // (sort/cap stay covered by the real T770 scan tests above).

    #[test]
    fn poll_scan_applies_fake_results_and_clamps_selection() {
        let dir = temp_fixture_dir("async-fake-apply");
        let mut state = WelcomeState::with_dir(&dir);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        state.begin_scan_with(move || {
            let _ = release_rx.recv();
            vec![
                recent("a.oreel", Some(at(20))),
                recent("b.oreel", Some(at(10))),
            ]
        });
        // Hand-set an out-of-bounds selection while pending, then
        // poll before releasing: nothing applies yet.
        state.selected = Some(5);
        state.poll_scan();
        assert!(state.is_scan_pending());
        assert!(!state.is_scanned());
        assert!(state.recent.is_empty(), "blocked scan applies nothing");

        release_tx.send(()).expect("release fake scan");
        poll_until_scanned(&mut state);
        assert!(state.is_scanned());
        assert_eq!(state.recent.len(), 2);
        assert_eq!(state.recent[0].name, "a.oreel");
        assert_eq!(state.selected, Some(1), "selection clamped into bounds");

        // Empty fake result: list clears and selection follows.
        state.begin_scan_with(|| Vec::new());
        poll_until_scanned(&mut state);
        assert!(state.recent.is_empty());
        assert_eq!(state.selected, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_generation_result_is_discarded() {
        let dir = temp_fixture_dir("async-stale");
        let mut state = WelcomeState::with_dir(&dir);

        // Spawn twice through the production seam, then deliver
        // the old (generation 1) result first: out of order.
        let (old_release_tx, old_release_rx) = std::sync::mpsc::channel::<()>();
        let rx_old = spawn_scan_with(move || {
            let _ = old_release_rx.recv();
            vec![recent("old.oreel", None)]
        })
        .expect("spawn old scan");
        let (new_release_tx, new_release_rx) = std::sync::mpsc::channel::<()>();
        let rx_new = spawn_scan_with(move || {
            let _ = new_release_rx.recv();
            vec![recent("new.oreel", None)]
        })
        .expect("spawn new scan");

        // Stage the new scan exactly as `begin_scan_with` would
        // (its receiver replaces the constructor scan's, dropping
        // that receiver); the old result lands in `rx_old`, which
        // is never staged, so it can never apply.
        state.scan_generation = 2;
        state.scan_rx_generation = 2;
        state.scan_rx = Some(rx_new);
        state.scan_pending = true;
        old_release_tx.send(()).expect("release old scan");
        new_release_tx.send(()).expect("release new scan");
        poll_until_scanned(&mut state);
        assert_eq!(state.recent.len(), 1);
        assert_eq!(state.recent[0].name, "new.oreel");
        assert_eq!(state.selected, Some(0));

        // A directly staged stale channel (owning generation !=
        // current) is discarded by the poll's generation check
        // itself, without overwriting the list.
        let (tx_stale, rx_stale) = std::sync::mpsc::channel();
        tx_stale
            .send(vec![recent("stale.oreel", None)])
            .expect("send stale result");
        state.scan_rx = Some(rx_stale);
        state.scan_rx_generation = 1;
        state.scan_pending = true;
        state.poll_scan();
        assert_eq!(
            state.recent[0].name, "new.oreel",
            "stale generation never overwrites a newer result"
        );
        assert!(state.is_scanned());

        drop(rx_old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnected_scan_settles_scanned() {
        let dir = temp_fixture_dir("async-disconnect");
        let mut state = WelcomeState::with_dir(&dir);

        // Scan thread died without sending (sender dropped):
        // settles scanned with the (still empty) initial list —
        // never a permanent loading placeholder.
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        state.scan_rx = Some(rx);
        state.scan_rx_generation = state.scan_generation;
        state.scan_pending = true;
        state.poll_scan();
        assert!(state.is_scanned());
        assert!(!state.is_scan_pending());
        assert!(state.recent.is_empty());
        assert_eq!(state.selected, None);

        // Same on a refresh: the stale rows are kept rather than
        // blanked over a dead thread (T1122 design decision).
        state.recent = vec![recent("keep.oreel", None)];
        state.selected = Some(0);
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        state.scan_rx = Some(rx);
        state.scan_rx_generation = state.scan_generation;
        state.scan_pending = true;
        state.poll_scan();
        assert!(state.is_scanned());
        assert_eq!(state.recent[0].name, "keep.oreel");
        assert_eq!(state.selected, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn async_scan_of_missing_dir_settles_empty() {
        let base = temp_fixture_dir("async-missing");
        let mut state = WelcomeState::with_dir(base.join("does-not-exist"));
        poll_until_scanned(&mut state);
        assert!(state.is_scanned());
        assert!(state.recent.is_empty());
        assert_eq!(state.selected, None);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn blocking_scan_renders_loading_then_rows() {
        let dir = temp_fixture_dir("async-render");
        let mut state = WelcomeState::with_dir(&dir);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        state.begin_scan_with(move || {
            let _ = release_rx.recv();
            vec![recent("row.oreel", Some(at(10)))]
        });

        // While blocked: the render poll finds nothing, stays
        // pending (loading placeholder, `LOADING_RECENT_TEXT`),
        // and no action is produced.
        assert_eq!(LOADING_RECENT_TEXT, "Loading recent projects…");
        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert!(state.is_scan_pending() && !state.is_scanned());
        assert!(state.recent.is_empty());

        // Release: the next poll applies the row; rendering again
        // shows it (still no clicks in this harness).
        release_tx.send(()).expect("release fake scan");
        poll_until_scanned(&mut state);
        assert!(state.is_scanned());
        assert_eq!(state.recent.len(), 1);
        assert_eq!(state.selected, Some(0));
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert_eq!(state.recent.len(), 1);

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

    #[test]
    fn format_autosave_mtime_and_banner_text_table() {
        // (autosave_mtime_ms, format_autosave_mtime, recovery_banner_text)
        // — the T2886 table: known epochs format at second
        // precision exactly like `app.rs::recovered_autosave_status`
        // (via `format_mtime`), sub-second remainders truncate,
        // and zero is unset (no invented 1970), leaving the static
        // banner heading untouched.
        let cases = [
            (
                1_704_067_200_000,
                Some("2024-01-01 00:00:00"),
                "Recovered autosave available · saved 2024-01-01 00:00:00",
            ),
            (
                1_704_067_200_999,
                Some("2024-01-01 00:00:00"),
                "Recovered autosave available · saved 2024-01-01 00:00:00",
            ),
            (
                1_709_251_199_000,
                Some("2024-02-29 23:59:59"),
                "Recovered autosave available · saved 2024-02-29 23:59:59",
            ),
            (0, None, RECOVERY_BANNER_TEXT),
        ];
        for (mtime_ms, expected_time, expected_banner) in cases {
            assert_eq!(
                format_autosave_mtime(mtime_ms).as_deref(),
                expected_time,
                "format_autosave_mtime({mtime_ms})"
            );
            assert_eq!(
                recovery_banner_text(mtime_ms),
                expected_banner,
                "recovery_banner_text({mtime_ms})"
            );
        }
        // The zero fallback is the static heading verbatim.
        assert_eq!(RECOVERY_BANNER_TEXT, "Recovered autosave available");
        assert_eq!(recovery_banner_text(0), RECOVERY_BANNER_TEXT);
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
            ("builtin-youtube-intro", NewProjectSpec::horizontal()),
            ("builtin-tiktok-promo", NewProjectSpec::vertical()),
            ("builtin-lower-third", NewProjectSpec::horizontal()),
            ("builtin-slideshow", NewProjectSpec::horizontal()),
            ("builtin-instagram-reel", NewProjectSpec::vertical()),
            ("builtin-youtube-shorts", NewProjectSpec::vertical()),
            ("builtin-quote-card", NewProjectSpec::square()),
            ("builtin-product-promo", NewProjectSpec::vertical()),
            ("builtin-countdown", NewProjectSpec::vertical()),
        ];
        assert_eq!(
            expected.len(),
            crate::templates::BUILTIN_TEMPLATES.len()
        );
        for (id, spec) in expected {
            assert_eq!(
                new_project_spec_for_template_id(id),
                Some(spec.clone()),
                "{id}"
            );
            let template =
                crate::templates::template_by_id(id).expect("built-in template");
            assert_eq!(new_project_spec_for_template(template), spec, "{id}");
            assert_eq!(spec.fps, 30.0, "{id}");
            assert_eq!(spec.name, "Untitled", "{id}");
        }
        assert_eq!(new_project_spec_for_template_id("builtin-nope"), None);
        assert_eq!(new_project_spec_for_template_id(""), None);

        // Unknown (future) templates fall back by gallery category.
        let mut custom =
            *crate::templates::template_by_id("builtin-tiktok-promo").expect("built-in");
        custom.id = "custom-vertical";
        assert_eq!(
            new_project_spec_for_template(&custom),
            NewProjectSpec::vertical()
        );
        custom.category = crate::templates::TemplateCategory::YouTube;
        assert_eq!(
            new_project_spec_for_template(&custom),
            NewProjectSpec::horizontal()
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
        assert_eq!(created.spec, NewProjectSpec::square());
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
    fn apply_welcome_action_use_template_customized_creates_default_project() {
        // T2982: the customized variant enters the editor and
        // fills the project slot from the customized spec (id
        // remembered, spec derived from its id/fps), with no
        // loader hook — the app shell's stashed-spec build in
        // `new_project_from_welcome` replaces the builtin template
        // contents on top of this intermediate state.
        let lower = builtin_template("builtin-lower-third");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(lower);
        preview
            .placeholder_values
            .insert("name".to_string(), "Ada Lovelace".to_string());
        let customized = preview.customized_spec(lower);

        let mut screen = AppScreen::Welcome;
        let mut project: Option<DefaultProjectState> = None;
        let action = WelcomeAction::UseTemplateCustomized(customized);
        assert!(action.enters_editor());
        assert!(
            screen.apply_action(&WelcomeAction::UseTemplateCustomized(customized)),
            "customized template use enters the editor"
        );
        assert!(screen.is_editor());

        let mut screen = AppScreen::Welcome;
        let hook = apply_welcome_action(&mut screen, &mut project, action);
        assert_eq!(hook, None);
        assert!(screen.is_editor());
        let created = project.expect("project created from customized template");
        assert_eq!(created.template_id.as_deref(), Some("builtin-lower-third"));
        assert_eq!(created.spec, NewProjectSpec::horizontal());
        assert_eq!(created.track_count(), 2);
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
        // T2935: no template Use has been refused (or attempted).
        assert!(state.template_validation_error.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- templates search (T2942) --------------------------------------

    fn builtin_summaries() -> Vec<crate::templates::TemplateSummary> {
        crate::templates::summaries_for(crate::templates::BUILTIN_TEMPLATES)
    }

    fn filtered_template_ids(
        summaries: &[crate::templates::TemplateSummary],
        query: &str,
        category: crate::templates::TemplateCategory,
    ) -> Vec<String> {
        filter_template_summaries(summaries, query, category)
            .into_iter()
            .map(|summary| summary.id)
            .collect()
    }

    #[test]
    fn sanitize_and_cap_template_query_trim_lowercase_cap() {
        // Needle sanitize: trim + lowercase + cap (on sanitized text).
        assert_eq!(sanitize_template_query("  PhOtO  "), "photo");
        assert_eq!(sanitize_template_query(""), "");
        assert_eq!(sanitize_template_query("   \t "), "");
        let long = "A".repeat(MAX_TEMPLATE_SEARCH_QUERY_CHARS + 40);
        let sanitized = sanitize_template_query(&long);
        assert_eq!(sanitized.chars().count(), MAX_TEMPLATE_SEARCH_QUERY_CHARS);
        assert!(sanitized.chars().all(|c| c == 'a'));
        // The cap counts chars, not bytes: multi-byte input cuts on
        // a char boundary and never panics.
        let wide = "é".repeat(MAX_TEMPLATE_SEARCH_QUERY_CHARS + 5);
        assert_eq!(
            sanitize_template_query(&wide).chars().count(),
            MAX_TEMPLATE_SEARCH_QUERY_CHARS
        );

        // Stored-field cap: verbatim case/spacing, length only.
        assert_eq!(cap_template_search_query("  AbC dE "), "  AbC dE ");
        let capped = cap_template_search_query(&long);
        assert_eq!(capped.chars().count(), MAX_TEMPLATE_SEARCH_QUERY_CHARS);
        assert!(capped.chars().all(|c| c == 'A'), "case preserved verbatim");
    }

    #[test]
    fn filter_template_summaries_empty_query_matches_all_under_pill() {
        let summaries = builtin_summaries();
        let all_ids: Vec<String> = summaries.iter().map(|s| s.id.clone()).collect();
        // Empty/blank query = all, in catalogue order, under All...
        for query in ["", "   ", "\t"] {
            assert_eq!(
                filtered_template_ids(
                    &summaries,
                    query,
                    crate::templates::TemplateCategory::All
                ),
                all_ids,
                "blank query {query:?} returns all"
            );
        }
        // ...and under a pill, blank query = that pill's templates.
        assert_eq!(
            filtered_template_ids(
                &summaries,
                "",
                crate::templates::TemplateCategory::TikTok
            ),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        // An empty source stays empty; results are clones (the
        // source list is never mutated).
        assert!(filter_template_summaries(
            &[],
            "",
            crate::templates::TemplateCategory::All
        )
        .is_empty());
        let mut cloned = filter_template_summaries(
            &summaries,
            "",
            crate::templates::TemplateCategory::All,
        );
        cloned[0].name = "changed".to_string();
        assert_ne!(summaries[0].name, "changed", "results are clones");
    }

    #[test]
    fn filter_template_summaries_name_id_and_category_substrings() {
        let summaries = builtin_summaries();
        let all = crate::templates::TemplateCategory::All;
        // Name substring, case-insensitive + trimmed.
        assert_eq!(
            filtered_template_ids(&summaries, "  QUOTE ", all),
            ["builtin-quote-card"]
        );
        assert_eq!(
            filtered_template_ids(&summaries, "slideshow", all),
            ["builtin-slideshow"]
        );
        // Id substring (matches no name/category label alphabet soup:
        // the full id prefix only hits the id field).
        assert_eq!(
            filtered_template_ids(&summaries, "builtin-countdown", all),
            ["builtin-countdown"]
        );
        // Category-label substring: both TikTok templates (Product
        // Promo's name does not contain "tiktok" — its pill label does).
        assert_eq!(
            filtered_template_ids(&summaries, "tiktok", all),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        // "youtube" hits name/id/category of exactly the two YouTube
        // templates, in catalogue order.
        assert_eq!(
            filtered_template_ids(&summaries, "youtube", all),
            ["builtin-youtube-intro", "builtin-youtube-shorts"]
        );
        // No match anywhere -> empty.
        assert!(filtered_template_ids(&summaries, "no-such-template", all).is_empty());
    }

    #[test]
    fn filter_template_summaries_pill_and_search_combined() {
        let summaries = builtin_summaries();
        use crate::templates::TemplateCategory;
        // Pill AND search: "quote" under All (and under its own
        // Instagram pill) finds the Quote Card; under TikTok it
        // finds nothing.
        assert_eq!(
            filtered_template_ids(&summaries, "quote", TemplateCategory::All),
            ["builtin-quote-card"]
        );
        assert!(filtered_template_ids(&summaries, "quote", TemplateCategory::TikTok).is_empty());
        assert_eq!(
            filtered_template_ids(&summaries, "quote", TemplateCategory::Instagram),
            ["builtin-quote-card"]
        );
        // Within a pill the search still narrows: TikTok + "product"
        // keeps only Product Promo; TikTok + "tiktok" keeps both.
        assert_eq!(
            filtered_template_ids(&summaries, "product", TemplateCategory::TikTok),
            ["builtin-product-promo"]
        );
        assert_eq!(
            filtered_template_ids(&summaries, "tiktok", TemplateCategory::TikTok),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
    }

    #[test]
    fn show_templates_clear_and_no_matching_text_rules() {
        // Clear mirrors `show_recents_clear`: non-blank-after-trim only.
        for query in ["", "   ", "\t", " \n "] {
            assert!(!show_templates_clear(query), "{query:?} hides Clear");
        }
        for query in ["quote", " quote ", "a"] {
            assert!(show_templates_clear(query), "{query:?} shows Clear");
        }
        // Honest empty line: trimmed query verbatim inside the
        // quotes; blank query -> None (the category case, not a
        // search case).
        assert_eq!(
            no_matching_templates_text("  Quote Card "),
            Some("No templates match \"Quote Card\"".to_string())
        );
        assert_eq!(no_matching_templates_text(""), None);
        assert_eq!(no_matching_templates_text("   "), None);
    }

    #[test]
    fn welcome_state_templates_query_defaults_empty_and_filters() {
        let dir = temp_fixture_dir("templates-query");
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(state.templates_query, "", "default query is blank");
        // Blank query + All pill: every built-in summary is visible.
        assert_eq!(
            state.visible_template_summaries().len(),
            crate::templates::BUILTIN_TEMPLATES.len()
        );
        // Typed query is stored verbatim; the filter sanitizes it.
        state.templates_query = "  QUOTE ".to_string();
        let visible = state.visible_template_summaries();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "builtin-quote-card");
        // Pill AND search at state level: the TikTok pill hides the
        // match, leaving the honest empty line for the query.
        state
            .templates_state
            .select(crate::templates::TemplateCategory::TikTok);
        assert!(state.visible_template_summaries().is_empty());
        assert_eq!(
            no_matching_templates_text(&state.templates_query),
            Some("No templates match \"QUOTE\"".to_string())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- templates required-slot validation (T2935) --------------------

    fn builtin_template(id: &str) -> &'static TemplateSpec {
        crate::templates::template_by_id(id).expect("built-in template")
    }

    #[test]
    fn template_filled_vector_table_canonical_media_first_then_text() {
        // Slideshow canonical order (T2916): image-1..5 (Photos 1-3
        // required, 4-5 optional) then caption (optional, default
        // "My Photo Album").
        let slideshow = builtin_template("builtin-slideshow");
        // Absent form: media honestly unfilled, caption filled by default.
        assert_eq!(
            template_filled_vector(slideshow, None, None),
            [false, false, false, false, false, true]
        );
        // A media slice maps in canonical order; its short tail is blank.
        assert_eq!(
            template_filled_vector(slideshow, None, Some(&[true, true])),
            [true, true, false, false, false, true]
        );
        // Entries beyond the media count are ignored (length stays 6).
        assert_eq!(
            template_filled_vector(
                slideshow,
                None,
                Some(&[true, true, true, true, true, true, true]),
            ),
            [true, true, true, true, true, true]
        );
        // A blank provided caption overrides the default -> unfilled.
        let blank_caption = HashMap::from([("caption".to_string(), "  ".to_string())]);
        assert_eq!(
            template_filled_vector(
                slideshow,
                Some(&blank_caption),
                Some(&[true, true, true]),
            ),
            [true, true, true, false, false, false]
        );

        // Lower Third: `name` required (default "John Smith"), `title`
        // optional (default "CEO, Company Inc.").
        let lower = builtin_template("builtin-lower-third");
        assert_eq!(template_filled_vector(lower, None, None), [true, true]);
        let blank_name = HashMap::from([("name".to_string(), String::new())]);
        assert_eq!(
            template_filled_vector(lower, Some(&blank_name), None),
            [false, true]
        );
        let named = HashMap::from([("name".to_string(), "Ada".to_string())]);
        assert_eq!(
            template_filled_vector(lower, Some(&named), None),
            [true, true]
        );

        // Every builtin's vector parallels the T2916 canonical length.
        for template in crate::templates::BUILTIN_TEMPLATES {
            assert_eq!(
                template_filled_vector(template, None, None).len(),
                crate::templates::template_slot_count(template),
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn template_filled_from_preview_reads_preview_placeholder_edits() {
        let lower = builtin_template("builtin-lower-third");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(lower);
        // Untouched preview: edits are the defaults, exactly like the
        // absent-form card-click path.
        assert_eq!(
            template_filled_from_preview(lower, &preview, None),
            [true, true]
        );
        // Blanking the required edit un-fills only that slot.
        preview
            .placeholder_values
            .insert("name".to_string(), "  ".to_string());
        assert_eq!(
            template_filled_from_preview(lower, &preview, None),
            [false, true]
        );

        // Media still comes from the caller (the preview edits text
        // only): three supplied photos fill the required media slots.
        let slideshow = builtin_template("builtin-slideshow");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(slideshow);
        assert_eq!(
            template_filled_from_preview(slideshow, &preview, Some(&[true, true, true])),
            [true, true, true, false, false, true]
        );
    }

    #[test]
    fn welcome_template_gate_passes_all_text_and_blocks_slideshow_without_media() {
        // Absent form (`None`/`None`, the welcome card-click path):
        // every all-text builtin passes on its non-blank defaults.
        for template in crate::templates::BUILTIN_TEMPLATES {
            if template.id == "builtin-slideshow" {
                continue;
            }
            assert_eq!(
                validate_welcome_template_use(template, None, None),
                Ok(template.id.to_string()),
                "{}",
                template.id
            );
        }

        // The slideshow refuses: exact T2916 error naming the first
        // blank required photo, counts 0/3 required (caption fills
        // 1/6 overall), and the full named missing list.
        let slideshow = builtin_template("builtin-slideshow");
        let blocked = validate_welcome_template_use(slideshow, None, None)
            .expect_err("slideshow without media must block");
        assert_eq!(blocked.template_id, "builtin-slideshow");
        assert_eq!(
            blocked.error,
            "missing required placeholder 'image-1' (Photo 1) for template 'builtin-slideshow'"
        );
        assert_eq!(blocked.status.filled_required, 0);
        assert_eq!(blocked.status.required_total, 3);
        assert_eq!(blocked.status.filled, 1);
        assert_eq!(blocked.status.total, 6);
        assert_eq!(
            blocked.status.missing_required,
            ["image-1 (Photo 1)", "image-2 (Photo 2)", "image-3 (Photo 3)"]
        );
        assert!(!blocked.status.is_complete());
        assert_eq!(blocked.status.summary_text(), "Required slots: 0/3 filled");
        assert!(blocked.inline_text().contains("0/3"));
        assert!(blocked.inline_text().contains("image-2 (Photo 2)"));

        // Supplying the three required photos passes; the optional
        // fourth/fifth may stay blank.
        assert_eq!(
            validate_welcome_template_use(slideshow, None, Some(&[true, true, true])),
            Ok("builtin-slideshow".to_string())
        );

        // A blanked required text slot blocks by name at 0/1.
        let lower = builtin_template("builtin-lower-third");
        let blank_name = HashMap::from([("name".to_string(), " ".to_string())]);
        let blocked = validate_welcome_template_use(lower, Some(&blank_name), None)
            .expect_err("blanked required name must block");
        assert_eq!(blocked.status.summary_text(), "Required slots: 0/1 filled");
        assert_eq!(blocked.status.missing_required, ["name (Name)"]);
    }

    #[test]
    fn template_slot_status_matches_t2916_required_flags_for_every_builtin() {
        // The welcome canonical reconstruction must agree with
        // T2916's own flag list and with `validate_template_slots`
        // itself, for every builtin, on the absent-form vector.
        for template in crate::templates::BUILTIN_TEMPLATES {
            let flags = crate::templates::template_required_flags(template);
            let filled = template_filled_vector(template, None, None);
            assert_eq!(filled.len(), flags.len(), "{}", template.id);
            let status = template_slot_status(template, &filled);
            assert_eq!(
                status.required_total,
                flags.iter().filter(|required| **required).count(),
                "{}",
                template.id
            );
            assert_eq!(
                status.required_total,
                crate::templates::template_required_slot_count(template),
                "{}",
                template.id
            );
            assert_eq!(
                status.total,
                crate::templates::template_slot_count(template),
                "{}",
                template.id
            );
            assert_eq!(
                status.is_complete(),
                crate::templates::validate_template_slots(template, &filled).is_ok(),
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn render_smoke_blocked_template_validation_shows_inline_error_without_action() {
        // T2935 headless pattern (mirrors the neighbouring no-click
        // smokes): a stored refusal paints inline under the gallery
        // on a no-input frame, emits no action, and is left stored
        // (no click this frame can clear it).
        let dir = temp_fixture_dir("template-validation-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        let slideshow = builtin_template("builtin-slideshow");
        state.template_validation_error = Some(
            validate_welcome_template_use(slideshow, None, None)
                .expect_err("slideshow without media must block"),
        );

        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert!(state.template_validation_error.is_some());
        assert_eq!(
            state
                .template_validation_error
                .as_ref()
                .expect("stored refusal")
                .status
                .summary_text(),
            "Required slots: 0/3 filled"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- welcome template preview (T2976) -----------------------------

    #[test]
    fn welcome_preview_open_seeds_defaults_reopen_resets_and_close_discards() {
        // Headless open/status pattern: arming the welcome-owned
        // preview seeds every slot from its authored default,
        // reopening resets edits (TemplatePreviewState::open_for),
        // and Cancel (close_template_preview) discards outright —
        // no template id, no retained values.
        let dir = temp_fixture_dir("template-preview-open");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert!(!state.template_preview.is_open());
        assert!(state.template_preview.template_id.is_none());
        assert!(state.template_preview.placeholder_values.is_empty());
        assert_eq!(state.template_preview_spec(), None);

        let lower = builtin_template("builtin-lower-third");
        state.open_template_preview(lower);
        assert!(state.template_preview.is_open());
        assert_eq!(
            state.template_preview.template_id.as_deref(),
            Some("builtin-lower-third")
        );
        assert_eq!(state.template_preview_spec(), Some(lower));
        for slot in lower.text_slots {
            assert_eq!(
                state
                    .template_preview
                    .placeholder_values
                    .get(slot.placeholder_id)
                    .map(String::as_str),
                Some(slot.default_text),
                "{}",
                slot.placeholder_id
            );
        }
        assert!(!template_preview_is_customized(
            lower,
            &state.template_preview
        ));

        state
            .template_preview
            .placeholder_values
            .insert("name".to_string(), "Ada".to_string());
        assert!(template_preview_is_customized(
            lower,
            &state.template_preview
        ));
        // Reopening the same template resets to the defaults.
        state.open_template_preview(lower);
        assert!(!template_preview_is_customized(
            lower,
            &state.template_preview
        ));
        let name_slot = lower
            .text_slots
            .iter()
            .find(|slot| slot.placeholder_id == "name")
            .expect("lower-third name slot");
        assert_eq!(
            state
                .template_preview
                .placeholder_values
                .get("name")
                .map(String::as_str),
            Some(name_slot.default_text)
        );

        // Cancel discards: closed, no id, no edits retained.
        state
            .template_preview
            .placeholder_values
            .insert("name".to_string(), "Ada".to_string());
        state.close_template_preview();
        assert!(!state.template_preview.is_open());
        assert!(state.template_preview.template_id.is_none());
        assert!(state.template_preview.placeholder_values.is_empty());
        assert_eq!(state.template_preview_spec(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn welcome_preview_outcome_emits_only_for_uncustomized_valid_preview() {
        // Untouched preview: emitted as the existing id-only
        // action. Restating a default, or an unknown placeholder
        // id (apply_placeholder_values ignores both), is still
        // uncustomized and still emits.
        let lower = builtin_template("builtin-lower-third");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(lower);
        assert_eq!(
            welcome_template_preview_use_outcome(lower, &preview),
            TemplatePreviewUseOutcome::Emit("builtin-lower-third".to_string())
        );
        assert_eq!(
            validate_welcome_template_preview_use(lower, &preview),
            Ok("builtin-lower-third".to_string())
        );

        let name_slot = lower
            .text_slots
            .iter()
            .find(|slot| slot.placeholder_id == "name")
            .expect("lower-third name slot");
        preview
            .placeholder_values
            .insert("name".to_string(), name_slot.default_text.to_string());
        preview
            .placeholder_values
            .insert("nope".to_string(), "ignored".to_string());
        assert!(!template_preview_is_customized(lower, &preview));
        assert_eq!(
            welcome_template_preview_use_outcome(lower, &preview),
            TemplatePreviewUseOutcome::Emit("builtin-lower-third".to_string())
        );
    }

    #[test]
    fn welcome_preview_outcome_emits_customized_with_spec_clone() {
        // T2982 (lifts the T2976 STOP-3 block): a valid customized
        // preview must NOT fall back to the id-only UseTemplate
        // action (that would silently discard the edits): it
        // emits the customized spec clone instead, carrying the
        // edited slot text, and that action enters the editor.
        // The blocked notice text is retained for invalid
        // customized previews (pinned in the slideshow test below).
        assert_eq!(
            TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT,
            "Preview edits apply in editor after creation"
        );
        let lower = builtin_template("builtin-lower-third");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(lower);
        preview
            .placeholder_values
            .insert("name".to_string(), "Ada Lovelace".to_string());

        match welcome_template_preview_use_outcome(lower, &preview) {
            TemplatePreviewUseOutcome::EmitCustomized(spec) => {
                // The emitted clone is exactly the preview's
                // customized spec: same id, edited name slot,
                // every other slot's authored default unchanged.
                assert_eq!(spec, preview.customized_spec(lower));
                assert_eq!(spec.id, "builtin-lower-third");
                for (customized_slot, authored_slot) in
                    spec.text_slots.iter().zip(lower.text_slots.iter())
                {
                    if customized_slot.placeholder_id == "name" {
                        assert_eq!(customized_slot.default_text, "Ada Lovelace");
                    } else {
                        assert_eq!(
                            customized_slot.default_text,
                            authored_slot.default_text,
                            "{}",
                            customized_slot.placeholder_id
                        );
                    }
                }
                let action = WelcomeAction::UseTemplateCustomized(spec);
                assert!(action.enters_editor());
            }
            other => panic!("expected EmitCustomized, got {other:?}"),
        }
    }

    #[test]
    fn welcome_preview_outcome_blocks_slideshow_media_and_blanked_required_text() {
        // Media honesty in the preview gate: the slideshow's
        // required photos read honestly unfilled (preview edits
        // text only), so its Use is validation-blocked with the
        // named missing photos. When its caption was edited the
        // preview is customized *and* invalid, so it keeps the
        // blocked-customized notice/status instead of emitting
        // (T2982: the blocked notice is kept only for invalid).
        // A blanked required text edit (also an effective edit,
        // hence customized) blocks by name the same way.
        let slideshow = builtin_template("builtin-slideshow");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(slideshow);
        match welcome_template_preview_use_outcome(slideshow, &preview) {
            TemplatePreviewUseOutcome::BlockedValidation(blocked) => {
                assert_eq!(
                    blocked.error,
                    "missing required placeholder 'image-1' (Photo 1) for template 'builtin-slideshow'"
                );
                assert_eq!(blocked.status.summary_text(), "Required slots: 0/3 filled");
                assert_eq!(
                    blocked.status.missing_required,
                    ["image-1 (Photo 1)", "image-2 (Photo 2)", "image-3 (Photo 3)"]
                );
            }
            other => panic!("expected BlockedValidation, got {other:?}"),
        }
        preview
            .placeholder_values
            .insert("caption".to_string(), "My holiday".to_string());
        assert!(template_preview_is_customized(slideshow, &preview));
        match welcome_template_preview_use_outcome(slideshow, &preview) {
            TemplatePreviewUseOutcome::BlockedCustomized(block) => {
                assert_eq!(block.template_id, "builtin-slideshow");
                assert_eq!(block.status.summary_text(), "Required slots: 0/3 filled");
                assert_eq!(
                    block.status.missing_required,
                    ["image-1 (Photo 1)", "image-2 (Photo 2)", "image-3 (Photo 3)"]
                );
                let notice = block.notice_text();
                assert!(
                    notice.starts_with(TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT),
                    "{notice}"
                );
                assert!(notice.contains("re-apply them in the editor"), "{notice}");
            }
            other => panic!("expected BlockedCustomized, got {other:?}"),
        }

        let lower = builtin_template("builtin-lower-third");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(lower);
        preview
            .placeholder_values
            .insert("name".to_string(), "  ".to_string());
        // Blanking the required name differs from its authored
        // default, so this invalid preview is customized too and
        // keeps the blocked-customized notice/status (T2982).
        assert!(template_preview_is_customized(lower, &preview));
        match welcome_template_preview_use_outcome(lower, &preview) {
            TemplatePreviewUseOutcome::BlockedCustomized(block) => {
                assert_eq!(block.template_id, "builtin-lower-third");
                assert_eq!(block.status.summary_text(), "Required slots: 0/1 filled");
                assert_eq!(block.status.missing_required, ["name (Name)"]);
            }
            other => panic!("expected BlockedCustomized, got {other:?}"),
        }
    }

    #[test]
    fn render_smoke_welcome_preview_open_mounts_without_action() {
        // No-click headless pattern: an armed preview (slideshow)
        // mounts its modal on a no-input frame, stays open for
        // editing, and neither emits an action nor stores an
        // inline validation/blocked snapshot — the modal's own
        // T2940 status + disabled Use carry the slideshow block.
        let dir = temp_fixture_dir("template-preview-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        state.open_template_preview(builtin_template("builtin-slideshow"));

        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        assert!(state.template_preview.is_open());
        assert_eq!(
            state.template_preview.template_id.as_deref(),
            Some("builtin-slideshow")
        );
        assert!(state.template_validation_error.is_none());
        assert!(state.template_preview_blocked.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_blocked_customized_preview_notice_paints_without_action() {
        // A stored customized block paints its honest notice +
        // status under the gallery on a no-input frame and emits
        // nothing; the block stays stored (no click clears it).
        let dir = temp_fixture_dir("template-preview-blocked-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        // T2982: the blocked-customized notice is now kept only
        // for an invalid customized preview — the slideshow with
        // an edited caption (its required photos stay honestly
        // unfilled). A valid customized preview emits instead
        // (see `welcome_preview_outcome_emits_customized_...`).
        let slideshow = builtin_template("builtin-slideshow");
        let mut preview = crate::templates::TemplatePreviewState::new();
        preview.open_for(slideshow);
        preview
            .placeholder_values
            .insert("caption".to_string(), "My holiday".to_string());
        match welcome_template_preview_use_outcome(slideshow, &preview) {
            TemplatePreviewUseOutcome::BlockedCustomized(block) => {
                state.template_preview_blocked = Some(block);
            }
            other => panic!("expected BlockedCustomized, got {other:?}"),
        }
        state.close_template_preview();

        let ctx = egui::Context::default();
        let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            action = show_welcome_panel(ctx, &mut state);
        });
        assert_eq!(action, WelcomeAction::None);
        let block = state
            .template_preview_blocked
            .as_ref()
            .expect("stored customized block");
        assert!(block
            .notice_text()
            .starts_with(TEMPLATE_PREVIEW_CUSTOMIZED_NOTICE_TEXT));
        assert_eq!(block.status.summary_text(), "Required slots: 0/3 filled");
        assert!(state.template_preview_blocked.is_some());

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

    // -- crash-recovery prompt (T842) ------------------------------

    /// Hand-built offer, exactly as `check_recovery` would store one
    /// for `movie.oreel` with an autosave stamped at 1234ms.
    fn recovery_offer() -> RecoveryPrompt {
        RecoveryPrompt::Offer {
            project_path: PathBuf::from("movie.oreel"),
            autosave_path: PathBuf::from("movie.autosave.oreel"),
            autosave_mtime: 1234,
        }
    }

    #[test]
    fn recovery_prompt_for_decision_maps_prompt_only_to_offer() {
        // Mock-mtime decisions (the pure core in `autosave.rs` maps
        // mtimes to kinds: see `recovery_decision_from_mtimes`);
        // here the equivalent decisions are hand-built, so no
        // filesystem is touched.
        assert_eq!(
            crate::autosave::recovery_decision_from_mtimes(Some(20), Some(10)),
            crate::autosave::RecoveryKind::NewerAutosave
        );
        assert_eq!(
            crate::autosave::recovery_decision_from_mtimes(Some(10), Some(20)),
            crate::autosave::RecoveryKind::ProjectNewerOrEqual
        );
        assert_eq!(
            crate::autosave::recovery_decision_from_mtimes(None, Some(10)),
            crate::autosave::RecoveryKind::NoAutosave
        );

        // Prompt -> Offer; the project's mtime (incl. the
        // autosave-only `0` sentinel) is dropped, the autosave
        // path/mtime are carried verbatim.
        let expected = RecoveryPrompt::Offer {
            project_path: PathBuf::from("movie.oreel"),
            autosave_path: PathBuf::from("movie.autosave.oreel"),
            autosave_mtime: 20,
        };
        assert_eq!(
            recovery_prompt_for_decision(
                Path::new("movie.oreel"),
                crate::autosave::RecoveryDecision::Prompt {
                    autosave_path: PathBuf::from("movie.autosave.oreel"),
                    autosave_mtime: 20,
                    project_mtime: 10,
                },
            ),
            expected
        );
        assert_eq!(
            recovery_prompt_for_decision(
                Path::new("movie.oreel"),
                crate::autosave::RecoveryDecision::Prompt {
                    autosave_path: PathBuf::from("movie.autosave.oreel"),
                    autosave_mtime: 20,
                    project_mtime: 0,
                },
            ),
            expected,
            "autosave-only (missing project) still offers"
        );

        // Every other decision -> None.
        assert_eq!(
            recovery_prompt_for_decision(
                Path::new("movie.oreel"),
                crate::autosave::RecoveryDecision::UseProject,
            ),
            RecoveryPrompt::None
        );
        assert_eq!(
            recovery_prompt_for_decision(
                Path::new("movie.oreel"),
                crate::autosave::RecoveryDecision::NoAutosave,
            ),
            RecoveryPrompt::None
        );

        // Enum helpers + default.
        assert!(expected.is_offer());
        assert_eq!(
            expected.autosave_path(),
            Some(Path::new("movie.autosave.oreel"))
        );
        assert!(!RecoveryPrompt::None.is_offer());
        assert_eq!(RecoveryPrompt::None.autosave_path(), None);
        assert_eq!(RecoveryPrompt::default(), RecoveryPrompt::None);
    }

    #[test]
    fn recovery_dismiss_and_accept_clear_offer_without_fs() {
        let dir = temp_fixture_dir("recovery-state");
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(state.recovery, RecoveryPrompt::None);
        assert!(!state.has_recovery_offer());
        assert_eq!(state.pending_recovery_accept, None);
        assert_eq!(state.take_recovery_accept(), None);

        // Dismiss clears a hand-set offer; dismissing `None` is a
        // no-op and accepting `None` returns nothing.
        state.recovery = recovery_offer();
        assert!(state.has_recovery_offer());
        state.dismiss_recovery();
        assert_eq!(state.recovery, RecoveryPrompt::None);
        state.dismiss_recovery();
        assert_eq!(state.accept_recovery(), None);
        assert_eq!(state.recovery, RecoveryPrompt::None);

        // Accept returns the autosave path exactly once and clears;
        // the direct return does not also stash a pending accept
        // (only the banner's Recover button does that).
        state.recovery = recovery_offer();
        assert_eq!(
            state.accept_recovery(),
            Some(PathBuf::from("movie.autosave.oreel"))
        );
        assert_eq!(state.recovery, RecoveryPrompt::None);
        assert_eq!(state.accept_recovery(), None);
        assert_eq!(state.take_recovery_accept(), None);

        // The pending slot drained by the app poll empties exactly
        // once.
        state.pending_recovery_accept = Some(PathBuf::from("movie.autosave.oreel"));
        assert_eq!(
            state.take_recovery_accept(),
            Some(PathBuf::from("movie.autosave.oreel"))
        );
        assert_eq!(state.take_recovery_accept(), None);
        assert_eq!(state.pending_recovery_accept, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_smoke_recovery_banner_with_offer_without_clicks() {
        // T2886 render smoke (mirrors the browse/pinned smokes):
        // with an offer carrying a known autosave mtime, a
        // no-input frame renders the banner branch — headed by
        // `recovery_banner_text(autosave_mtime)` — emits no
        // action, and leaves the offer (and the pending-accept
        // slot) unchanged. The headless harness cannot click
        // Recover/Dismiss or read painted glyphs, so the timestamp
        // itself is pinned by the `recovery_banner_text` table
        // above; this proves the timestamped branch renders and
        // round-trips state. A zero-mtime offer renders the static
        // heading branch the same way.
        let dir = temp_fixture_dir("recovery-banner-render");
        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);

        let ctx = egui::Context::default();
        for autosave_mtime in [1_704_067_200_000, 0] {
            let offer = RecoveryPrompt::Offer {
                project_path: PathBuf::from("movie.oreel"),
                autosave_path: PathBuf::from("movie.autosave.oreel"),
                autosave_mtime,
            };
            state.recovery = offer.clone();
            assert_eq!(
                recovery_banner_text(autosave_mtime),
                match autosave_mtime {
                    0 => RECOVERY_BANNER_TEXT.to_string(),
                    _ => "Recovered autosave available · saved 2024-01-01 00:00:00".to_string(),
                },
                "heading for autosave_mtime {autosave_mtime}"
            );

            let mut action = WelcomeAction::NewProject(NewProjectSpec::vertical());
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                action = show_welcome_panel(ctx, &mut state);
            });
            assert_eq!(action, WelcomeAction::None, "no-click banner frame");
            assert_eq!(state.recovery, offer, "offer survives a no-click render");
            assert_eq!(state.pending_recovery_accept, None);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Minimal [`crate::model::ProjectFile`] fixture for the
    /// `recovery_summary` tests (T1845), mirroring the JSON-built
    /// `test_project` in `model.rs`: one track per entry of
    /// `clips_per_track`, with each clip parsed from the same
    /// minimal clip JSON the `model.rs` tests use.
    fn recovery_summary_project(
        clips_per_track: &[usize],
        duration: f64,
        modified_at: i64,
    ) -> crate::model::ProjectFile {
        let clip = serde_json::json!({
            "id": "clip-summary",
            "mediaId": "media-summary",
            "trackId": "track-summary",
            "startTime": 0, "duration": 1, "inPoint": 0, "outPoint": 1,
            "effects": [], "audioEffects": [],
            "transform": {
                "position": {"x": 0.5, "y": 0.5},
                "scale": {"x": 1, "y": 1}, "rotation": 0,
                "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1
            },
            "volume": 1, "keyframes": []
        });
        let tracks: Vec<serde_json::Value> = clips_per_track
            .iter()
            .enumerate()
            .map(|(index, count)| {
                serde_json::json!({
                    "id": format!("track-summary-{index}"),
                    "name": format!("Track {}", index + 1),
                    "type": "video",
                    "clips": vec![clip.clone(); *count],
                    "transitions": [], "locked": false, "hidden": false,
                    "muted": false, "solo": false
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "version": crate::model::SCHEMA_VERSION,
            "project": {
                "id": "project-summary", "name": "Summary",
                "createdAt": 0, "modifiedAt": modified_at,
                "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                             "sampleRate": 48000, "channels": 2},
                "mediaLibrary": {"items": []},
                "timeline": {"duration": duration, "tracks": tracks}
            }
        }))
        .expect("minimal recovery-summary project JSON must parse")
    }

    #[test]
    fn recovery_summary_counts_clips_across_tracks_with_duration_and_saved() {
        // 2 + 1 clips across two tracks, stored duration 90s,
        // modified_at = 2024-01-01T00:00:00Z in epoch milliseconds.
        let project = recovery_summary_project(&[2, 1], 90.0, 1_704_067_200_000);
        assert_eq!(
            recovery_summary(&project),
            "3 clips · 1m 30s · saved 2024-01-01 00:00:00"
        );
    }

    #[test]
    fn recovery_summary_singular_clip_and_sub_minute_duration() {
        let project = recovery_summary_project(&[1], 45.0, 1_704_067_200_000);
        assert_eq!(
            recovery_summary(&project),
            "1 clip · 45s · saved 2024-01-01 00:00:00"
        );
    }

    #[test]
    fn recovery_summary_zero_clips_is_exact_fallback() {
        assert_eq!(RECOVERY_NO_CLIPS_TEXT, "No clips yet");
        // Empty tracks, and no tracks at all, both fall back
        // exactly even with a stored duration / timestamp present.
        let empty_tracks = recovery_summary_project(&[0, 0], 90.0, 1_704_067_200_000);
        assert_eq!(recovery_summary(&empty_tracks), "No clips yet");
        let no_tracks = recovery_summary_project(&[], 90.0, 1_704_067_200_000);
        assert_eq!(recovery_summary(&no_tracks), "No clips yet");
    }

    #[test]
    fn recovery_summary_omits_saved_segment_without_modified_at() {
        // modified_at == 0 counts as unset: no invented date.
        // Duration 12.6s rounds to the nearest second.
        let project = recovery_summary_project(&[2], 12.6, 0);
        assert_eq!(recovery_summary(&project), "2 clips · 13s");
    }

    #[test]
    fn recovery_summary_sanitizes_non_finite_or_negative_duration() {
        let mut project = recovery_summary_project(&[1], 30.0, 0);
        project.project.timeline.duration = f64::NAN;
        assert_eq!(recovery_summary(&project), "1 clip · 0s");
        project.project.timeline.duration = -5.0;
        assert_eq!(recovery_summary(&project), "1 clip · 0s");
        project.project.timeline.duration = f64::INFINITY;
        assert_eq!(recovery_summary(&project), "1 clip · 0s");
    }

    #[test]
    fn check_recovery_maps_newer_older_and_missing_autosaves() {
        let dir = temp_fixture_dir("recovery-check");
        let project = dir.join("movie.oreel");
        let autosave_path = crate::project_io::autosave_path_for(&project);
        assert_eq!(autosave_path, dir.join("movie.autosave.oreel"));

        let mut state = WelcomeState::with_dir(&dir);

        // Missing autosave (neither file yet): `None`, and a stale
        // hand-set offer is replaced rather than kept.
        state.recovery = recovery_offer();
        state.check_recovery(&project);
        assert_eq!(state.recovery, RecoveryPrompt::None);

        // Older autosave: write the autosave first, then the
        // project. The sleeps mirror the thumbnail-staleness test
        // so write order survives filesystem timestamp granularity.
        std::fs::write(&autosave_path, b"{}").expect("write autosave fixture");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&project, b"{}").expect("write project fixture");
        state.recovery = recovery_offer();
        state.check_recovery(&project);
        assert_eq!(
            state.recovery,
            RecoveryPrompt::None,
            "project newer than autosave: UseProject -> None"
        );

        // Newer autosave: rewrite it after the project.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&autosave_path, b"{\"recovered\": true}")
            .expect("rewrite autosave fixture");
        state.check_recovery(&project);
        match &state.recovery {
            RecoveryPrompt::Offer {
                project_path,
                autosave_path: offered_path,
                autosave_mtime,
            } => {
                assert_eq!(project_path, &project);
                assert_eq!(offered_path, &autosave_path);
                assert!(*autosave_mtime > 0, "offer carries the autosave mtime");
            }
            other => panic!("newer autosave must offer recovery, got {other:?}"),
        }
        assert!(state.has_recovery_offer());

        // Accepting through the state machine returns the canonical
        // autosave sibling and clears the offer.
        assert_eq!(state.accept_recovery(), Some(autosave_path.clone()));
        assert_eq!(state.recovery, RecoveryPrompt::None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- recovery prime / refresh wiring (T1310) ---------------------
    // `with_dir` and `refresh` run `refresh_recovery` synchronously
    // over `projects_dir` (see the T842 tests above for the explicit
    // `check_recovery` path); these cover that production wiring.

    #[test]
    fn with_dir_primes_recovery_prompt_and_accept_clears() {
        let dir = temp_fixture_dir("recovery-prime");
        let project = dir.join("movie.oreel");
        let autosave_path = crate::project_io::autosave_path_for(&project);
        std::fs::write(&project, b"{}").expect("write project fixture");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&autosave_path, b"{\"recovered\": true}")
            .expect("write autosave fixture");

        // Primed synchronously by `with_dir`: the offer is there
        // before any `poll_scan` lands the async recents result,
        // so the first render can show the banner.
        let mut state = WelcomeState::with_dir(&dir);
        match &state.recovery {
            RecoveryPrompt::Offer {
                project_path,
                autosave_path: offered_path,
                autosave_mtime,
            } => {
                assert_eq!(project_path, &project);
                assert_eq!(offered_path, &autosave_path);
                assert!(*autosave_mtime > 0, "offer carries the autosave mtime");
            }
            other => panic!("with_dir must prime a recovery offer, got {other:?}"),
        }
        assert!(state.has_recovery_offer());

        // Accepting the primed offer returns the autosave path
        // exactly once and clears it.
        assert_eq!(state.accept_recovery(), Some(autosave_path.clone()));
        assert_eq!(state.recovery, RecoveryPrompt::None);
        assert!(!state.has_recovery_offer());
        assert_eq!(state.accept_recovery(), None);

        // Settling the async scan does not resurrect the offer:
        // `poll_scan` never re-derives recovery.
        poll_until_scanned(&mut state);
        assert_eq!(state.recovery, RecoveryPrompt::None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_picks_up_newly_appeared_autosave() {
        let dir = temp_fixture_dir("recovery-refresh");
        let project = dir.join("movie.oreel");
        let autosave_path = crate::project_io::autosave_path_for(&project);
        std::fs::write(&project, b"{}").expect("write project fixture");

        let mut state = WelcomeState::with_dir(&dir);
        poll_until_scanned(&mut state);
        assert_eq!(state.recovery, RecoveryPrompt::None);
        assert!(!state.has_recovery_offer());

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&autosave_path, b"{\"recovered\": true}")
            .expect("write autosave fixture");

        // `refresh` re-derives recovery synchronously, before the
        // respawned background scan polls in.
        state.refresh();
        match &state.recovery {
            RecoveryPrompt::Offer {
                project_path,
                autosave_path: offered_path,
                autosave_mtime,
            } => {
                assert_eq!(project_path, &project);
                assert_eq!(offered_path, &autosave_path);
                assert!(*autosave_mtime > 0, "offer carries the autosave mtime");
            }
            other => panic!("refresh must pick up the new autosave, got {other:?}"),
        }
        assert!(state.has_recovery_offer());

        poll_until_scanned(&mut state);
        assert!(
            state.has_recovery_offer(),
            "polling the scan keeps the offer"
        );
        assert_eq!(state.accept_recovery(), Some(autosave_path));
        assert_eq!(state.recovery, RecoveryPrompt::None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_dir_primes_autosave_only_but_not_stale_autosave() {
        // Autosave-only: the project file is gone, so the autosave
        // (found by enumerating `*.autosave.oreel`, not the
        // recents list) is the only copy and must be offered.
        {
            let dir = temp_fixture_dir("recovery-prime-autosave-only");
            let project = dir.join("movie.oreel");
            let autosave_path = crate::project_io::autosave_path_for(&project);
            std::fs::write(&autosave_path, b"{}").expect("write autosave fixture");
            let mut state = WelcomeState::with_dir(&dir);
            assert_eq!(
                state.recovery.autosave_path(),
                Some(autosave_path.as_path())
            );
            match &state.recovery {
                RecoveryPrompt::Offer { project_path, .. } => {
                    assert_eq!(project_path, &project);
                }
                other => panic!("autosave-only must offer recovery, got {other:?}"),
            }
            poll_until_scanned(&mut state);
            assert!(state.has_recovery_offer());
            let _ = std::fs::remove_dir_all(&dir);
        }

        // Stale autosave (project written after it): the prime
        // check maps UseProject to None, like `check_recovery`.
        {
            let dir = temp_fixture_dir("recovery-prime-stale");
            let project = dir.join("movie.oreel");
            let autosave_path = crate::project_io::autosave_path_for(&project);
            std::fs::write(&autosave_path, b"{}").expect("write autosave fixture");
            std::thread::sleep(Duration::from_millis(20));
            std::fs::write(&project, b"{}").expect("write project fixture");
            let mut state = WelcomeState::with_dir(&dir);
            assert_eq!(state.recovery, RecoveryPrompt::None);
            assert!(!state.has_recovery_offer());
            poll_until_scanned(&mut state);
            assert_eq!(state.recovery, RecoveryPrompt::None);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn with_dir_primes_newest_promptable_autosave() {
        let dir = temp_fixture_dir("recovery-prime-newest");
        let project_a = dir.join("a.oreel");
        let project_b = dir.join("b.oreel");
        let autosave_a = crate::project_io::autosave_path_for(&project_a);
        let autosave_b = crate::project_io::autosave_path_for(&project_b);
        std::fs::write(&project_a, b"{}").expect("write project fixture");
        std::fs::write(&project_b, b"{}").expect("write project fixture");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&autosave_b, b"{}").expect("write autosave fixture");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&autosave_a, b"{}").expect("write newest autosave fixture");

        // Both autosaves prompt; the single offer slot takes the
        // newest autosave.
        let mut state = WelcomeState::with_dir(&dir);
        assert_eq!(
            state.recovery.autosave_path(),
            Some(autosave_a.as_path())
        );
        match &state.recovery {
            RecoveryPrompt::Offer { project_path, .. } => {
                assert_eq!(project_path, &project_a);
            }
            other => panic!("newest autosave must win the offer, got {other:?}"),
        }
        poll_until_scanned(&mut state);
        assert_eq!(state.accept_recovery(), Some(autosave_a));
        assert_eq!(state.recovery, RecoveryPrompt::None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
