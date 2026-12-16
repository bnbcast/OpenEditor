//! Templates gallery (T538): the nine built-in templates from the web
//! editor, as a filterable card grid with gradient thumbnails.
//!
//! The static list mirrors `BUILTIN_TEMPLATES` in
//! `packages/core/src/template/template-engine.ts` exactly (ids, names,
//! descriptions, timeline durations, placeholder counts and tags):
//!
//! | id | name | duration | placeholders ("editable") |
//! |----|------|----------|---------------------------|
//! | `builtin-youtube-intro` | YouTube Intro | 10s | 1 |
//! | `builtin-tiktok-promo` | TikTok Promo | 15s | 1 |
//! | `builtin-lower-third` | Lower Third | 5s | 2 |
//! | `builtin-slideshow` | Photo Slideshow | 30s | 6 (5 images + caption) |
//! | `builtin-instagram-reel` | Instagram Reel | 30s | 2 |
//! | `builtin-youtube-shorts` | YouTube Short | 60s | 2 |
//! | `builtin-quote-card` | Quote Card | 10s | 2 |
//! | `builtin-product-promo` | Product Promo | 15s | 3 |
//! | `builtin-countdown` | Countdown Timer | 10s | 3 |
//!
//! Gallery categories follow the web welcome-screen platform pills
//! (`CategoryTabs`: TikTok / Instagram / YouTube / General), mapped from
//! each template's raw web `category` through
//! `socialCategoryForTemplate` in `apps/web/src/services/template-catalog.ts`:
//! `tiktok` -> TikTok, `instagram` (instagram-reels) -> Instagram,
//! `youtube` (youtube-video) -> YouTube, and `lower-third`/`slideshow` ->
//! General. That gives TikTok 2, Instagram 3, YouTube 2, General 2.
//! [`gallery_category_for_source`] encodes the same mapping.
//!
//! Thumbnail gradients reproduce the web `TemplateThumb` fallback
//! (`apps/web/src/components/welcome/TemplateThumb.tsx`):
//! `fallbackBackgroundFor` picks a base hue per category (youtube 4,
//! tiktok 190, instagram 285, slideshow 38, lower-third 215), rotates it
//! by an FNV-1a hash of the id, and derives a second hue 45-114 degrees
//! ahead, drawn as `hsl(hue 68% 44%) -> hsl(hue2 72% 30%)`. The
//! `from_color`/`to_color` stops below are that gradient converted to
//! RGB (e.g. YouTube Intro: hsl(8) -> hsl(113)). Initials follow the
//! same file's `initialsFor`: first letters of the first two
//! alphanumeric words of the name, uppercased. The gradient is
//! painted inside the largest rect with the template's own aspect
//! ([`TemplateSpec::dimensions`]) that fits the card's thumbnail
//! slot (T2958, T2903 audit S3; see [`template_thumb_aspect_rect`]),
//! so vertical templates paint tall thumbs and the quote card a
//! square one instead of every thumb stretching to the slot's
//! 16:9; the diagonal band angle is unchanged.
//!
//! Wire-up: hold a [`TemplatesState`], call [`show_templates_gallery`]
//! (or [`show_templates_gallery_panel`]) each frame inside any panel,
//! and act on the returned [`TemplatesAction::UseTemplate`] — the app
//! shell owns actually applying the template:
//!
//! ```ignore
//! let action = templates::show_templates_gallery(ui, &mut self.templates);
//! if let templates::TemplatesAction::UseTemplate(id) = action {
//!     // apply builtin template `id` to the project
//! }
//! ```
//!
//! Searching/filtering is pure: [`filter_templates`] matches a
//! trimmed, Unicode-lowercased substring against the name,
//! description, id, category (pill label and raw source category)
//! and each tag (a blank query matches all),
//! optionally restricted to a [`TemplateCategory`], preserving
//! input order; [`search_templates`] is the [`BUILTIN_TEMPLATES`]
//! convenience. The gallery above filters by pill only; for a
//! search box use [`show_templates_gallery_with_search`], passing
//! a caller-owned `String` to hold the query (see its docs for why
//! the query is not a [`TemplatesState`] field), or hold a
//! [`TemplatesGalleryState`] (pill state plus query in one value)
//! and call [`show_templates_gallery_stateful`]. A host that paints
//! its own search field bound to the same query string (the
//! welcome screen, T3003) instead calls
//! [`show_templates_gallery_with_search_visibility`] with
//! `hide_internal_search_row: true`, so the gallery filters by
//! that string without painting a second, duplicate search row;
//! standalone hosts (the editor Templates window) keep the
//! internal row via the plain `show_templates_gallery_with_search`.
//!
//! List/detail UI can also use the owned [`TemplateSummary`] projection
//! ([`summary_for`] / [`summaries_for`]: id, name, duration in seconds,
//! the spec's single gallery [`TemplateCategory`], media-placeholder
//! count via [`TemplateSpec::media_placeholder_count`], and text-slot
//! count), the exact multi-line [`template_detail_text`] for a detail
//! pane, and [`templates_matching_media_count`] to filter
//! [`BUILTIN_TEMPLATES`] by a minimum media-placeholder count.
//!
//! Applying a template (see [`apply_template`]) consumes a base
//! [`model::ProjectFile`], sets the project settings width/height from
//! the template's aspect (the web template `settings` dimensions, via
//! the welcome-screen `NewProjectSpec` presets), and sets the timeline
//! duration from the template. Content instantiation then splits by
//! slot kind, mirroring the web builtins' `placeholders` / timeline
//! text clips in `template-engine.ts`:
//!
//! * **Media slots** stay placeholders: the first video track's clips
//!   are replaced with one placeholder clip (plus a placeholder media
//!   item) per media slot, tiling the timeline back to back. Media
//!   slots are explicit typed entries ([`TemplateMediaSlot`]): for the
//!   builtins that is the slideshow's five `image-1..5` photos (kind
//!   [`TemplateMediaKind::Image`], so their derived placeholder media
//!   items are `MediaType::Image`, not video), and zero for the
//!   all-text templates. A custom spec with no explicit media slots
//!   still derives its media count as
//!   `placeholder_count - text_slots.len()` (see
//!   [`TemplateSpec::media_placeholder_count`]).
//!
//! Every slot also carries the web placeholder's `required` flag
//! ([`TemplateTextSlot::required`] / [`TemplateMediaSlot::required`]),
//! and every spec stores the web `settings.frameRate` as
//! [`TemplateSpec::fps`] (30 on all nine builtins). [`apply_template`]
//! sets the project frame rate from `fps` when it is finite and
//! positive; [`validate_template_slots`] refuses a blank required
//! slot by name. Wiring `fps` through the welcome screen's
//! `NewProjectSpec` (which presets all carry 30 fps) is outside this
//! module — see that function's docs in `welcome.rs`.
//! * **Copy slots** become real typed [`model::TextClip`] entries in
//!   `project.text_clips`, carrying the web placeholder `defaultValue`
//!   copy at the web clip's authored start time, duration and
//!   transform position (see [`TemplateTextSlot`]), plus the slot's
//!   fade animation ([`TemplateFadeSpec`]: the web
//!   `materializeTemplateText` default `preset: "fade"` animation on
//!   every built-in — T2964, T2903 audit S4).
//!
//! Everything else in the base file is preserved. Still *not*
//! instantiated: the web timeline's separate per-slot text tracks and
//! legacy timeline text clips, placeholder media *content* (media
//! slots remain empty placeholders for the app shell to fill),
//! effects / transitions / other animations, and any web
//! `projectContent` (the one carried animation is the text fade
//! above, plus a typed `model::Clip::fade` on a media placeholder
//! whose slot authors a fade spec — none of the built-ins do)
//! (saved styles, shapes/SVGs, ...). The spec's gradient colours are
//! `TemplateThumb` thumbnail stops only — web template `settings`
//! carry no colour palette, and [`model::ProjectSettings`] has no
//! background field to apply one to — so no background colour is set.
//!
//! The append-only counterpart [`apply_template_to_project`] instead
//! adds a template's clips to an existing [`model::Project`] in place:
//! one new video track (name-suffixed on collision), its placeholder
//! media clips/items and its text clips, all with reminted ids — see
//! its docs for the exact field mapping and how it differs from the
//! replace-style [`apply_template`] above.
//!
//! Preview/customization (Migration 2.6 partial): hold a
//! [`TemplatePreviewState`], call [`show_template_preview`] (inside a
//! panel) or [`render_template_preview_modal`] (top level) each frame
//! while `state.open` is set; it renders a centred modal (window id
//! `"openeditor.template-preview"`) with the spec's name, description,
//! an aspect-true thumbnail in the header (T3001: painted by
//! [`paint_template_thumbnail`] into a 320x180 slot clamped to the
//! available width, see [`template_preview_thumb_slot`], so vertical
//! templates paint tall and the quote card square as in the gallery),
//! category/tags, dimensions, duration and clip count
//! ([`template_clip_count`]), plus a text field per text slot. On the
//! frame the user clicks "Use template" it returns
//! `Some(customized_spec)` — built once by
//! [`apply_placeholder_values`] — and closes; apply that spec with
//! [`apply_template`] / [`apply_template_to_project`] as usual.
//!
//! Before applying, [`validate_placeholder_values`] reports unknown
//! placeholder ids and blank overrides of non-blank defaults, and
//! [`missing_placeholder_values`] lists slot ids with no provided
//! value (see their docs for the exact rules and problem strings).
//!
//! The preview modal additionally paints the required-slot status
//! under the text fields ([`TemplatePreviewSlotStatus`]: a
//! `"Required slots: X/Y filled"` line plus the named missing list,
//! mirroring `welcome::TemplateSlotStatus`'s text shape — duplicated
//! here, see that struct's docs) and disables its Use button while
//! [`validate_template_slots`] refuses the canonical filled vector
//! built from the preview edits (see
//! [`TemplatePreviewState::slot_status`]). The preview state carries
//! text values only, so media slots read honestly unfilled there:
//! the slideshow cannot be Used from the modal until a media form
//! supplies real values (see [`preview_template_filled_vector`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use egui::{Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use crate::model;
use crate::welcome::{NewProjectSpec, ProjectFormat};

/// Number of diagonal bands painted per thumbnail gradient.
const GRADIENT_STEPS: usize = 24;
/// Minimum card width (points) used to pick the grid column count.
const CARD_MIN_WIDTH: f32 = 230.0;
/// Horizontal/vertical gap between gallery cards, in points.
const GRID_SPACING: f32 = 12.0;

/// Leading space that centres the gallery grid row in `available_width`
/// (T2909, T2903 audit slice S1/N11): half the slack left after a row of
/// `columns` cards of `card_width` each, separated by `gap`:
/// `((available_width - (card_width * columns + gap * (columns - 1))) / 2)`
/// clamped at 0. Mirrors the welcome presets row in `welcome.rs`, which
/// leads its centred card row with half the slack the same way. Pure
/// arithmetic (no layout reads), so the centring is unit-testable without
/// a render: a row that exactly fills or overflows the available width
/// (and any degenerate input — zero columns, a non-positive or
/// non-finite width/gap) yields `0.0`, i.e. the old left-packed layout.
pub fn gallery_grid_leading_space(
    available_width: f32,
    columns: usize,
    card_width: f32,
    gap: f32,
) -> f32 {
    if columns == 0
        || !available_width.is_finite()
        || available_width <= 0.0
        || !card_width.is_finite()
        || card_width <= 0.0
        || !gap.is_finite()
        || gap < 0.0
    {
        return 0.0;
    }
    let row_width = card_width * columns as f32 + gap * (columns - 1) as f32;
    ((available_width - row_width) / 2.0).max(0.0)
}

// ---------------------------------------------------------------------------
// Gallery categories (the web platform pills, plus the `All` filter)
// ---------------------------------------------------------------------------

/// Gallery category: one of the web welcome-screen platform pills
/// (TikTok / Instagram / YouTube / General), plus [`Self::All`], which
/// is only a filter value — no template is categorised `All`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TemplateCategory {
    /// Filter matching every template. Never a template's own category.
    #[default]
    All,
    TikTok,
    Instagram,
    YouTube,
    General,
}

impl TemplateCategory {
    /// All pill values in display order (`All` first).
    pub const ALL_PILLS: [Self; 5] = [
        Self::All,
        Self::TikTok,
        Self::Instagram,
        Self::YouTube,
        Self::General,
    ];

    /// The four real categories (everything except the `All` filter),
    /// in pill order.
    pub const CATEGORIES: [Self; 4] = [Self::TikTok, Self::Instagram, Self::YouTube, Self::General];

    /// Pill label, e.g. `"TikTok"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::TikTok => "TikTok",
            Self::Instagram => "Instagram",
            Self::YouTube => "YouTube",
            Self::General => "General",
        }
    }

    pub fn is_all(self) -> bool {
        matches!(self, Self::All)
    }

    /// Whether the filter `self` matches a template in `category`.
    /// `All` matches everything; otherwise an exact match is required.
    pub fn matches(self, category: TemplateCategory) -> bool {
        self.is_all() || self == category
    }
}

/// Map a web template's raw `category` (or its social category) to a
/// gallery pill, mirroring `socialCategoryForTemplate` plus the
/// `CategoryTabs` platform grouping: `tiktok` -> TikTok,
/// `instagram*` -> Instagram, `youtube*` -> YouTube, and everything
/// else (`lower-third`, `slideshow`, `intro`, `promo`, `custom`, ...)
/// -> General.
pub fn gallery_category_for_source(source_category: &str) -> TemplateCategory {
    match source_category {
        "tiktok" => TemplateCategory::TikTok,
        "instagram" | "instagram-reels" | "instagram-stories" | "instagram-post" => {
            TemplateCategory::Instagram
        }
        "youtube" | "youtube-video" | "youtube-shorts" => TemplateCategory::YouTube,
        _ => TemplateCategory::General,
    }
}

// ---------------------------------------------------------------------------
// Built-in template data
// ---------------------------------------------------------------------------

/// Fade durations authored on one template slot, in seconds: how
/// long the slot's clip fades in from transparent and fades out to
/// transparent. This is the native mirror of the two web fade
/// spellings a template apply can produce:
///
/// * **Text slots** carry it as the web `TextAnimation`
///   (`text/types.ts:188-200,205`: `preset: "fade"`, `inDuration`,
///   `outDuration`) that `materializeTemplateText` stamps on every
///   newly materialized text clip
///   (`template-project-content.ts:170-175`, called from both web
///   apply paths, `template-engine.ts:1318-1322` and `:1805-1810`):
///   preset `"fade"`, `params.easing` `"ease-out"`, `inDuration`
///   0.5, `outDuration` 0.3 — see [`Self::WEB_DEFAULT`]. Native
///   stores that animation verbatim in `model::TextClip.animation`
///   (`model.rs`, `Option<Value>`, "not yet ported").
/// * **Media slots** carry it as the typed timeline fade
///   `model::ClipFade { fade_in, fade_out }` (`model.rs`, the web
///   `Clip.fade`), when a custom slot authors one. The nine web
///   builtins' timeline clips carry no `fade` at all (zero `fade:`
///   in `template-engine.ts`), so their media slots here are
///   `None` and their placeholder clips stay fade-free.
///
/// `None` on a slot means *no fade*: the appliers leave the applied
/// clip's fade/animation `None`, which serialises exactly like a
/// template applied before fade carry existed (the keys are
/// skipped). A present spec is carried verbatim only when both
/// durations are finite and `>= 0.0`; a non-finite or negative
/// duration drops the whole spec to the absent behaviour instead
/// of emitting an invalid duration (see `carried_template_fade`).
///
/// Equality/hashing compare the `f64` fields by bit pattern, like
/// [`TemplateTextSlot`].
#[derive(Debug, Clone, Copy)]
pub struct TemplateFadeSpec {
    /// Fade-in duration in seconds (web `inDuration` /
    /// `ClipFade.fadeIn`).
    pub fade_in: f64,
    /// Fade-out duration in seconds (web `outDuration` /
    /// `ClipFade.fadeOut`).
    pub fade_out: f64,
}

impl TemplateFadeSpec {
    /// The web `materializeTemplateText` default fade for a newly
    /// materialized template text clip (`preset: "fade"`,
    /// `params.easing: "ease-out"`, in 0.5s / out 0.3s;
    /// `template-project-content.ts:170-175`). Every built-in's
    /// text slots carry this; the web sets it unconditionally on
    /// materialization rather than per-template, so no builtin
    /// template literal authors its own fade durations.
    pub const WEB_DEFAULT: Self = Self { fade_in: 0.5, fade_out: 0.3 };

    /// Whether this spec is carried onto an applied clip verbatim:
    /// both durations finite and `>= 0.0`. Anything else (NaN,
    /// infinite, negative) is dropped like an absent fade.
    pub fn is_valid(self) -> bool {
        self.fade_in.is_finite()
            && self.fade_out.is_finite()
            && self.fade_in >= 0.0
            && self.fade_out >= 0.0
    }
}

impl PartialEq for TemplateFadeSpec {
    fn eq(&self, other: &Self) -> bool {
        self.fade_in.to_bits() == other.fade_in.to_bits()
            && self.fade_out.to_bits() == other.fade_out.to_bits()
    }
}

impl Eq for TemplateFadeSpec {}

impl std::hash::Hash for TemplateFadeSpec {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash as _;
        self.fade_in.to_bits().hash(state);
        self.fade_out.to_bits().hash(state);
    }
}

/// One text/copy slot of a template, mirroring one `type: "text"`
/// entry of a web builtin's `placeholders` in `template-engine.ts`
/// together with the timeline clip that carries it there: the
/// placeholder default copy, its `required` flag, that clip's
/// authored `startTime`, `duration` and transform `position` in the
/// web template timeline, and its fade spec ([`TemplateFadeSpec`]:
/// the web `materializeTemplateText` default fade animation every
/// built-in text slot materializes with).
///
/// The `f64` fields are seconds / normalised frame fractions. Equality
/// and hashing compare their bit patterns, so the struct can stay
/// `Eq` + `Hash` (`NaN` slots would compare equal to themselves; the
/// built-in slots are all finite).
#[derive(Debug, Clone)]
pub struct TemplateTextSlot {
    /// Web placeholder id, e.g. `"channel-name"`, `"hook-text"`.
    pub placeholder_id: &'static str,
    /// Web placeholder label, e.g. `"Channel Name"`.
    pub label: &'static str,
    /// Web placeholder `defaultValue`: the copy the built-in starts
    /// with, e.g. `"Your Channel"`.
    pub default_text: &'static str,
    /// Web placeholder `required` flag: a blank resolved value for a
    /// required slot is a validation error (see
    /// [`validate_placeholder_values`] / [`validate_template_slots`]),
    /// mirroring `TemplateEngine.applyTemplate`'s required check in
    /// `template-engine.ts` (default values fill in before the check,
    /// so an absent value with a non-blank default is fine).
    pub required: bool,
    /// Web timeline clip `startTime`, in seconds.
    pub start_time: f64,
    /// Web timeline clip `duration`, in seconds.
    pub duration: f64,
    /// Web timeline clip transform position (normalised frame
    /// fractions, centre-origin `0.5, 0.5`).
    pub position: model::Point,
    /// Fade animation this slot's text clip materializes with (see
    /// [`TemplateFadeSpec`]): `Some(TemplateFadeSpec::WEB_DEFAULT)`
    /// on every built-in (the web `materializeTemplateText` fade),
    /// `None` for a custom spec that authors no fade — the applied
    /// [`model::TextClip`]'s `animation` then stays `None`.
    pub fade: Option<TemplateFadeSpec>,
}

impl PartialEq for TemplateTextSlot {
    fn eq(&self, other: &Self) -> bool {
        self.placeholder_id == other.placeholder_id
            && self.label == other.label
            && self.default_text == other.default_text
            && self.required == other.required
            && self.start_time.to_bits() == other.start_time.to_bits()
            && self.duration.to_bits() == other.duration.to_bits()
            && self.position.x.to_bits() == other.position.x.to_bits()
            && self.position.y.to_bits() == other.position.y.to_bits()
            && self.fade == other.fade
    }
}

impl Eq for TemplateTextSlot {}

impl std::hash::Hash for TemplateTextSlot {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash as _;
        self.placeholder_id.hash(state);
        self.label.hash(state);
        self.default_text.hash(state);
        self.required.hash(state);
        self.start_time.to_bits().hash(state);
        self.duration.to_bits().hash(state);
        self.position.x.to_bits().hash(state);
        self.position.y.to_bits().hash(state);
        self.fade.hash(state);
    }
}

/// Kind of a template media placeholder slot, resolved from the web
/// timeline track that carries its clips: the slideshow's photos sit
/// on an `image` track (`track-images` in `template-engine.ts`), so
/// they are [`Self::Image`] even though their placeholder entries are
/// `type: "media"`. The kind is preserved on the derived placeholder
/// media items (see [`TemplateMediaKind::media_type`]) instead of
/// collapsing every media slot to video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TemplateMediaKind {
    /// Video media slot (the legacy fallback for a custom spec that
    /// only derives a media count from `placeholder_count`).
    #[default]
    Video,
    /// Image media slot (the slideshow's five photos).
    Image,
    /// Audio media slot.
    Audio,
}

impl TemplateMediaKind {
    /// The [`model::MediaType`] a derived placeholder media item for a
    /// slot of this kind carries.
    pub fn media_type(self) -> model::MediaType {
        match self {
            Self::Video => model::MediaType::Video,
            Self::Image => model::MediaType::Image,
            Self::Audio => model::MediaType::Audio,
        }
    }

    /// The [`model::TrackType`] of the web timeline track carrying
    /// slots of this kind.
    pub fn track_type(self) -> model::TrackType {
        match self {
            Self::Video => model::TrackType::Video,
            Self::Image => model::TrackType::Image,
            Self::Audio => model::TrackType::Audio,
        }
    }

    /// Web media-type label (`"video"` / `"image"` / `"audio"`), as in
    /// a web `MediaItem.type`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Image => "image",
            Self::Audio => "audio",
        }
    }
}

/// One media placeholder slot of a template, mirroring one
/// `type: "media"` entry of a web builtin's `placeholders` in
/// `template-engine.ts` together with the timeline clip that carries
/// it there: the placeholder id/label/`required` flag, the slot's
/// [`TemplateMediaKind`] (from its timeline track's type), that
/// clip's authored `startTime`/`duration`, and its fade spec
/// ([`TemplateFadeSpec`]: `None` on every built-in — the web
/// timeline clips carry no `fade` — carried to the typed
/// `model::Clip::fade` when a custom slot authors one).
///
/// Only the slideshow builtin has media slots (five photos); every
/// other builtin's `media_slots` is empty. Equality and hashing
/// compare the `f64` fields by bit pattern, like
/// [`TemplateTextSlot`].
#[derive(Debug, Clone)]
pub struct TemplateMediaSlot {
    /// Web placeholder id, e.g. `"image-1"`.
    pub placeholder_id: &'static str,
    /// Web placeholder label, e.g. `"Photo 1"`.
    pub label: &'static str,
    /// Web placeholder `required` flag (slideshow `image-1..3` true,
    /// `image-4..5` false). See [`TemplateTextSlot::required`].
    pub required: bool,
    /// Kind resolved from the web timeline track carrying this slot
    /// (`Image` for the slideshow's photo clips on `track-images`).
    pub kind: TemplateMediaKind,
    /// Web timeline clip `startTime`, in seconds.
    pub start_time: f64,
    /// Web timeline clip `duration`, in seconds.
    pub duration: f64,
    /// Fade this slot's placeholder [`model::Clip`] materializes
    /// with (see [`TemplateFadeSpec`]): `None` on every built-in
    /// (web timeline clips carry no `fade`), so built-in
    /// placeholder clips keep `fade: None` exactly as before.
    pub fade: Option<TemplateFadeSpec>,
}

impl PartialEq for TemplateMediaSlot {
    fn eq(&self, other: &Self) -> bool {
        self.placeholder_id == other.placeholder_id
            && self.label == other.label
            && self.required == other.required
            && self.kind == other.kind
            && self.start_time.to_bits() == other.start_time.to_bits()
            && self.duration.to_bits() == other.duration.to_bits()
            && self.fade == other.fade
    }
}

impl Eq for TemplateMediaSlot {}

impl std::hash::Hash for TemplateMediaSlot {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash as _;
        self.placeholder_id.hash(state);
        self.label.hash(state);
        self.required.hash(state);
        self.kind.hash(state);
        self.start_time.to_bits().hash(state);
        self.duration.to_bits().hash(state);
        self.fade.hash(state);
    }
}

/// One built-in template: the gallery-relevant slice of a web
/// `BUILTIN_TEMPLATES` entry (identity, duration, frame rate,
/// editable-placeholder count, tags) plus the `TemplateThumb`
/// fallback gradient stops and the web entry's text/copy slots
/// ([`TemplateTextSlot`]) and media slots ([`TemplateMediaSlot`]).
///
/// `PartialEq`/`Eq`/`Hash` are manual (like [`TemplateTextSlot`]'s)
/// because [`Self::fps`] is an `f64`: they compare/hash its bit
/// pattern along with every other field.
#[derive(Debug, Clone, Copy)]
pub struct TemplateSpec {
    /// Web template id, e.g. `"builtin-youtube-intro"`.
    pub id: &'static str,
    /// Display name, e.g. `"YouTube Intro"`.
    pub name: &'static str,
    /// Web description.
    pub description: &'static str,
    /// Gallery pill category (never [`TemplateCategory::All`]).
    pub category: TemplateCategory,
    /// Raw web `category` field (`"youtube"`, `"lower-third"`, ...).
    /// [`gallery_category_for_source`] maps this to `category`.
    pub source_category: &'static str,
    /// Timeline duration in seconds (`timeline.duration` on the web).
    pub duration_secs: u32,
    /// Frame rate in frames per second (`settings.frameRate` on the
    /// web): `30.0` on all nine built-ins. Stored per template (the
    /// web welcome presets' 30 fps is *not* relied on):
    /// [`apply_template`] writes it to `settings.frame_rate` when it
    /// is finite and positive. See also [`Self::frame_rate`].
    pub fps: f64,
    /// Number of placeholders — the web card's "{count} editable" badge:
    /// media slots plus [`Self::text_slots`]. For the nine built-ins
    /// this equals `media_slots.len() + text_slots.len()`; for a
    /// custom spec with no explicit media slots the media count is
    /// derived as the difference (see [`Self::media_placeholder_count`]).
    pub placeholder_count: usize,
    /// Text/copy slots of this template, in web timeline order (see
    /// [`TemplateTextSlot`]). Empty for a spec with no copy slots;
    /// such specs instantiate placeholders only. [`apply_template`]
    /// turns each non-blank slot into a real [`model::TextClip`].
    pub text_slots: &'static [TemplateTextSlot],
    /// Media placeholder slots of this template, in web placeholder
    /// order (see [`TemplateMediaSlot`]). Empty for the eight all-text
    /// built-ins; the slideshow carries its five photo slots here. When
    /// non-empty this list is authoritative for the media-slot count
    /// and kinds (see [`Self::media_placeholder_count`]); when empty, a
    /// custom spec's media count falls back to the legacy derivation
    /// `placeholder_count - text_slots.len()` with
    /// [`TemplateMediaKind::Video`] placeholders.
    pub media_slots: &'static [TemplateMediaSlot],
    /// Web tags (the card shows the first two, plus a `+n` overflow).
    pub tags: &'static [&'static str],
    /// Gradient start colour `[r, g, b]` (top-left), from the web
    /// `TemplateThumb` fallback gradient for this template id.
    pub from_color: [u8; 3],
    /// Gradient end colour `[r, g, b]` (bottom-right).
    pub to_color: [u8; 3],
    /// Two-letter monogram painted over the gradient (web `initialsFor`).
    pub initials: &'static str,
}

/// Short alias for [`TemplateSpec`]: the template DTO the gallery and
/// [`apply_template_to_project`] operate on. (`TemplateSpec` carries no
/// stored [`model::Track`]/[`model::Clip`] values — see the field
/// mapping on [`apply_template_to_project`].)
pub type Template = TemplateSpec;

impl PartialEq for TemplateSpec {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.description == other.description
            && self.category == other.category
            && self.source_category == other.source_category
            && self.duration_secs == other.duration_secs
            && self.fps.to_bits() == other.fps.to_bits()
            && self.placeholder_count == other.placeholder_count
            && self.text_slots == other.text_slots
            && self.media_slots == other.media_slots
            && self.tags == other.tags
            && self.from_color == other.from_color
            && self.to_color == other.to_color
            && self.initials == other.initials
    }
}

impl Eq for TemplateSpec {}

impl std::hash::Hash for TemplateSpec {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash as _;
        self.id.hash(state);
        self.name.hash(state);
        self.description.hash(state);
        self.category.hash(state);
        self.source_category.hash(state);
        self.duration_secs.hash(state);
        self.fps.to_bits().hash(state);
        self.placeholder_count.hash(state);
        self.text_slots.hash(state);
        self.media_slots.hash(state);
        self.tags.hash(state);
        self.from_color.hash(state);
        self.to_color.hash(state);
        self.initials.hash(state);
    }
}

impl TemplateSpec {
    /// Duration badge, formatted like the web `TemplateCard`:
    /// `"10s"` under a minute, `"1m"` / `"1m 5s"` at or over it.
    pub fn duration_label(&self) -> String {
        format_duration_secs(self.duration_secs)
    }

    /// Editable badge, e.g. `"2 editable"` (web wording, kept verbatim
    /// even for a count of 1).
    pub fn editable_label(&self) -> String {
        format!("{} editable", self.placeholder_count)
    }

    /// Frame rate accessor: the stored [`Self::fps`] verbatim (the
    /// web `settings.frameRate`). [`apply_template`] only writes it
    /// when finite and positive; this accessor never sanitises.
    pub fn frame_rate(&self) -> f64 {
        self.fps
    }

    /// Number of media (non-copy) placeholder slots. When
    /// [`Self::media_slots`] is non-empty it is authoritative and its
    /// length is returned; when it is empty the count is derived as
    /// `placeholder_count - text_slots.len()`, saturating at 0 for a
    /// custom spec whose copy slots outnumber its editable count
    /// (the legacy behaviour for specs that only set
    /// `placeholder_count`). [`apply_template`] creates one
    /// placeholder media clip per media slot; the nine built-ins have
    /// 5 (slideshow photos) or 0 either way.
    pub fn media_placeholder_count(&self) -> usize {
        if !self.media_slots.is_empty() {
            self.media_slots.len()
        } else {
            self.placeholder_count.saturating_sub(self.text_slots.len())
        }
    }

    /// Kind of the `index`-th (0-based) media slot: the explicit
    /// [`TemplateMediaSlot::kind`] when [`Self::media_slots`] carries
    /// the slot, else [`TemplateMediaKind::Video`] (the legacy derived
    /// placeholders are videos, as before). An out-of-range `index`
    /// also yields `Video`.
    pub fn media_kind_for(&self, index: usize) -> TemplateMediaKind {
        self.media_slots
            .get(index)
            .map(|slot| slot.kind)
            .unwrap_or_default()
    }

    /// Fade spec authored on the `index`-th (0-based) media slot,
    /// verbatim: the explicit [`TemplateMediaSlot::fade`] when
    /// [`Self::media_slots`] carries the slot, else `None` (legacy
    /// derived placeholders and every built-in carry no media
    /// fade). The appliers carry it onto the placeholder
    /// [`model::Clip::fade`] only when [`TemplateFadeSpec::is_valid`]
    /// (see `carried_template_fade`); this accessor never sanitises.
    pub fn media_fade_for(&self, index: usize) -> Option<TemplateFadeSpec> {
        self.media_slots.get(index).and_then(|slot| slot.fade)
    }

    /// Number of text/copy slots whose web `required` flag is set.
    pub fn required_text_slot_count(&self) -> usize {
        self.text_slots.iter().filter(|slot| slot.required).count()
    }

    /// Number of media slots whose web `required` flag is set. Legacy
    /// derived media slots (no explicit [`Self::media_slots`]) carry
    /// no required data and count as not required: for the built-ins
    /// this is 3 (slideshow `image-1..3`) or 0.
    pub fn required_media_slot_count(&self) -> usize {
        self.media_slots.iter().filter(|slot| slot.required).count()
    }

    /// Total number of required slots (text plus media), counting
    /// each slot's web `required` flag once.
    pub fn required_slot_count(&self) -> usize {
        self.required_text_slot_count() + self.required_media_slot_count()
    }

    /// Category badge label, e.g. `"TikTok"`.
    pub fn category_label(&self) -> &'static str {
        self.category.label()
    }

    pub fn from_color32(&self) -> Color32 {
        Color32::from_rgb(self.from_color[0], self.from_color[1], self.from_color[2])
    }

    pub fn to_color32(&self) -> Color32 {
        Color32::from_rgb(self.to_color[0], self.to_color[1], self.to_color[2])
    }

    /// Welcome-screen format (aspect) of this template, mirroring the
    /// web template's `settings.width`/`settings.height` in
    /// `template-engine.ts`: landscape templates are 1920x1080
    /// (16:9), vertical ones 1080x1920 (9:16), and the quote card is
    /// 1080x1080 (1:1). Those are exactly the `ProjectFormat` presets.
    ///
    /// The nine built-ins are matched by id; for any other spec the
    /// aspect is inferred from its `square`/`vertical` tags, id and
    /// description, then from a TikTok category, defaulting to
    /// landscape.
    pub fn project_format(&self) -> ProjectFormat {
        match self.id {
            "builtin-youtube-intro" | "builtin-lower-third" | "builtin-slideshow" => {
                ProjectFormat::Horizontal
            }
            "builtin-tiktok-promo" | "builtin-instagram-reel" | "builtin-youtube-shorts"
            | "builtin-product-promo" | "builtin-countdown" => ProjectFormat::Vertical,
            "builtin-quote-card" => ProjectFormat::Square,
            _ => self.inferred_project_format(),
        }
    }

    /// Aspect-ratio label derived from [`Self::project_format`], e.g.
    /// `"9:16"`.
    pub fn aspect_label(&self) -> &'static str {
        self.project_format().aspect_label()
    }

    /// `(width, height)` in pixels for [`apply_template`]: the
    /// `NewProjectSpec` preset for [`Self::project_format`].
    pub fn dimensions(&self) -> (i64, i64) {
        let dims: NewProjectSpec = self.project_format().spec();
        (i64::from(dims.width), i64::from(dims.height))
    }

    /// Aspect inference for specs that are not one of the nine
    /// built-ins (see [`Self::project_format`]).
    fn inferred_project_format(&self) -> ProjectFormat {
        let has_marker = |marker: &str| {
            self.tags
                .iter()
                .any(|tag| tag.eq_ignore_ascii_case(marker))
                || self.description.to_ascii_lowercase().contains(marker)
                || self.id.to_ascii_lowercase().contains(marker)
        };
        if has_marker("square") {
            ProjectFormat::Square
        } else if has_marker("vertical")
            || self.source_category == "tiktok"
            || self.category == TemplateCategory::TikTok
        {
            ProjectFormat::Vertical
        } else {
            ProjectFormat::Horizontal
        }
    }

    /// Method form of [`apply_template`]: apply this template to
    /// `base_project_file` and return the new project file.
    pub fn apply_template(&self, base_project_file: model::ProjectFile) -> model::ProjectFile {
        crate::templates::apply_template(self, base_project_file)
    }
}

/// The nine built-in templates, in the web `BUILTIN_TEMPLATES` order.
/// Gradient stops are the `TemplateThumb` fallback hues for each id
/// converted from HSL (see the module docs).
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers returned by [`template_by_id`] / [`search_templates`]
/// need not be `std::ptr::eq` to pointers taken from a separately
/// iterated `const` copy (holds on some toolchains but not, e.g.,
/// in Linux CI). A `static` has one canonical address, so all
/// lookups return pointers into the same table.
pub static BUILTIN_TEMPLATES: &'static [TemplateSpec] = &[
    TemplateSpec {
        id: "builtin-youtube-intro",
        name: "YouTube Intro",
        description: "10-second animated intro with logo and channel name",
        category: TemplateCategory::YouTube,
        source_category: "youtube",
        duration_secs: 10,
        // Web settings.frameRate: 30 (template-engine.ts:61).
        fps: 30.0,
        placeholder_count: 1,
        // Web: clip-channel-name on track-text-1, 1s + 8s, centred.
        text_slots: &[TemplateTextSlot {
            placeholder_id: "channel-name",
            label: "Channel Name",
            default_text: "Your Channel",
            // Web placeholder required: true (:116).
            required: true,
            start_time: 1.0,
            duration: 8.0,
            position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
            fade: Some(TemplateFadeSpec::WEB_DEFAULT),
        }],
        media_slots: &[],
        tags: &["youtube", "intro", "animated"],
        // hsl(8 68% 44%) -> hsl(113 72% 30%)
        from_color: [188, 56, 36],
        to_color: [34, 132, 21],
        initials: "YI",
    },
    TemplateSpec {
        id: "builtin-tiktok-promo",
        name: "TikTok Promo",
        description: "Vertical 15-second promo with call-to-action text",
        category: TemplateCategory::TikTok,
        source_category: "tiktok",
        duration_secs: 15,
        // Web settings.frameRate: 30 (:135).
        fps: 30.0,
        placeholder_count: 1,
        // Web: clip-cta on track-text-1, 10s + 5s, lower third.
        text_slots: &[TemplateTextSlot {
            placeholder_id: "cta-text",
            label: "Call to Action",
            default_text: "Swipe Up!",
            // Web placeholder required: true (:193).
            required: true,
            start_time: 10.0,
            duration: 5.0,
            position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.85 },
            fade: Some(TemplateFadeSpec::WEB_DEFAULT),
        }],
        media_slots: &[],
        tags: &["tiktok", "vertical", "promo"],
        // hsl(173 68% 44%) -> hsl(233 72% 30%)
        from_color: [36, 188, 171],
        to_color: [21, 34, 132],
        initials: "TP",
    },
    TemplateSpec {
        id: "builtin-lower-third",
        name: "Lower Third",
        description: "Professional name & title overlay for interviews",
        category: TemplateCategory::General,
        source_category: "lower-third",
        duration_secs: 5,
        // Web settings.frameRate: 30 (:212).
        fps: 30.0,
        placeholder_count: 2,
        // Web: clip-name 0.5s + 4s and clip-title 0.7s + 3.8s, lower left.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "name",
                label: "Name",
                default_text: "John Smith",
                // Web placeholder required: true (:301).
                required: true,
                start_time: 0.5,
                duration: 4.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.15, y: 0.82 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "title",
                label: "Title/Position",
                default_text: "CEO, Company Inc.",
                // Web placeholder required: false (:308).
                required: false,
                start_time: 0.7,
                duration: 3.8,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.15, y: 0.88 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["lower-third", "name", "title", "interview"],
        // hsl(227 68% 44%) -> hsl(286 72% 30%)
        from_color: [36, 69, 188],
        to_color: [106, 21, 132],
        initials: "LT",
    },
    TemplateSpec {
        id: "builtin-slideshow",
        name: "Photo Slideshow",
        description: "30-second slideshow with 5 image slots",
        category: TemplateCategory::General,
        source_category: "slideshow",
        duration_secs: 30,
        // Web settings.frameRate: 30 (:327).
        fps: 30.0,
        placeholder_count: 6,
        // Web: clip-caption on track-text-caption, 2s + 26s, bottom.
        // The other five placeholders are the media image slots.
        text_slots: &[TemplateTextSlot {
            placeholder_id: "caption",
            label: "Caption",
            default_text: "My Photo Album",
            // Web placeholder required: false (:468).
            required: false,
            start_time: 2.0,
            duration: 26.0,
            position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.9 },
            fade: Some(TemplateFadeSpec::WEB_DEFAULT),
        }],
        // Web: clip-image-1..5 on the image track `track-images`
        // (:334-417), 6s each from 0/6/12/18/24; placeholders
        // image-1..5 Photos 1-5, required true/true/true/false/false
        // (:459-463). Kind Image (image track), not Video.
        media_slots: &[
            TemplateMediaSlot {
                placeholder_id: "image-1",
                label: "Photo 1",
                required: true,
                kind: TemplateMediaKind::Image,
                start_time: 0.0,
                duration: 6.0,
                fade: None,
            },
            TemplateMediaSlot {
                placeholder_id: "image-2",
                label: "Photo 2",
                required: true,
                kind: TemplateMediaKind::Image,
                start_time: 6.0,
                duration: 6.0,
                fade: None,
            },
            TemplateMediaSlot {
                placeholder_id: "image-3",
                label: "Photo 3",
                required: true,
                kind: TemplateMediaKind::Image,
                start_time: 12.0,
                duration: 6.0,
                fade: None,
            },
            TemplateMediaSlot {
                placeholder_id: "image-4",
                label: "Photo 4",
                required: false,
                kind: TemplateMediaKind::Image,
                start_time: 18.0,
                duration: 6.0,
                fade: None,
            },
            TemplateMediaSlot {
                placeholder_id: "image-5",
                label: "Photo 5",
                required: false,
                kind: TemplateMediaKind::Image,
                start_time: 24.0,
                duration: 6.0,
                fade: None,
            },
        ],
        tags: &["slideshow", "photos", "memories"],
        // hsl(24 68% 44%) -> hsl(133 72% 30%)
        from_color: [188, 97, 36],
        to_color: [21, 132, 45],
        initials: "PS",
    },
    TemplateSpec {
        id: "builtin-instagram-reel",
        name: "Instagram Reel",
        description: "30-second vertical reel with animated hook text",
        category: TemplateCategory::Instagram,
        source_category: "instagram",
        duration_secs: 30,
        // Web settings.frameRate: 30 (:487).
        fps: 30.0,
        placeholder_count: 2,
        // Web: clip-hook 0.5s + 4s (top) and clip-cta-reel 25s + 5s.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "hook-text",
                label: "Hook Text",
                default_text: "Wait for it...",
                // Web placeholder required: true (:576).
                required: true,
                start_time: 0.5,
                duration: 4.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.15 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "cta-text",
                label: "Call to Action",
                default_text: "Follow for more!",
                // Web placeholder required: false (:583).
                required: false,
                start_time: 25.0,
                duration: 5.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.85 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["instagram", "reel", "vertical", "hook"],
        // hsl(280 68% 44%) -> hsl(24 72% 30%)
        from_color: [138, 36, 188],
        to_color: [132, 65, 21],
        initials: "IR",
    },
    TemplateSpec {
        id: "builtin-youtube-shorts",
        name: "YouTube Short",
        description: "60-second vertical short with title and subscribe CTA",
        category: TemplateCategory::YouTube,
        source_category: "youtube",
        duration_secs: 60,
        // Web settings.frameRate: 30 (:602).
        fps: 30.0,
        placeholder_count: 2,
        // Web: clip-title-short 0s + 5s (top) and clip-subscribe 50s + 10s.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "title",
                label: "Video Title",
                default_text: "Did You Know?",
                // Web placeholder required: true (:685).
                required: true,
                start_time: 0.0,
                duration: 5.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.1 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "subscribe-cta",
                label: "Subscribe CTA",
                default_text: "Subscribe for more!",
                // Web placeholder required: false (:692).
                required: false,
                start_time: 50.0,
                duration: 10.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.9 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["youtube", "shorts", "vertical", "subscribe"],
        // hsl(23 68% 44%) -> hsl(124 72% 30%)
        from_color: [188, 94, 36],
        to_color: [21, 132, 29],
        initials: "YS",
    },
    TemplateSpec {
        id: "builtin-quote-card",
        name: "Quote Card",
        description: "Animated quote card with author attribution",
        category: TemplateCategory::Instagram,
        source_category: "instagram",
        duration_secs: 10,
        // Web settings.frameRate: 30 (:711).
        fps: 30.0,
        placeholder_count: 2,
        // Web: clip-quote 0.5s + 9s and clip-author 1.5s + 8s.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "quote",
                label: "Quote",
                default_text: "The only way to do great work is to love what you do.",
                // Web placeholder required: true (:797).
                required: true,
                start_time: 0.5,
                duration: 9.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.45 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "author",
                label: "Author",
                default_text: "- Steve Jobs",
                // Web placeholder required: true (:804).
                required: true,
                start_time: 1.5,
                duration: 8.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.7 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["instagram", "quote", "inspiration", "square"],
        // hsl(272 68% 44%) -> hsl(23 72% 30%)
        from_color: [117, 36, 188],
        to_color: [132, 64, 21],
        initials: "QC",
    },
    TemplateSpec {
        id: "builtin-product-promo",
        name: "Product Promo",
        description: "15-second TikTok-style product showcase",
        category: TemplateCategory::TikTok,
        source_category: "tiktok",
        duration_secs: 15,
        // Web settings.frameRate: 30 (:823).
        fps: 30.0,
        placeholder_count: 3,
        // Web: headline 0s + 5s, price 5s + 10s, cta-promo 10s + 5s.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "headline",
                label: "Headline",
                default_text: "NEW ARRIVAL",
                // Web placeholder required: true (:943).
                required: true,
                start_time: 0.0,
                duration: 5.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.12 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "price",
                label: "Price",
                default_text: "$29.99",
                // Web placeholder required: true (:950).
                required: true,
                start_time: 5.0,
                duration: 10.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.75 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "cta",
                label: "Call to Action",
                default_text: "Shop Now - Link in Bio!",
                // Web placeholder required: true (:957).
                required: true,
                start_time: 10.0,
                duration: 5.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.88 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["tiktok", "product", "promo", "ecommerce"],
        // hsl(180 68% 44%) -> hsl(282 72% 30%)
        from_color: [36, 188, 188],
        to_color: [99, 21, 132],
        initials: "PP",
    },
    TemplateSpec {
        id: "builtin-countdown",
        name: "Countdown Timer",
        description: "Event countdown with date and title",
        category: TemplateCategory::Instagram,
        source_category: "instagram",
        duration_secs: 10,
        // Web settings.frameRate: 30 (:976).
        fps: 30.0,
        placeholder_count: 3,
        // Web: event 0s + 10s, date 1s + 9s, swipe 5s + 5s.
        text_slots: &[
            TemplateTextSlot {
                placeholder_id: "event-name",
                label: "Event Name",
                default_text: "LAUNCH DAY",
                // Web placeholder required: true (:1090).
                required: true,
                start_time: 0.0,
                duration: 10.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.25 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "event-date",
                label: "Date",
                default_text: "January 20th",
                // Web placeholder required: true (:1097).
                required: true,
                start_time: 1.0,
                duration: 9.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.6 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
            TemplateTextSlot {
                placeholder_id: "swipe-cta",
                label: "Swipe CTA",
                default_text: "Swipe Up for Details",
                // Web placeholder required: false (:1104).
                required: false,
                start_time: 5.0,
                duration: 5.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.9 },
                fade: Some(TemplateFadeSpec::WEB_DEFAULT),
            },
        ],
        media_slots: &[],
        tags: &["instagram", "stories", "countdown", "event"],
        // hsl(288 68% 44%) -> hsl(29 72% 30%)
        from_color: [158, 36, 188],
        to_color: [132, 75, 21],
        initials: "CT",
    },
];

/// Number of built-in templates (`BUILTIN_TEMPLATES.len()`).
pub fn builtin_template_count() -> usize {
    BUILTIN_TEMPLATES.len()
}

/// Ids of the built-in templates, in catalog ([`BUILTIN_TEMPLATES`])
/// order: `spec.id` for each spec, in the order they appear in the
/// catalog.
pub fn builtin_template_ids() -> Vec<&'static str> {
    BUILTIN_TEMPLATES.iter().map(|spec| spec.id).collect()
}

/// Format a duration like the web `TemplateCard`: `"{s}s"` below a
/// minute, `"{m}m"` for whole minutes, `"{m}m {s}s"` otherwise.
pub fn format_duration_secs(duration_secs: u32) -> String {
    if duration_secs < 60 {
        return format!("{duration_secs}s");
    }
    let minutes = duration_secs / 60;
    let seconds = duration_secs % 60;
    if seconds > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{minutes}m")
    }
}

/// A duration/start component for timeline math: the value itself when
/// it is finite and positive, otherwise `0.0`. There is no shared
/// helper for this in this file, so the check is kept local (the
/// idiom used elsewhere in the crate). Negative and non-finite
/// (`NaN`/infinite) components therefore contribute nothing instead
/// of poisoning the total.
fn sanitized_non_negative_secs(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Total duration of `spec` in seconds: the maximum end over all of
/// its timed elements. The actual [`TemplateSpec`] fields are the
/// timeline `duration_secs` (an end at `duration_secs` from `0`) and
/// each [`TemplateTextSlot`]'s / [`TemplateMediaSlot`]'s
/// `start_time + duration`. So the result is
/// `max(duration_secs, max sanitized slot end)`, and a spec with
/// `duration_secs == 0` and no slots (or only slots whose
/// sanitized ends are `0`) yields `0.0`.
///
/// Each slot component is sanitized separately (see
/// `sanitized_non_negative_secs`): a negative or non-finite
/// `start_time`/`duration` contributes `0.0`, and a slot end that is
/// itself non-finite after summing is likewise treated as `0.0`.
/// For the nine built-ins the timeline duration is the largest end,
/// so this returns `f64::from(spec.duration_secs)`; a custom slot
/// authored past the timeline duration extends the total.
pub fn template_total_duration(spec: &TemplateSpec) -> f64 {
    let mut total = f64::from(spec.duration_secs);
    for slot in spec.text_slots {
        let end = sanitized_non_negative_secs(
            sanitized_non_negative_secs(slot.start_time)
                + sanitized_non_negative_secs(slot.duration),
        );
        if end > total {
            total = end;
        }
    }
    for slot in spec.media_slots {
        let end = sanitized_non_negative_secs(
            sanitized_non_negative_secs(slot.start_time)
                + sanitized_non_negative_secs(slot.duration),
        );
        if end > total {
            total = end;
        }
    }
    total
}

/// [`template_total_duration`] formatted as seconds with one decimal,
/// trailing `.0` trimmed: `30.0 -> "30s"`, `6.5 -> "6.5s"`,
/// `0.0 -> "0s"` (the usual `{:.1}` rounding applies). This is
/// deliberately not [`format_duration_secs`]: that helper takes an
/// integer `u32` and uses the web `TemplateCard` minutes format
/// (`60 -> "1m"`), which would both lose a fractional total from a
/// text slot and stop being a seconds label at a minute.
pub fn template_total_duration_label(spec: &TemplateSpec) -> String {
    let formatted = format!("{:.1}", template_total_duration(spec));
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed}s")
}

/// Number of text/copy slots of `spec` (`spec.text_slots.len()`). This
/// counts copy slots only, unlike `placeholder_count` (media slots plus
/// copy slots): the slideshow, for example, has 6 placeholders but only
/// 1 text slot (its caption).
pub fn template_text_slot_count(spec: &TemplateSpec) -> usize {
    spec.text_slots.len()
}

/// Whether `spec` has any text/copy slots, i.e.
/// [`template_text_slot_count`] is non-zero. Every built-in template
/// does; a custom spec with `text_slots: &[]` does not.
pub fn template_has_text_slots(spec: &TemplateSpec) -> bool {
    !spec.text_slots.is_empty()
}

/// Total number of slots of `spec`: its text/copy slots
/// (`spec.text_slots.len()`, see [`template_text_slot_count`]) plus
/// its media placeholder slots ([`TemplateSpec::media_placeholder_count`]:
/// the explicit `media_slots.len()` when present, else the legacy
/// derivation `placeholder_count - text_slots.len()` saturating at
/// 0). For the nine built-ins this therefore equals
/// `placeholder_count` (e.g. the slideshow: 1 caption + 5 photos = 6);
/// for a custom spec whose copy slots outnumber `placeholder_count`
/// (with no explicit media slots) it is just `text_slots.len()`.
/// Unlike [`template_clip_count`], blank text slots still count here.
/// This is also the length of the canonical slot list that
/// [`template_required_flags`] / [`validate_template_slots`] use.
pub fn template_slot_count(spec: &TemplateSpec) -> usize {
    spec.text_slots.len() + spec.media_placeholder_count()
}

/// Canonical slot list of `spec` as `(placeholder_id, label, required)`
/// triples, in the order [`validate_template_slots`]' `filled` slice
/// parallels: media slots first (explicit [`TemplateMediaSlot`]s in
/// order, or that many anonymous not-required slots for a legacy
/// derived media count), then text slots in `text_slots` order. For
/// the nine built-ins this is exactly the web `placeholders` order
/// (the slideshow lists `image-1..5` before `caption`, as in
/// `template-engine.ts`); every all-text builtin is just its text
/// slots in order. Anonymous derived slots get an empty id/label and
/// `required == false` (they carry no web data).
fn canonical_template_slots(spec: &TemplateSpec) -> Vec<(String, String, bool)> {
    let mut slots = Vec::with_capacity(template_slot_count(spec));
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

/// `required` flags of `spec`'s slots in canonical order (see
/// `canonical_template_slots`): media slots first, then text slots.
/// Its length is [`template_slot_count`]; e.g. the slideshow yields
/// `[true, true, true, false, false, false]` (Photos 1–3 required,
/// Photos 4–5 and the caption optional) and Lower Third yields
/// `[true, false]`.
pub fn template_required_flags(spec: &TemplateSpec) -> Vec<bool> {
    canonical_template_slots(spec)
        .into_iter()
        .map(|(_, _, required)| required)
        .collect()
}

/// Number of the template's text/copy slots flagged `required` on the
/// web (see [`TemplateSpec::required_text_slot_count`]).
pub fn template_required_text_slot_count(spec: &TemplateSpec) -> usize {
    spec.required_text_slot_count()
}

/// Number of the template's media slots flagged `required` on the web
/// (see [`TemplateSpec::required_media_slot_count`]): 3 for the
/// slideshow (Photos 1–3), 0 for every other builtin.
pub fn template_required_media_slot_count(spec: &TemplateSpec) -> usize {
    spec.required_media_slot_count()
}

/// Total number of `required` slots of `spec` (text plus media; see
/// [`TemplateSpec::required_slot_count`] and
/// [`template_required_flags`]).
pub fn template_required_slot_count(spec: &TemplateSpec) -> usize {
    spec.required_slot_count()
}

/// Placeholder ids of `spec`'s text/copy slots, in slot order: each
/// [`TemplateTextSlot::placeholder_id`] in `spec.text_slots` order.
/// This is text slots only: the slideshow (6 placeholders) yields
/// only `["caption"]`, its media ids (`image-1..5`) live on
/// `spec.media_slots`.
pub fn template_placeholder_ids(spec: &TemplateSpec) -> Vec<&'static str> {
    spec.text_slots
        .iter()
        .map(|slot| slot.placeholder_id)
        .collect()
}

/// Whether `spec` has a text/copy slot whose
/// [`TemplateTextSlot::placeholder_id`] exactly matches
/// `placeholder_id`. The match is exact: case-sensitive, with no
/// trimming or normalisation, so `"Caption"` and `" caption"` do not
/// match the slideshow's `"caption"`.
pub fn template_has_placeholder(spec: &TemplateSpec, placeholder_id: &str) -> bool {
    spec.text_slots
        .iter()
        .any(|slot| slot.placeholder_id == placeholder_id)
}

/// `(placeholder_id, default_text)` pairs for `spec`'s text/copy
/// slots, in slot order: each slot's
/// [`TemplateTextSlot::placeholder_id`] paired with its
/// [`TemplateTextSlot::default_text`] in `spec.text_slots` order.
/// Media placeholder slots have no ids or default copy on the spec,
/// so e.g. the slideshow (6 placeholders) yields only its caption
/// pair, and a spec with `text_slots: &[]` yields an empty vec.
pub fn template_placeholder_defaults(
    spec: &TemplateSpec,
) -> Vec<(&'static str, &'static str)> {
    spec.text_slots
        .iter()
        .map(|slot| (slot.placeholder_id, slot.default_text))
        .collect()
}

/// Monogram for a template name, mirroring the web `TemplateThumb`
/// `initialsFor`: the first letters of the first two `[A-Za-z0-9]+`
/// words of the name, uppercased; a single word contributes one letter,
/// and a name with no alphanumeric words falls back to the id's first
/// alphanumeric character (`"?"` if there is none).
pub fn initials_for(name: &str, id: &str) -> String {
    let mut initials = String::new();
    let mut in_word = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if !in_word {
                initials.push(ch.to_ascii_uppercase());
                if initials.len() >= 2 {
                    break;
                }
            }
            in_word = true;
        } else {
            in_word = false;
        }
    }
    if !initials.is_empty() {
        return initials;
    }
    match id.chars().find(|ch| ch.is_ascii_alphanumeric()) {
        Some(ch) => ch.to_ascii_uppercase().to_string(),
        None => "?".to_string(),
    }
}

/// The built-in template with `id`, if any.
pub fn template_by_id(id: &str) -> Option<&'static TemplateSpec> {
    BUILTIN_TEMPLATES.iter().find(|template| template.id == id)
}

/// The built-in template named `name`, if any: a trimmed,
/// case-insensitive exact match on [`TemplateSpec::name`] over
/// [`BUILTIN_TEMPLATES`] (see [`template_by_name_in`]). A blank
/// `name` (empty or all whitespace) yields `None`, as does a name
/// that matches no built-in — partial/substring matches (see
/// [`search_templates`]) and template ids (see [`template_by_id`])
/// do not count here.
pub fn template_by_name(name: &str) -> Option<&'static TemplateSpec> {
    template_by_name_in(BUILTIN_TEMPLATES, name)
}

/// The first template in `specs` whose [`TemplateSpec::name`] exactly
/// matches `name`, if any: `name` is trimmed and both sides are
/// Unicode-lowercased (via `str::to_lowercase`, as in
/// [`filter_templates`]) for the comparison, so internal spacing
/// must match exactly but letter case need not. A blank `name`
/// (empty or all whitespace after trimming) yields `None` without
/// considering any spec. Slice-parameterised counterpart of
/// [`template_by_name`]; `specs` order decides which spec wins if
/// several names match case-insensitively.
pub fn template_by_name_in<'a>(
    specs: &'a [TemplateSpec],
    name: &str,
) -> Option<&'a TemplateSpec> {
    let needle = name.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    specs.iter().find(|spec| spec.name.to_lowercase() == needle)
}

/// How many built-in templates the pill `category` selects, counted
/// from [`BUILTIN_TEMPLATES`] (`All` counts every template).
pub fn count_for(category: TemplateCategory) -> usize {
    BUILTIN_TEMPLATES
        .iter()
        .filter(|template| category.matches(template.category))
        .count()
}

/// Pill counts in display order: `(category, count)` for each of
/// [`TemplateCategory::ALL_PILLS`], counted from the data.
pub fn category_counts() -> [(TemplateCategory, usize); 5] {
    let mut counts = [(TemplateCategory::All, 0); 5];
    for (index, category) in TemplateCategory::ALL_PILLS.iter().enumerate() {
        counts[index] = (*category, count_for(*category));
    }
    counts
}

/// Templates from `templates` matching `query` and `category`,
/// in input order.
///
/// `query` is trimmed and Unicode-lowercased (via
/// `str::to_lowercase`), then matched as a single substring
/// (internal spaces are preserved, so `"youtube intro"` only
/// matches text containing that phrase) against each template's
/// name, description, id and category — both the pill label
/// ([`TemplateCategory::label`], so `"general"` matches every
/// General template) and the raw `source_category` — and against
/// each tag individually (also lowercased, so `"short"` matches
/// the `"shorts"` tag). A blank query (empty or all whitespace)
/// matches every template, subject to `category`. Matching is
/// case-insensitive for the full Unicode range, not just ASCII.
///
/// `category` restricts the result with
/// `TemplateCategory::matches` semantics: `None` and
/// `Some(TemplateCategory::All)` both match every category, and
/// any other value requires an exact category match.
///
/// The order of `templates` is preserved (stable input order —
/// deliberately no relevance ranking, so for
/// [`BUILTIN_TEMPLATES`] the result stays in web order).
pub fn filter_templates<'a>(
    templates: &'a [TemplateSpec],
    query: &str,
    category: Option<TemplateCategory>,
) -> Vec<&'a TemplateSpec> {
    let needle = query.trim().to_lowercase();
    templates
        .iter()
        .filter(|template| {
            let category_ok = match category {
                None => true,
                Some(filter) => filter.matches(template.category),
            };
            category_ok
                && (needle.is_empty()
                    || template.name.to_lowercase().contains(&needle)
                    || template.description.to_lowercase().contains(&needle)
                    || template.id.to_lowercase().contains(&needle)
                    || template.category.label().to_lowercase().contains(&needle)
                    || template.source_category.to_lowercase().contains(&needle)
                    || template
                        .tags
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(&needle)))
        })
        .collect()
}

/// Built-in templates matching `query`, with no category
/// restriction: convenience wrapper around
/// `filter_templates(BUILTIN_TEMPLATES, query, None)` (see
/// [`filter_templates`] for the matching rules). Results stay in
/// [`BUILTIN_TEMPLATES`] order.
pub fn search_templates(query: &str) -> Vec<&'static TemplateSpec> {
    filter_templates(BUILTIN_TEMPLATES, query, None)
}

/// Templates matching `filter`, in [`BUILTIN_TEMPLATES`] order.
/// Equivalent to `filter_templates(BUILTIN_TEMPLATES, "",
/// Some(filter))`.
pub fn filtered_templates(filter: TemplateCategory) -> Vec<&'static TemplateSpec> {
    filter_templates(BUILTIN_TEMPLATES, "", Some(filter))
}

/// Templates from `specs` in `category`, in input order.
///
/// This is the slice-parameterised counterpart of
/// [`filtered_templates`] (which is fixed to [`BUILTIN_TEMPLATES`]):
/// callers with their own `&[TemplateSpec]` need not go through the
/// query matcher to select one category. Matching uses
/// [`TemplateCategory::matches`] semantics, exactly as in
/// [`filter_templates`] and [`count_for`]: `TemplateCategory::All`
/// matches every template, and any other category requires an exact
/// match on `TemplateSpec::category` (the pill enum — not the raw
/// `source_category` string; use [`gallery_category_for_source`] to
/// map a source string to a pill first). Equivalent to
/// `filter_templates(specs, "", Some(category))`. The order of
/// `specs` is preserved.
pub fn templates_in_category<'a>(
    specs: &'a [TemplateSpec],
    category: TemplateCategory,
) -> Vec<&'a TemplateSpec> {
    specs
        .iter()
        .filter(|spec| category.matches(spec.category))
        .collect()
}

/// Per-category template counts for `specs`: `(category, count)` pairs
/// in pill order ([`TemplateCategory::CATEGORIES`]: TikTok,
/// Instagram, YouTube, General — i.e. [`TemplateCategory::ALL_PILLS`]
/// without the `All` filter), counted from `specs`.
///
/// This is the slice-parameterised counterpart of [`category_counts`]
/// (which is fixed to [`BUILTIN_TEMPLATES`] and always returns all
/// five pills, including `All` and zero counts). Here, deliberately:
///
/// * `All` is never listed — it is a filter value only, and no
///   built-in template is categorised `All`; and
/// * categories with a count of zero are omitted, so an empty slice
///   yields an empty vec and a TikTok-only slice yields just
///   `[(TikTok, n)]`.
///
/// Counts are exact category matches on `TemplateSpec::category`,
/// so for specs all in real categories (as every built-in is) the
/// counts sum to `specs.len()`. A custom spec categorised `All`
/// would be counted in no real category.
pub fn template_category_counts(specs: &[TemplateSpec]) -> Vec<(TemplateCategory, usize)> {
    TemplateCategory::CATEGORIES
        .iter()
        .filter_map(|category| {
            let count = specs
                .iter()
                .filter(|spec| spec.category == *category)
                .count();
            (count > 0).then_some((*category, count))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Template summaries and detail text
// ---------------------------------------------------------------------------

/// Owned, UI-facing summary of a [`TemplateSpec`]: the identity, duration,
/// gallery category and slot counts a list or detail pane needs, without
/// borrowing the spec's static data. Built by [`summary_for`] (or in bulk
/// with [`summaries_for`]).
///
/// `TemplateSpec` carries a single [`TemplateCategory`] (never
/// [`TemplateCategory::All`] for the built-ins), so the summary's category
/// is that one value rather than a list.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateSummary {
    /// Web template id, e.g. `"builtin-slideshow"`.
    pub id: String,
    /// Display name, e.g. `"Photo Slideshow"`.
    pub name: String,
    /// Timeline duration in seconds (`f64::from(spec.duration_secs)`).
    pub duration_sec: f64,
    /// Frame rate (`spec.fps`, the web `settings.frameRate`): 30.0 on
    /// all nine built-ins.
    pub fps: f64,
    /// Gallery pill category of the spec (its single `category` field).
    pub category: TemplateCategory,
    /// Media (non-copy) placeholder slots, from
    /// [`TemplateSpec::media_placeholder_count`]: 5 for the slideshow,
    /// 0 for every all-text built-in.
    pub media_placeholders: usize,
    /// Number of text/copy slots (`spec.text_slots.len()`): 1 for the
    /// slideshow (its caption), the full editable count for the
    /// all-text built-ins.
    pub text_slots: usize,
}

/// Summary of `spec`; see [`TemplateSummary`]. The media count comes from
/// [`TemplateSpec::media_placeholder_count`] and the text count is
/// `spec.text_slots.len()`, so `media_placeholders + text_slots` is the
/// spec's `placeholder_count` unless a custom spec's copy slots outnumber
/// its editable count (in which case the media count saturates at 0).
pub fn summary_for(spec: &TemplateSpec) -> TemplateSummary {
    TemplateSummary {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        duration_sec: f64::from(spec.duration_secs),
        fps: spec.fps,
        category: spec.category,
        media_placeholders: spec.media_placeholder_count(),
        text_slots: spec.text_slots.len(),
    }
}

/// Summaries for `templates`, in input order: `templates.iter().map(summary_for)`.
/// An empty slice yields an empty vec.
pub fn summaries_for(templates: &[TemplateSpec]) -> Vec<TemplateSummary> {
    templates.iter().map(summary_for).collect()
}

/// `m:ss` duration label (minutes unpadded, seconds zero-padded to two
/// digits): `0:00`, `0:30`, `1:00`, `1:05`, `10:00`. This is deliberately
/// not [`TemplateSpec::duration_label`] (`"30s"` / `"1m"`) nor
/// `crate::preview::format_timecode` (`"00:30.0"`); it is the detail-text
/// format documented on [`template_detail_text`].
fn format_duration_m_ss(duration_secs: u32) -> String {
    format!("{}:{:02}", duration_secs / 60, duration_secs % 60)
}

/// Human-readable multi-line detail text for `spec`, for a detail pane or
/// tooltip. The format is exact (lines joined by `\n`, no trailing
/// newline), with the duration in `m:ss` (see `format_duration_m_ss`),
/// the slot counts from [`summary_for`], and the description verbatim:
///
/// ```text
/// Photo Slideshow
/// Duration: 0:30
/// Media placeholders: 5
/// Text slots: 1
/// Description: 30-second slideshow with 5 image slots
/// ```
///
/// The count labels are kept verbatim for every count, including 1
/// (`"Text slots: 1"`).
pub fn template_detail_text(spec: &TemplateSpec) -> String {
    let summary = summary_for(spec);
    format!(
        "{}\nDuration: {}\nMedia placeholders: {}\nText slots: {}\nDescription: {}",
        summary.name,
        format_duration_m_ss(spec.duration_secs),
        summary.media_placeholders,
        summary.text_slots,
        spec.description
    )
}

/// One-line appearance summary of `spec` for a card, list row or
/// tooltip, in the exact format `"{W}x{H} · {duration label} · {n}
/// clips"` (the separator is space, `·`, space), e.g.
/// `"1920x1080 · 10s · 1 clip"` for `builtin-youtube-intro` and
/// `"1920x1080 · 30s · 6 clips"` for the slideshow.
///
/// The width/height come from [`TemplateSpec::dimensions`], the
/// duration label from [`template_total_duration_label`] (a seconds
/// label such as `"30s"` / `"60s"`, not [`TemplateSpec::duration_label`]'s
/// `"1m"` form), and the count from [`template_clip_count`] (media
/// placeholder slots plus non-blank text slots). The noun is the
/// singular `"clip"` only for a count of exactly 1 (`"1 clip"`);
/// every other count, including 0, takes the plural `"clips"`.
pub fn template_appearance_summary(spec: &TemplateSpec) -> String {
    let (width, height) = spec.dimensions();
    let clip_count = template_clip_count(spec);
    let clip_word = if clip_count == 1 { "clip" } else { "clips" };
    format!(
        "{width}x{height} · {} · {clip_count} {clip_word}",
        template_total_duration_label(spec)
    )
}

/// Built-in templates whose media-placeholder count
/// ([`TemplateSpec::media_placeholder_count`]) is at least `min_media`,
/// in [`BUILTIN_TEMPLATES`] order. `templates_matching_media_count(0)`
/// matches every built-in; `1` matches only the slideshow (the sole
/// built-in with media slots, 5 of them).
pub fn templates_matching_media_count(min_media: usize) -> Vec<&'static TemplateSpec> {
    BUILTIN_TEMPLATES
        .iter()
        .filter(|template| template.media_placeholder_count() >= min_media)
        .collect()
}

// ---------------------------------------------------------------------------
// Applying a template (content instantiation)
// ---------------------------------------------------------------------------

/// Placeholder label for the `index`-th (0-based) placeholder of
/// `spec`: the template description plus a 1-based placeholder number,
/// e.g. `"30-second slideshow with 5 image slots (placeholder 1)"`.
/// A spec with an empty description falls back to its name.
fn placeholder_name(spec: &TemplateSpec, index: usize) -> String {
    let base = if spec.description.trim().is_empty() {
        spec.name
    } else {
        spec.description
    };
    format!("{base} (placeholder {})", index + 1)
}

/// Identity transform for a placeholder clip (centred, unscaled,
/// fully opaque), mirroring the app shell's default clip transform.
#[allow(dead_code)]
fn placeholder_transform() -> model::Transform {
    transform_at(model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 })
}

/// Identity transform at `position` (unscaled, fully opaque), the
/// web templates' `DEFAULT_TRANSFORM` with the slot clip's position.
fn transform_at(position: model::Point) -> model::Transform {
    model::Transform {
        position,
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
    }
}

/// Font size for a template text slot, mirroring the web legacy
/// `materializeTemplateText` rule (`template-project-content.ts`):
/// a label mentioning a title gets 32, every other label 48.
fn template_text_font_size(label: &str) -> f64 {
    if label.to_ascii_lowercase().contains("title") {
        32.0
    } else {
        48.0
    }
}

/// A slot's fade spec when the appliers carry it: present and
/// [`TemplateFadeSpec::is_valid`] (both durations finite and
/// `>= 0.0`). An absent or invalid spec drops to `None` — the
/// pre-fade-carry behaviour, byte-identical on the applied clip.
fn carried_template_fade(fade: Option<TemplateFadeSpec>) -> Option<TemplateFadeSpec> {
    fade.filter(|spec| spec.is_valid())
}

/// The web `materializeTemplateText` fade animation for a text
/// slot's fade spec, in the shape `model::TextClip.animation`
/// stores verbatim (`Option<Value>`): `{preset: "fade",
/// params: {easing: "ease-out"}, inDuration, outDuration}`
/// (`template-project-content.ts:170-175`; the `TextAnimation`
/// shape at `text/types.ts:188-200,205`, `easing` param at `:276`).
/// `None` (absent/invalid fade) maps to `animation: None`.
fn template_text_fade_animation(fade: Option<TemplateFadeSpec>) -> Option<serde_json::Value> {
    carried_template_fade(fade).map(|fade| {
        serde_json::json!({
            "preset": "fade",
            "params": { "easing": "ease-out" },
            "inDuration": fade.fade_in,
            "outDuration": fade.fade_out,
        })
    })
}

/// The typed timeline fade for a media placeholder clip's fade
/// spec: `model::ClipFade { fade_in, fade_out }` (the web
/// `Clip.fade`, `types/timeline.ts`), no `origin`. `None`
/// (absent/invalid fade — every built-in) maps to `fade: None`.
fn template_clip_fade(fade: Option<TemplateFadeSpec>) -> Option<model::ClipFade> {
    carried_template_fade(fade).map(|fade| model::ClipFade {
        fade_in: fade.fade_in,
        fade_out: fade.fade_out,
        origin: None,
        extra: BTreeMap::new(),
    })
}

/// Real [`model::TextClip`] entries for `spec`'s copy slots, anchored
/// to `track_id` (the first video track — the track this application
/// owns; the web's separate per-slot text tracks are not recreated).
/// Slot timing/position/copy are used verbatim (slots are authored
/// for the template's own duration), blank-copy slots are skipped,
/// and ids are `"{spec.id}-text-{placeholder_id}"` so a re-application
/// replaces exactly these clips. Style/transform/metadata mirror the
/// web `materializeTemplateText` defaults (Inter, weight 600, white,
/// centred, `wrapWidthRatio` 0.84), including its default fade
/// *animation* when the slot carries a fade spec (every built-in
/// does; see [`template_text_fade_animation`]).
fn template_text_clips(spec: &TemplateSpec, track_id: &str) -> Vec<model::TextClip> {
    spec.text_slots
        .iter()
        .filter(|slot| !slot.default_text.trim().is_empty())
        .map(|slot| model::TextClip {
            id: format!("{}-text-{}", spec.id, slot.placeholder_id),
            track_id: track_id.to_string(),
            start_time: slot.start_time,
            duration: slot.duration,
            text: slot.default_text.to_string(),
            style: model::TextStyle {
                font_family: "Inter".to_string(),
                font_size: template_text_font_size(slot.label),
                font_weight: serde_json::json!(600),
                font_style: "normal".to_string(),
                color: "#ffffff".to_string(),
                background_color: None,
                stroke_color: None,
                stroke_width: None,
                shadow_color: None,
                shadow_blur: None,
                shadow_offset_x: None,
                shadow_offset_y: None,
                text_align: "center".to_string(),
                vertical_align: "middle".to_string(),
                line_height: 1.2,
                letter_spacing: 0.0,
                text_decoration: None,
                fill: None,
                strokes: None,
                background_box: None,
                shader: None,
                extra: BTreeMap::new(),
            },
            transform: transform_at(slot.position.clone()),
            // Web `materializeTemplateText` fade animation when the
            // slot carries a fade spec; absent fade stays `None`.
            animation: template_text_fade_animation(slot.fade),
            keyframes: Vec::new(),
            effects: None,
            blend_mode: None,
            blend_opacity: None,
            emphasis_animation: None,
            behind_subject: None,
            metadata: Some(serde_json::json!({ "wrapWidthRatio": 0.84 })),
            text3d: None,
            scroll: None,
            runs: None,
            extra: BTreeMap::new(),
        })
        .collect()
}

/// Apply `spec` to `base_project_file` and return the resulting
/// project file. It performs no I/O, reads no clock and generates no
/// random ids, so the result is a pure, deterministic function of its
/// inputs (in particular, applying the same template twice is
/// idempotent).
///
/// What it does:
///
/// * sets `project.settings.width`/`height` from the template aspect
///   (see [`TemplateSpec::dimensions`]) and `settings.frame_rate`
///   from [`TemplateSpec::fps`] when that is finite and positive
///   (all nine built-ins: 30.0, the web `settings.frameRate` — the
///   welcome presets' 30 fps is no longer relied on); a non-finite or
///   non-positive `fps` preserves the base frame rate. The sample
///   rate, channels and every other setting are preserved from the
///   base. [`model::ProjectSettings`] has no background field and the spec's
///   `from_color`/`to_color` are thumbnail gradient stops (web
///   template settings carry no colour palette), so no background
///   colour is applied — `timeline.layout_background_color` is
///   preserved untouched like everything else not listed here;
/// * sets `project.timeline.duration` to `spec.duration_secs`;
/// * replaces the clips on the first video track (creating one,
///   `"Video 1"`, when the base has none) with
///   [`TemplateSpec::media_placeholder_count`] placeholder clips that
///   tile the timeline back to back from 0, each
///   `spec.duration_secs / media_placeholder_count` long (none when
///   the count is 0 — e.g. the all-text built-ins). Each media clip is
///   labelled from the template description (see `placeholder_name`)
///   and references a new placeholder media item of the same name in
///   the media library (`isPlaceholder = true`, sized to the template
///   dimensions, frame rate as above); the item's media type is the
///   slot's [`TemplateMediaKind`] (the slideshow's photo slots yield
///   `MediaType::Image` items — still carried on the first video
///   track, whose collapse is unchanged — while legacy derived slots
///   with no explicit kind stay `MediaType::Video`); media items from
///   an earlier application of the same template are replaced rather
///   than duplicated;
/// * replaces this template's own entries in `project.text_clips`
///   (creating the array when absent) with real
///   [`model::TextClip`]s built from `spec.text_slots` (see
///   `template_text_clips`): the web copy, timing, positions and
///   fade animation (when the slot carries a fade spec).
///   A spec with no (non-blank) copy slots leaves `text_clips`
///   completely untouched, and text clips from other sources —
///   including an earlier, different template — are preserved.
///
/// Everything else — project identity and timestamps, the media
/// library's other items, other tracks (and any later video tracks),
/// subtitles, markers and unknown/extra fields — is preserved
/// verbatim from the base, as are per-sequence settings/timelines.
/// Still not instantiated: the web timeline's separate text tracks
/// and legacy timeline text clips, media-slot *content* (media slots
/// remain placeholders for the app shell to fill), effects,
/// transitions and any animations other than the carried fades
/// (text clips' fade animation and media placeholders' typed
/// `fade`, both only when the slot authors a fade spec — see
/// [`TemplateFadeSpec`]), and web `projectContent`.
pub fn apply_template(
    spec: &TemplateSpec,
    mut base_project_file: model::ProjectFile,
) -> model::ProjectFile {
    let (width, height) = spec.dimensions();
    base_project_file.project.settings.width = width;
    base_project_file.project.settings.height = height;
    // Template fps wins when usable (web settings.frameRate); a
    // non-finite/non-positive fps on a custom spec preserves the base.
    let frame_rate = if spec.fps.is_finite() && spec.fps > 0.0 {
        spec.fps
    } else {
        base_project_file.project.settings.frame_rate
    };
    base_project_file.project.settings.frame_rate = frame_rate;
    let sample_rate = base_project_file.project.settings.sample_rate;
    let channels = base_project_file.project.settings.channels;

    let total_duration = f64::from(spec.duration_secs);
    base_project_file.project.timeline.duration = total_duration;
    // Media slots tile the timeline; copy slots are timed by their
    // own authored slots instead (see `template_text_clips`).
    let media_count = spec.media_placeholder_count();
    let clip_duration = if media_count > 0 {
        total_duration / (media_count as f64)
    } else {
        0.0
    };

    // The first video track carries the media placeholders (and
    // anchors the text clips); create an empty one when the base
    // project has none.
    let video_index = match base_project_file
        .project
        .timeline
        .tracks
        .iter()
        .position(|track| track.track_type == model::TrackType::Video)
    {
        Some(index) => index,
        None => {
            base_project_file.project.timeline.tracks.push(model::Track {
                id: "track-video-1".to_string(),
                track_type: model::TrackType::Video,
                mode: Some("standard".to_string()),
                role: None,
                name: "Video 1".to_string(),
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
            });
            base_project_file.project.timeline.tracks.len() - 1
        }
    };
    let track_id = base_project_file.project.timeline.tracks[video_index].id.clone();

    let mut clips = Vec::with_capacity(media_count);
    let mut media_items = Vec::with_capacity(media_count);
    for index in 0..media_count {
        let number = index + 1;
        let name = placeholder_name(spec, index);
        let media_id = format!("{}-placeholder-media-{number}", spec.id);
        // Slot kind preserved on the derived item (slideshow photos
        // stay Image); legacy derived slots fall back to Video.
        let media_kind = spec.media_kind_for(index);
        let start_time = clip_duration * (index as f64);
        clips.push(model::Clip {
            id: format!("{}-placeholder-{number}", spec.id),
            media_id: media_id.clone(),
            track_id: track_id.clone(),
            start_time,
            duration: clip_duration,
            in_point: 0.0,
            out_point: clip_duration,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: placeholder_transform(),
            blend_mode: None,
            blend_opacity: None,
            color_grading: None,
            volume: 1.0,
            surround_pan: None,
            channel_map: None,
            // Typed `Clip.fade` when this media slot authors a
            // fade spec; absent (every built-in) stays `None`.
            fade: template_clip_fade(spec.media_fade_for(index)),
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
            label: Some(name.clone()),
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::new(),
        });
        media_items.push(model::MediaItem {
            id: media_id,
            name,
            media_type: media_kind.media_type(),
            file_handle: None,
            blob: None,
            metadata: model::MediaMetadata {
                duration: clip_duration,
                width,
                height,
                frame_rate,
                sample_rate,
                channels,
                ..Default::default()
            },
            thumbnail_url: None,
            waveform_data: None,
            channel_preset: None,
            channel_layout: None,
            filmstrip_thumbnails: None,
            is_placeholder: Some(true),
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
            description: if spec.description.trim().is_empty() {
                None
            } else {
                Some(spec.description.to_string())
            },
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
        });
    }

    // Replace (never duplicate) this template's placeholder media
    // items from an earlier application; keep everything else.
    base_project_file
        .project
        .media_library
        .items
        .retain(|item| !media_items.iter().any(|media| media.id == item.id));
    base_project_file.project.media_library.items.extend(media_items);

    // Real text clips for the copy slots, replacing this template's
    // own earlier text clips (by deterministic id) and preserving
    // every other entry. A spec with no non-blank copy slot leaves
    // `project.text_clips` completely untouched.
    let text_clips = template_text_clips(spec, &track_id);
    if !text_clips.is_empty() {
        let mut existing = base_project_file.project.text_clips.take().unwrap_or_default();
        existing.retain(|clip| !text_clips.iter().any(|text| text.id == clip.id));
        existing.extend(text_clips);
        base_project_file.project.text_clips = Some(existing);
    }

    base_project_file.project.timeline.tracks[video_index].clips = clips;
    base_project_file
}

// ---------------------------------------------------------------------------
// Appending a template to an existing project (pure, append-only)
// ---------------------------------------------------------------------------

/// Number of clips `template` would add via
/// [`apply_template_to_project`]: its media placeholder slots
/// ([`TemplateSpec::media_placeholder_count`]: one timeline
/// [`model::Clip`] each) plus its non-blank text/copy slots (one
/// [`model::TextClip`] each; blank slots are skipped, exactly as in
/// `template_text_clips`).
///
/// For the nine built-ins this is the `placeholder_count` (slideshow:
/// 5 media + 1 caption = 6; every all-text builtin: its text-slot
/// count). A template with a count of 0 is "empty" and
/// [`apply_template_to_project`] rejects it.
pub fn template_clip_count(template: &Template) -> usize {
    let non_blank_text = template
        .text_slots
        .iter()
        .filter(|slot| !slot.default_text.trim().is_empty())
        .count();
    template
        .media_placeholder_count()
        .saturating_add(non_blank_text)
}

/// Remint one appended id from its deterministic base id.
///
/// Integrator note: `crate::project_io::fresh_id` is a private `fn`
/// (not `pub(crate)`), so it cannot be reused here. This local scheme
/// is deterministic and pure (no clock, no randomness — like the rest
/// of this module): the candidate is always `"{base}-template"` (so it
/// differs from the template's original base id even in an empty
/// project), escalating to `"{base}-template-2"`, `"-3"`, ... while
/// the candidate is already taken. The chosen id is inserted into
/// `used`, so ids minted within one batch are unique too. If
/// `fresh_id` ever becomes `pub(crate)`, swapping this helper's body
/// for it is the only change needed.
fn remint_template_id(base: &str, used: &mut BTreeSet<String>) -> String {
    let first = format!("{base}-template");
    if used.insert(first.clone()) {
        return first;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}-template-{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Every id already present in `project`: track and timeline-clip ids
/// of the main timeline and of every sequence timeline, text-clip ids,
/// and media-library item ids. Appended ids are reminted against this
/// set (see `remint_template_id`).
fn project_id_set(project: &model::Project) -> BTreeSet<String> {
    fn collect_timeline(timeline: &model::Timeline, used: &mut BTreeSet<String>) {
        for track in &timeline.tracks {
            used.insert(track.id.clone());
            for clip in &track.clips {
                used.insert(clip.id.clone());
            }
        }
    }
    let mut used = BTreeSet::new();
    collect_timeline(&project.timeline, &mut used);
    if let Some(sequences) = &project.sequences {
        for sequence in sequences {
            collect_timeline(&sequence.timeline, &mut used);
        }
    }
    if let Some(text_clips) = &project.text_clips {
        for clip in text_clips {
            used.insert(clip.id.clone());
        }
    }
    for item in &project.media_library.items {
        used.insert(item.id.clone());
    }
    used
}

/// `base` if no existing track in `project` is named exactly `base`
/// (case-sensitive), else `"{base} (2)"`, `"{base} (3)"`, ... — the
/// first suffixed variant not already taken.
fn unique_template_track_name(base: &str, project: &model::Project) -> String {
    let name_taken = |candidate: &str| {
        project
            .timeline
            .tracks
            .iter()
            .any(|track| track.name == candidate)
    };
    if !name_taken(base) {
        return base.to_string();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base} ({suffix})");
        if !name_taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Append `template`'s clips to `project` in place and return how many
/// clips were added. Pure and deterministic (no I/O, no clock, no
/// random ids — see the integrator note on `remint_template_id`).
///
/// Unlike the replace-style [`apply_template`] (whole
/// [`model::ProjectFile`], first video track replaced, settings and
/// duration overwritten, idempotent), this variant is append-only:
///
/// * **Empty templates are rejected**: when
///   [`template_clip_count`] is 0 (no media placeholders and no
///   non-blank text slots) this returns `Err` before touching
///   `project`, so a failed call never mutates anything.
/// * **Exactly one new video track** is appended to
///   `project.timeline.tracks` on success — named after the template
///   (see the mapping table), with `" (2)"`, `" (3)"`, ... suffixed
///   while that exact name is already taken by an existing track. It
///   holds the template's media placeholder clips; for an all-text
///   template it holds no timeline clips and instead anchors the
///   text clips (their `track_id` is this track's id).
/// * Placeholder [`model::MediaItem`]s for the media clips are
///   appended to `project.media_library.items`, and the text clips to
///   `project.text_clips` (created when absent; left untouched when
///   the template has no non-blank copy slots).
/// * Everything already in `project` is preserved: existing tracks,
///   clips, media items, text clips and `project.settings`
///   (width/height are *not* overwritten). The only other change is
///   `project.timeline.duration`, raised to
///   `max(existing, template.duration_secs)` so the appended clips
///   are covered.
/// * **Every appended id is reminted** (track, timeline clips, media
///   items and text clips) against all ids already in `project`, so
///   applying the same template twice appends a second,
///   `(2)`-suffixed track whose ids carry the next suffix
///   (`-template-2`, ...) — appends are deliberately *not*
///   idempotent.
/// * On success returns `Ok(n)` where `n` is the number of clips
///   added — timeline placeholder clips plus text clips, i.e.
///   exactly [`template_clip_count`] (the appended-track count is
///   always 1).
///
/// # Field mapping
///
/// [`TemplateSpec`] stores no [`model::Track`]/[`model::Clip`] values,
/// so its DTO fields map onto the appended model values as follows
/// (mirroring `apply_template`'s instantiation, minus its replacing
/// and settings/duration overwriting):
///
/// | `TemplateSpec` field | Appended model destination |
/// |---|---|
/// | `id` | Base of every reminted id: track `{id}-track-video-1`, media item `{id}-placeholder-media-{n}`, timeline clip `{id}-placeholder-{n}`, text clip via `template_text_clips` (`{id}-text-{placeholder_id}`); each then passed through the `-template` reminting. |
/// | `name` | New track's base name (suffixed `" (2)"`, ... on collision); falls back to `id`, then `"Template"`, when blank. |
/// | `media_slots` (explicit, else `placeholder_count` + `text_slots.len()` via [`TemplateSpec::media_placeholder_count`]) | Number of timeline placeholder clips (and matching media items), tiling `[0, duration_secs)` back to back like `apply_template`; each item's `media_type` is the slot's [`TemplateMediaKind`] (`Image` for the slideshow's photos), and each clip's typed `fade` is the slot's `fade` spec (absent/invalid stays `None`). |
/// | `duration_secs` | Tiling span above, and `timeline.duration = max(existing, duration_secs)`. |
/// | `description` | Placeholder clip `label` / media item `name` (via `placeholder_name`) and media item `description` (`None` when blank). |
/// | `text_slots[].default_text` / `start_time` / `duration` / `position` / `placeholder_id` / `label` / `fade` | [`model::TextClip`] `text` / `start_time` / `duration` / `transform.position` / id base / font-size rule / fade `animation` (web `materializeTemplateText` shape; absent/invalid fade stays `None`), via `template_text_clips`; `track_id` is the new track's reminted id. |
/// | `dimensions()` (aspect) + target `project.settings` | Placeholder media item `metadata`: width/height from the template, frame/sample rate and channels preserved from the target project (the append path deliberately does not overwrite project settings, so `fps` is not applied here — unlike [`apply_template`]). |
/// | `category`, `source_category`, `tags`, `from_color`, `to_color`, `initials`, `fps` | Not applied: gallery/thumbnail metadata only (no model destination; `fps` see above). |
pub fn apply_template_to_project(
    template: &Template,
    project: &mut model::Project,
) -> Result<usize, String> {
    let media_count = template.media_placeholder_count();
    if template_clip_count(template) == 0 {
        return Err(format!(
            "cannot apply empty template '{}': no media placeholders and no non-blank text slots",
            template.id
        ));
    }

    // Build everything before mutating `project` (the empty check
    // above is the only failure path, so a failed call is atomic).
    let mut used_ids = project_id_set(project);
    let track_id = remint_template_id(
        &format!("{}-track-video-1", template.id),
        &mut used_ids,
    );
    let track_name_base = {
        let name = template.name.trim();
        if !name.is_empty() {
            name.to_string()
        } else if !template.id.trim().is_empty() {
            template.id.trim().to_string()
        } else {
            "Template".to_string()
        }
    };
    let track_name = unique_template_track_name(&track_name_base, project);

    let (width, height) = template.dimensions();
    let frame_rate = project.settings.frame_rate;
    let sample_rate = project.settings.sample_rate;
    let channels = project.settings.channels;
    let total_duration = f64::from(template.duration_secs);
    let clip_duration = if media_count > 0 {
        total_duration / (media_count as f64)
    } else {
        0.0
    };

    let mut clips = Vec::with_capacity(media_count);
    let mut media_items = Vec::with_capacity(media_count);
    for index in 0..media_count {
        let number = index + 1;
        let name = placeholder_name(template, index);
        let media_id = remint_template_id(
            &format!("{}-placeholder-media-{number}", template.id),
            &mut used_ids,
        );
        let clip_id = remint_template_id(
            &format!("{}-placeholder-{number}", template.id),
            &mut used_ids,
        );
        // Slot kind preserved on the derived item (see `apply_template`).
        let media_kind = template.media_kind_for(index);
        let start_time = clip_duration * (index as f64);
        clips.push(model::Clip {
            id: clip_id,
            media_id: media_id.clone(),
            track_id: track_id.clone(),
            start_time,
            duration: clip_duration,
            in_point: 0.0,
            out_point: clip_duration,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: placeholder_transform(),
            blend_mode: None,
            blend_opacity: None,
            color_grading: None,
            volume: 1.0,
            surround_pan: None,
            channel_map: None,
            // Typed `Clip.fade` when this media slot authors a
            // fade spec; absent (every built-in) stays `None`.
            fade: template_clip_fade(template.media_fade_for(index)),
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
            label: Some(name.clone()),
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::new(),
        });
        media_items.push(model::MediaItem {
            id: media_id,
            name,
            media_type: media_kind.media_type(),
            file_handle: None,
            blob: None,
            metadata: model::MediaMetadata {
                duration: clip_duration,
                width,
                height,
                frame_rate,
                sample_rate,
                channels,
                ..Default::default()
            },
            thumbnail_url: None,
            waveform_data: None,
            channel_preset: None,
            channel_layout: None,
            filmstrip_thumbnails: None,
            is_placeholder: Some(true),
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
            description: if template.description.trim().is_empty() {
                None
            } else {
                Some(template.description.to_string())
            },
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
        });
    }

    // Text clips anchored to the new track, with ids reminted from
    // `template_text_clips`' deterministic bases.
    let mut new_text_clips = template_text_clips(template, &track_id);
    for text_clip in &mut new_text_clips {
        let base_id = text_clip.id.clone();
        text_clip.id = remint_template_id(&base_id, &mut used_ids);
    }

    let added = clips.len() + new_text_clips.len();
    let new_track = model::Track {
        id: track_id,
        track_type: model::TrackType::Video,
        mode: Some("standard".to_string()),
        role: None,
        name: track_name,
        clips,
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
    };

    project.media_library.items.extend(media_items);
    project.timeline.tracks.push(new_track);
    if !new_text_clips.is_empty() {
        let mut existing = project.text_clips.take().unwrap_or_default();
        existing.extend(new_text_clips);
        project.text_clips = Some(existing);
    }
    project.timeline.duration = project.timeline.duration.max(total_duration);
    Ok(added)
}

// ---------------------------------------------------------------------------
// Gallery state and action
// ---------------------------------------------------------------------------

/// What the gallery asks the app to do, returned by
/// [`show_templates_gallery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TemplatesAction {
    /// A template card (thumbnail, name, or its Use button) was
    /// clicked: apply the built-in template with this id.
    UseTemplate(&'static str),
    /// Nothing was chosen this frame.
    #[default]
    None,
}

impl TemplatesAction {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// The chosen template id, when a card was clicked.
    pub fn template_id(&self) -> Option<&'static str> {
        match self {
            Self::UseTemplate(id) => Some(id),
            Self::None => None,
        }
    }
}

/// Gallery UI state: just the active category pill.
///
/// There is deliberately no search-query field here: a `String`
/// query would drop the `Copy` derive, which existing callers
/// rely on when copying the state in and out of layout closures.
/// Search state is a caller-owned `String` passed to
/// [`show_templates_gallery_with_search`] instead — or bundled
/// with this state in a [`TemplatesGalleryState`] for
/// [`show_templates_gallery_stateful`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemplatesState {
    /// Active pill filter; [`TemplateCategory::All`] shows everything.
    pub filter: TemplateCategory,
}

impl TemplatesState {
    /// Gallery showing every template.
    pub fn new() -> Self {
        Self {
            filter: TemplateCategory::All,
        }
    }

    /// Gallery starting on a specific pill.
    pub fn with_filter(filter: TemplateCategory) -> Self {
        Self { filter }
    }

    /// Select a pill (used by the pill row in [`show_templates_gallery`]).
    pub fn select(&mut self, filter: TemplateCategory) {
        self.filter = filter;
    }

    /// How many templates the active pill selects (from the data,
    /// ignoring any search query — this state holds none; see the
    /// struct docs).
    pub fn filtered_count(&self) -> usize {
        count_for(self.filter)
    }

    /// Render the gallery into `ui`; method form of
    /// [`show_templates_gallery`].
    pub fn show_gallery(&mut self, ui: &mut Ui) -> TemplatesAction {
        show_templates_gallery(ui, self)
    }

    /// Render the gallery with a search box into `ui`; method form
    /// of [`show_templates_gallery_with_search`].
    pub fn show_gallery_with_search(
        &mut self,
        ui: &mut Ui,
        search_query: &mut String,
    ) -> TemplatesAction {
        show_templates_gallery_with_search(ui, self, search_query)
    }

    /// Render the gallery filtered by `search_query` into `ui`,
    /// optionally hiding the gallery's internal search row; method
    /// form of [`show_templates_gallery_with_search_visibility`]
    /// (T3003: `hide_internal_search_row: true` for hosts like the
    /// welcome screen that paint their own field for the same
    /// query string).
    pub fn show_gallery_with_search_visibility(
        &mut self,
        ui: &mut Ui,
        search_query: &mut String,
        hide_internal_search_row: bool,
    ) -> TemplatesAction {
        show_templates_gallery_with_search_visibility(
            ui,
            self,
            search_query,
            hide_internal_search_row,
        )
    }
}

impl Default for TemplatesState {
    fn default() -> Self {
        Self::new()
    }
}

/// App-held templates gallery state bundling the pill filter with
/// the search query: [`TemplatesState`] plus the caller-owned
/// `String` that [`show_templates_gallery_with_search`] takes
/// separately.
///
/// [`TemplatesState`] deliberately stays `Copy` (see its docs), so
/// the query does not live there; this wrapper is the single held
/// value for apps that want both together, passed to
/// [`show_templates_gallery_stateful`]. It is not `Copy` (the
/// `String` cannot be), so take it out with `std::mem::take` (its
/// [`Default`] is the empty query on the `All` pill) when a layout
/// closure also needs other `&mut` state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TemplatesGalleryState {
    /// Pill filter state (see [`TemplatesState`]).
    pub state: TemplatesState,
    /// Search-box text, matched by [`filter_templates`] (blank
    /// matches everything under the active pill).
    pub query: String,
}

impl TemplatesGalleryState {
    /// Gallery showing every template with an empty search query.
    pub fn new() -> Self {
        Self {
            state: TemplatesState::new(),
            query: String::new(),
        }
    }
}

impl Default for TemplatesGalleryState {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Diagonal gradient painting
// ---------------------------------------------------------------------------

/// Interpolate between gradient stops at `t` (clamped to `0..=1`).
pub fn gradient_color_at(from_color: [u8; 3], to_color: [u8; 3], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let blend = |from: u8, to: u8| -> u8 {
        let value = f32::from(from) + (f32::from(to) - f32::from(from)) * t;
        value.round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        blend(from_color[0], to_color[0]),
        blend(from_color[1], to_color[1]),
        blend(from_color[2], to_color[2]),
    )
}

/// Clip a convex polygon to the half-plane
/// `(p.x - origin.x) + (p.y - origin.y) <= limit` (or `>= limit` when
/// `keep_below` is false) — one Sutherland–Hodgman pass perpendicular to
/// the thumbnail's top-left -> bottom-right diagonal.
fn clip_diagonal(polygon: Vec<Pos2>, origin: Pos2, limit: f32, keep_below: bool) -> Vec<Pos2> {
    if polygon.is_empty() {
        return polygon;
    }
    let value = |p: Pos2| (p.x - origin.x) + (p.y - origin.y);
    let inside = |p: Pos2| {
        if keep_below {
            value(p) <= limit
        } else {
            value(p) >= limit
        }
    };
    let intersect = |a: Pos2, b: Pos2| -> Pos2 {
        let (va, vb) = (value(a), value(b));
        let denom = vb - va;
        if denom == 0.0 {
            return b;
        }
        let t = ((limit - va) / denom).clamp(0.0, 1.0);
        Pos2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
    };

    let mut clipped = Vec::with_capacity(polygon.len() + 1);
    let mut previous = polygon[polygon.len() - 1];
    let mut previous_inside = inside(previous);
    for current in polygon {
        let current_inside = inside(current);
        if current_inside {
            if !previous_inside {
                clipped.push(intersect(previous, current));
            }
            clipped.push(current);
        } else if previous_inside {
            clipped.push(intersect(previous, current));
        }
        previous = current;
        previous_inside = current_inside;
    }
    clipped
}

/// Aspect ratio (width / height) a template thumbnail falls back
/// to when the template dimensions are degenerate (see
/// [`template_thumb_aspect_rect`]): the gallery slot's own 16:9,
/// i.e. the pre-T2958 always-wide thumbnail shape.
pub const TEMPLATE_THUMB_FALLBACK_ASPECT: f32 = 16.0 / 9.0;

/// The rect a template thumbnail paints for a
/// `template_width` x `template_height` template inside `slot`
/// (T2958, T2903 audit S3): the largest rect with the template's
/// own proportions that fits `slot`, centred in it. Pure geometry
/// (no layout reads), so the fit is unit-testable without a
/// render. Mirrors `welcome::preset_card_aspect_rect` (the welcome
/// preset cards' shape fit) with one deliberate difference:
/// degenerate template dimensions (zero or negative in either
/// axis) fall back to 16:9 ([`TEMPLATE_THUMB_FALLBACK_ASPECT`])
/// instead of collapsing to nothing, so a custom spec with broken
/// dimensions still paints a recognisable wide thumb. A
/// degenerate slot (non-positive or non-finite width/height)
/// instead yields a zero-size rect at the slot centre — painting
/// it draws nothing, never a panic, like
/// [`paint_diagonal_gradient`]'s own degenerate-rect guard.
pub fn template_thumb_aspect_rect(
    template_width: i64,
    template_height: i64,
    slot: Rect,
) -> Rect {
    if !slot.width().is_finite()
        || !slot.height().is_finite()
        || slot.width() <= 0.0
        || slot.height() <= 0.0
    {
        return Rect::from_center_size(slot.center(), Vec2::ZERO);
    }
    let ratio = if template_width > 0 && template_height > 0 {
        template_width as f32 / template_height as f32
    } else {
        TEMPLATE_THUMB_FALLBACK_ASPECT
    };
    let size = if slot.width() / slot.height() > ratio {
        Vec2::new(slot.height() * ratio, slot.height())
    } else {
        Vec2::new(slot.width(), slot.width() / ratio)
    };
    Rect::from_center_size(slot.center(), size)
}

/// [`template_thumb_aspect_rect`] for a template spec: the spec's
/// own [`TemplateSpec::dimensions`] fitted into `slot`.
pub fn template_thumb_rect(spec: &TemplateSpec, slot: Rect) -> Rect {
    let (width, height) = spec.dimensions();
    template_thumb_aspect_rect(width, height, slot)
}

/// Paint `spec`'s diagonal gradient thumbnail inside `slot`: the
/// gradient bands (see [`paint_diagonal_gradient`]) fill
/// [`template_thumb_rect`], the largest rect with the template's
/// aspect that fits the slot, centred in it (T2958). The slot
/// itself is not painted — for a vertical template the pillarbox
/// margins at the slot's sides stay transparent. Returns the
/// painted rect so callers can centre overlay text (the gallery
/// card's initials) on the gradient rather than the slot.
pub fn paint_template_thumbnail(painter: &Painter, spec: &TemplateSpec, slot: Rect) -> Rect {
    let rect = template_thumb_rect(spec, slot);
    paint_diagonal_gradient(painter, rect, spec.from_color, spec.to_color);
    rect
}

/// Maximum width (points) of the preview modal's thumbnail slot
/// (T3001): the modal paints the spec's thumbnail (see
/// [`paint_template_thumbnail`]) into this box in its header area,
/// the same 16:9 box the T2958 gallery smoke paints into.
pub const TEMPLATE_PREVIEW_THUMB_WIDTH: f32 = 320.0;

/// Maximum height (points) of the preview modal's thumbnail slot
/// (T3001): [`TEMPLATE_PREVIEW_THUMB_WIDTH`] at the slot's own 16:9
/// (320x180).
pub const TEMPLATE_PREVIEW_THUMB_HEIGHT: f32 = 180.0;

/// Size of the preview modal's thumbnail slot for a given available
/// width (T3001): [`TEMPLATE_PREVIEW_THUMB_WIDTH`] x
/// [`TEMPLATE_PREVIEW_THUMB_HEIGHT`] (the 16:9 box the gallery thumb
/// slot uses), shrunk proportionally when the modal is narrower
/// than the box so the slot never overflows the window. Pure
/// arithmetic (no layout reads), like [`template_thumb_aspect_rect`],
/// so the sizing is unit-testable without a render; the painted
/// rect inside the slot is aspect-true via [`template_thumb_rect`]
/// regardless of the slot size. A non-positive `available_width`
/// yields a zero size (painting it draws nothing); a non-finite one
/// falls back to the full 320x180 box.
pub fn template_preview_thumb_slot(available_width: f32) -> Vec2 {
    if !available_width.is_finite() {
        return Vec2::new(TEMPLATE_PREVIEW_THUMB_WIDTH, TEMPLATE_PREVIEW_THUMB_HEIGHT);
    }
    if available_width <= 0.0 {
        return Vec2::ZERO;
    }
    let width = available_width.min(TEMPLATE_PREVIEW_THUMB_WIDTH);
    Vec2::new(
        width,
        width * (TEMPLATE_PREVIEW_THUMB_HEIGHT / TEMPLATE_PREVIEW_THUMB_WIDTH),
    )
}

/// Paint a diagonal (`from_color` top-left -> `to_color` bottom-right)
/// gradient over `rect` as a few dozen clipped convex bands, each a
/// solid interpolated colour. Degenerate rects paint nothing.
pub fn paint_diagonal_gradient(
    painter: &Painter,
    rect: Rect,
    from_color: [u8; 3],
    to_color: [u8; 3],
) {
    let (width, height) = (rect.width(), rect.height());
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let diagonal = width + height;
    let corners = vec![
        rect.min,
        Pos2::new(rect.max.x, rect.min.y),
        rect.max,
        Pos2::new(rect.min.x, rect.max.y),
    ];
    for step in 0..GRADIENT_STEPS {
        let t0 = step as f32 / GRADIENT_STEPS as f32;
        let t1 = (step + 1) as f32 / GRADIENT_STEPS as f32;
        let band = clip_diagonal(corners.clone(), rect.min, t1 * diagonal, true);
        let band = clip_diagonal(band, rect.min, t0 * diagonal, false);
        if band.len() >= 3 {
            let color = gradient_color_at(from_color, to_color, (t0 + t1) / 2.0);
            painter.add(Shape::convex_polygon(band, color, Stroke::NONE));
        }
    }
}

// ---------------------------------------------------------------------------
// Gallery UI
// ---------------------------------------------------------------------------

/// Empty-search label for the gallery: `Some` exactly when `query`
/// is non-blank after trimming (the same trim [`filter_templates`]
/// applies), with the exact text `No templates match "<query>"`
/// using the trimmed query verbatim (case and internal spacing
/// preserved). A blank query yields `None`: it matches everything,
/// so an empty grid under a blank query is a category case, not a
/// search case (unreachable for the built-ins — every pill counts
/// > 0 templates; see [`category_counts`]).
pub fn gallery_empty_search_label(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("No templates match \"{trimmed}\""))
    }
}

/// Render the templates gallery into `ui`: a heading, the category
/// pill row (All/TikTok/Instagram/YouTube/General with template
/// counts from the data), and a grid of cards under the active pill.
///
/// Each card paints the template's diagonal gradient thumbnail —
/// inside the largest rect with the template's own aspect that
/// fits the fixed 16:9 thumbnail slot (see
/// [`paint_template_thumbnail`], T2958), so vertical templates
/// paint tall thumbs — with its initials, then shows the name and
/// duration/editable/category badges plus up to two tag badges
/// (web `TemplateCard` style).
/// Clicking anywhere on a card (its thumbnail, name, badges or
/// "Use template" button) returns [`TemplatesAction::UseTemplate`]
/// with the template id; otherwise [`TemplatesAction::None`]. Pill clicks
/// update `state.filter` directly.
///
/// Column count adapts to the available width (230pt per card, 1..=4).
/// This variant has no search box; see
/// [`show_templates_gallery_with_search`].
pub fn show_templates_gallery(ui: &mut Ui, state: &mut TemplatesState) -> TemplatesAction {
    show_templates_gallery_inner(ui, state, None, false)
}

/// Like [`show_templates_gallery`], plus a search box under the
/// pill row: the grid shows only templates matching both the
/// active pill (`state.filter`) and `search_query` (see
/// [`filter_templates`] for the matching rules, applied this
/// frame, including a "Clear" button that empties the query).
/// When a non-blank query matches nothing, the grid area instead
/// shows a centred weak [`gallery_empty_search_label`] with a
/// "Clear search" button that empties the query.
///
/// The query is a caller-owned `String` held next to
/// `state` (persists across frames, survives pill changes), not a
/// [`TemplatesState`] field: adding it there would drop that
/// struct's `Copy` derive, which existing callers rely on.
/// `show_templates_gallery` keeps delegating here with no query
/// buffer, so existing callers are unchanged.
///
/// This is the standalone form: it paints the gallery's internal
/// search row (label, text field and Clear button) under the pill
/// row. Hosts that already paint their own search field bound to
/// the same `search_query` string — the welcome screen (T3003,
/// fixing the duplicate-search-box seam left by T2942) — should
/// call [`show_templates_gallery_with_search_visibility`] with
/// `hide_internal_search_row: true` instead, so exactly one search
/// box is visible while the gallery still filters by that string.
/// Standalone hosts such as the editor Templates window keep the
/// internal row by using this function (or the visibility variant
/// with `hide_internal_search_row: false`).
pub fn show_templates_gallery_with_search(
    ui: &mut Ui,
    state: &mut TemplatesState,
    search_query: &mut String,
) -> TemplatesAction {
    show_templates_gallery_with_search_visibility(ui, state, search_query, false)
}

/// Like [`show_templates_gallery_with_search`], but the caller
/// chooses whether the gallery paints its internal search row:
/// with `hide_internal_search_row: true` the row (the `"Search:"`
/// label, the text field and its Clear button, plus the trailing
/// space after it) is not painted at all, while the grid below
/// still filters by a snapshot of the same caller-owned
/// `search_query` string this frame (see [`filter_templates`]) —
/// the matcher binding is unchanged, only the duplicate widget is
/// gone. With `false` the render is exactly
/// [`show_templates_gallery_with_search`]'s.
///
/// T3003: the welcome screen paints its own `"Search templates"`
/// field above the gallery bound to `WelcomeState::templates_query`
/// and passes that same string here with
/// `hide_internal_search_row: true` (always, in that context), so
/// its gallery no longer shows a second search box. Callers with
/// no search field of their own (standalone contexts, e.g. the
/// editor Templates window) pass `false` — or keep calling
/// [`show_templates_gallery_with_search`], which forwards here
/// with `false` — and keep the internal row.
///
/// The empty-result `"Clear search"` button in the grid area is
/// not part of the internal search row and is unaffected: it
/// still clears `search_query` in both modes (in the welcome
/// flow that branch is unreachable, because the welcome filter
/// paints its own no-match line instead of the gallery).
pub fn show_templates_gallery_with_search_visibility(
    ui: &mut Ui,
    state: &mut TemplatesState,
    search_query: &mut String,
    hide_internal_search_row: bool,
) -> TemplatesAction {
    show_templates_gallery_inner(ui, state, Some(search_query), hide_internal_search_row)
}

/// Like [`show_templates_gallery_with_search`], but takes the
/// bundled [`TemplatesGalleryState`] the app holds (pill filter
/// plus search query), delegating with `&mut gallery.state` and
/// `&mut gallery.query`. Standalone form: the gallery's internal
/// search row is painted (hosts that paint their own search field
/// for the bundled query use
/// [`show_templates_gallery_with_search_visibility`] with
/// `hide_internal_search_row: true` on `gallery.state` /
/// `gallery.query` instead, T3003).
pub fn show_templates_gallery_stateful(
    ui: &mut Ui,
    gallery: &mut TemplatesGalleryState,
) -> TemplatesAction {
    show_templates_gallery_with_search(ui, &mut gallery.state, &mut gallery.query)
}

/// Shared gallery rendering behind [`show_templates_gallery`] and
/// [`show_templates_gallery_with_search`]; `search_query` is
/// `Some` only for the latter. When it is `Some` and
/// `hide_internal_search_row` is false (the standalone form) the
/// internal search row paints and binds the query; when true
/// (T3003, the welcome context) the row is skipped but the query
/// is still snapshotted and drives the matcher below, so the
/// filtering is identical in both modes. The flag is ignored
/// when `search_query` is `None`.
fn show_templates_gallery_inner(
    ui: &mut Ui,
    state: &mut TemplatesState,
    mut search_query: Option<&mut String>,
    hide_internal_search_row: bool,
) -> TemplatesAction {
    let mut pending_filter: Option<TemplateCategory> = None;
    let mut pending_id: Option<&'static str> = None;

    ui.heading("Templates");
    ui.separator();

    // Category pill row; counts are always recomputed from the data.
    ui.horizontal(|ui| {
        for category in TemplateCategory::ALL_PILLS {
            let label = format!("{} {}", category.label(), count_for(category));
            if ui.selectable_label(state.filter == category, label).clicked() {
                pending_filter = Some(category);
            }
        }
    });
    ui.add_space(8.0);

    // Optional search box. The query is snapshotted (cloned) after
    // the edit widget runs, so the grid below filters by this
    // frame's text — edits and Clear apply immediately — without
    // holding the `&mut String` borrow across the grid.
    //
    // T3003: with `hide_internal_search_row` the row (and its
    // trailing space) is not painted — the host (welcome) already
    // paints a search field bound to the same string — but the
    // snapshot below still runs verbatim, so the grid filters by
    // the host's query exactly as in the visible-row mode. The
    // deferred empty-result clear at the end of this fn still
    // binds `search_query` in both modes.
    let mut query_string = String::new();
    if let Some(query) = &mut search_query {
        if hide_internal_search_row {
            query_string = (**query).clone();
        } else {
            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut **query)
                        .hint_text("Search by name, description, category or tag…")
                        .desired_width(240.0),
                );
                if !query.is_empty() && ui.button("Clear").clicked() {
                    query.clear();
                }
            });
            ui.add_space(6.0);
            query_string = (**query).clone();
        }
    }

    let filtered = filter_templates(BUILTIN_TEMPLATES, &query_string, Some(state.filter));
    let mut clear_search = false;
    if filtered.is_empty() {
        if let Some(label) = gallery_empty_search_label(&query_string) {
            // Zero search matches: name the query and offer the way
            // out in place; the clear is deferred like
            // `pending_filter` below (applied at the end).
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(label).weak());
                ui.add_space(4.0);
                if ui.button("Clear search").clicked() {
                    clear_search = true;
                }
            });
        } else {
            ui.label("No templates in this category.");
        }
    } else {
        let available_width = ui.available_width().max(180.0);
        let columns = ((available_width / CARD_MIN_WIDTH) as usize).clamp(1, 4);
        let cell_width =
            ((available_width - GRID_SPACING * (columns - 1) as f32) / columns as f32)
                .clamp(120.0, 280.0);
        let thumb_height = (cell_width * 9.0 / 16.0).clamp(56.0, 180.0);

        // T2909 (T2903 S1/N11): centre the grid block in the full-width
        // scroll area instead of left-packing it — at wide widths the
        // clamped cell width leaves void on the right. Lead the row
        // with half the slack, as the welcome presets row does
        // (`welcome.rs`); `gallery_grid_leading_space` is 0 when the
        // row fills or overflows `available_width`, leaving the
        // previous left-packed layout exactly as it was. Centring is
        // per grid block (full `columns` row width), so a partial
        // last row stays left-aligned within the block, as grids do.
        let leading_space =
            gallery_grid_leading_space(available_width, columns, cell_width, GRID_SPACING);
        ui.horizontal(|ui| {
            ui.add_space(leading_space);
            egui::Grid::new("templates_gallery_grid")
                .num_columns(columns)
                .spacing([GRID_SPACING, GRID_SPACING])
                .show(ui, |ui| {
                    let card_count = filtered.len();
                    for (index, template) in filtered.into_iter().enumerate() {
                        // Whole-card click: the scope's `Sense::click` is
                        // registered behind its children (egui `UiBuilder::sense`
                        // docs), so thumbnail/name/button keep their own clicks
                        // and the card only fires on gaps between them when no
                        // child was clicked. `num_columns` alone does not wrap:
                        // without `end_row` every card stays in row 0.
                        let card = ui.scope_builder(
                            egui::UiBuilder::new()
                                .layout(egui::Layout::top_down(egui::Align::Min))
                                .sense(Sense::click()),
                            |ui| {
                                let mut child_clicked = false;
                                let (rect, response) = ui.allocate_exact_size(
                                    Vec2::new(cell_width, thumb_height),
                                    Sense::click(),
                                );
                                let painter = ui.painter();
                                // T2958 (T2903 S3): paint the gradient in
                                // the template-aspect rect fitted into
                                // the fixed 16:9 slot, not stretched over
                                // the whole slot — vertical templates get
                                // a tall thumb, the quote card a square
                                // one. The slot allocation (and its click
                                // response) is unchanged, so layout and
                                // whole-card clicking behave as before.
                                let thumb_rect =
                                    paint_template_thumbnail(painter, template, rect);
                                painter.text(
                                    thumb_rect.center() + Vec2::new(1.5, 1.5),
                                    Align2::CENTER_CENTER,
                                    template.initials,
                                    FontId::proportional(28.0),
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 110),
                                );
                                painter.text(
                                    thumb_rect.center(),
                                    Align2::CENTER_CENTER,
                                    template.initials,
                                    FontId::proportional(28.0),
                                    Color32::WHITE,
                                );
                                if response
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    child_clicked = true;
                                    if pending_id.is_none() {
                                        pending_id = Some(template.id);
                                    }
                                }

                                ui.add_space(4.0);
                                if ui
                                    .selectable_label(false, template.name)
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    child_clicked = true;
                                    if pending_id.is_none() {
                                        pending_id = Some(template.id);
                                    }
                                }
                                ui.label(template.description);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(template.duration_label()).small(),
                                    );
                                    ui.label("·");
                                    ui.label(
                                        egui::RichText::new(template.editable_label()).small(),
                                    );
                                    ui.label("·");
                                    ui.label(
                                        egui::RichText::new(template.category_label()).small(),
                                    );
                                });
                                if !template.tags.is_empty() {
                                    ui.horizontal(|ui| {
                                        for tag in template.tags.iter().take(2) {
                                            ui.label(
                                                egui::RichText::new(format!("#{tag}"))
                                                    .small()
                                                    .color(Color32::from_gray(160)),
                                            );
                                        }
                                        if template.tags.len() > 2 {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "+{}",
                                                    template.tags.len() - 2
                                                ))
                                                .small()
                                                .color(Color32::from_gray(160)),
                                            );
                                        }
                                    });
                                }
                                if ui.button("Use template").clicked() {
                                    child_clicked = true;
                                    if pending_id.is_none() {
                                        pending_id = Some(template.id);
                                    }
                                }
                                child_clicked
                            },
                        );
                        if card
                            .response
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                            && !card.inner
                            && pending_id.is_none()
                        {
                            pending_id = Some(template.id);
                        }
                        if (index + 1) % columns == 0 {
                            ui.end_row();
                        }
                    }
                    if card_count % columns != 0 {
                        ui.end_row();
                    }
                });
        });
    }

    if clear_search {
        if let Some(query) = &mut search_query {
            query.clear();
        }
    }
    if let Some(filter) = pending_filter {
        state.select(filter);
    }
    match pending_id {
        Some(id) => TemplatesAction::UseTemplate(id),
        None => TemplatesAction::None,
    }
}

/// Render the gallery as a full-window central panel (with vertical
/// scrolling) and return the user's choice. Thin wrapper around
/// [`show_templates_gallery`] for apps whose `update` is a simple
/// screen match.
pub fn show_templates_gallery_panel(
    ctx: &egui::Context,
    state: &mut TemplatesState,
) -> TemplatesAction {
    let mut action = TemplatesAction::None;
    egui::CentralPanel::default().show(ctx, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            action = show_templates_gallery(ui, state);
        });
    });
    action
}

/// [`show_templates_gallery_panel`] with the search box: thin
/// wrapper around [`show_templates_gallery_with_search`] (see its
/// docs for the caller-owned `search_query`). Standalone form:
/// the gallery's internal search row is painted (T3003; hosts
/// with their own search field use
/// [`show_templates_gallery_with_search_visibility`] with
/// `hide_internal_search_row: true` in their own panel instead).
pub fn show_templates_gallery_panel_with_search(
    ctx: &egui::Context,
    state: &mut TemplatesState,
    search_query: &mut String,
) -> TemplatesAction {
    let mut action = TemplatesAction::None;
    egui::CentralPanel::default().show(ctx, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            action = show_templates_gallery_with_search(ui, state, search_query);
        });
    });
    action
}

// ---------------------------------------------------------------------------
// Template preview modal + placeholder customization (Migration 2.6 partial)
// ---------------------------------------------------------------------------

/// A copy of `spec` with its text slots' copy replaced from `values`,
/// keyed by [`TemplateTextSlot::placeholder_id`]: a slot whose id is
/// present in `values` takes that value as its `default_text` (a
/// present-but-empty value therefore blanks the slot, which the
/// appliers then skip), a slot whose id is absent keeps its authored
/// default, and ids in `values` matching no slot are ignored. Every
/// other field — identity, category, tags, timing, positions and the
/// slots' labels — is carried over unchanged, and `spec` itself is
/// never mutated, so the result feeds [`apply_template`] /
/// [`apply_template_to_project`] exactly like an uncustomized spec.
///
/// *No-effective-change fast path:* when `values` is empty, matches no
/// slot, or only restates authored defaults, `spec` is returned as-is
/// (same `text_slots` slice).
///
/// # Allocation note (why this can leak)
///
/// [`TemplateSpec`] / [`TemplateTextSlot`] store `&'static str` /
/// `&'static [_]`, so owned replacement text and slot list cannot be
/// returned by value without becoming `'static`: on an effective
/// change the replacement strings and the new slot slice are
/// `Box::leak`ed (the precedent already used for custom specs in this
/// module's tests). The leak is bounded by the customized copy of a
/// handful of short strings and happens only on an effective change —
/// call this once per customization (e.g. on the Use click, as
/// [`show_template_preview`] does), not per frame. Making
/// `TemplateSpec` owned instead would be a breaking type change for
/// every existing caller, which is out of scope here.
pub fn apply_placeholder_values(
    spec: &TemplateSpec,
    values: &HashMap<String, String>,
) -> TemplateSpec {
    if spec.text_slots.is_empty() || values.is_empty() {
        return *spec;
    }
    let has_change = spec
        .text_slots
        .iter()
        .any(|slot| {
            values
                .get(slot.placeholder_id)
                .is_some_and(|value| value != slot.default_text)
        });
    if !has_change {
        return *spec;
    }
    let slots: Vec<TemplateTextSlot> = spec
        .text_slots
        .iter()
        .map(|slot| {
            let mut slot = slot.clone();
            if let Some(value) = values.get(slot.placeholder_id) {
                if value != slot.default_text {
                    slot.default_text = if value.is_empty() {
                        ""
                    } else {
                        Box::leak(value.clone().into_boxed_str())
                    };
                }
            }
            slot
        })
        .collect();
    let mut customized = *spec;
    customized.text_slots = Box::leak(slots.into_boxed_slice());
    customized
}

/// Held state for the template preview modal: whether it is open,
/// which template it is showing, and the editable placeholder text.
///
/// Mirrors [`TemplatesGalleryState`] (the app-held bundled state for
/// the gallery): construct with [`Self::new`] / [`Default`] (closed,
/// no template, no edits), open it for a template with
/// [`Self::open_for`] (which always resets the edits to that
/// template's `default_text`s), and pass it to
/// [`show_template_preview`] / [`render_template_preview_modal`] each
/// frame. Setting `open = true` directly also works: the first render
/// adopts the spec's id and fills any missing slot defaults while
/// preserving values preset by the caller (see [`Self::prepare_for`]).
/// Switching to a different template id resets the edits; switching
/// back via `open_for` likewise starts from the authored defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TemplatePreviewState {
    /// Whether the preview modal is shown. The window's close box,
    /// the Close button and a Use click all clear it.
    pub open: bool,
    /// Id of the template the current edits belong to (`None` until
    /// the state is prepared for a spec).
    pub template_id: Option<String>,
    /// Editable placeholder text, keyed by
    /// [`TemplateTextSlot::placeholder_id`]. Seeded from the slots'
    /// `default_text`; unknown ids are ignored by
    /// [`apply_placeholder_values`].
    pub placeholder_values: HashMap<String, String>,
}

impl TemplatePreviewState {
    /// Closed preview with no template and no edits.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Open the preview for `spec`, resetting every placeholder edit
    /// to the spec's authored `default_text` (even when reopening the
    /// same template).
    pub fn open_for(&mut self, spec: &TemplateSpec) {
        self.open = true;
        self.template_id = None;
        self.placeholder_values.clear();
        self.prepare_for(spec);
    }

    /// Close the preview without choosing a template. Edits are kept
    /// until the next [`Self::open_for`] / template switch resets them.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Adopt `spec` as the previewed template if needed: when the
    /// held template id is a *different* template, edits are reset to
    /// `spec`'s defaults; when it is `spec`'s id (or unset), existing
    /// edits are preserved and any missing slot is filled with its
    /// `default_text`. Called by the render functions every frame, so
    /// callers may also set `open`/`placeholder_values` directly.
    pub fn prepare_for(&mut self, spec: &TemplateSpec) {
        let needs_reset = self
            .template_id
            .as_deref()
            .is_some_and(|id| id != spec.id);
        if needs_reset {
            self.placeholder_values.clear();
        }
        self.template_id = Some(spec.id.to_string());
        for slot in spec.text_slots {
            self.placeholder_values
                .entry(slot.placeholder_id.to_string())
                .or_insert_with(|| slot.default_text.to_string());
        }
    }

    /// `spec` customized with the current edits; see
    /// [`apply_placeholder_values`]. Builds (and leaks, per that fn's
    /// docs) only when called — the render functions call it solely
    /// on the Use-click frame.
    pub fn customized_spec(&self, spec: &TemplateSpec) -> TemplateSpec {
        apply_placeholder_values(spec, &self.placeholder_values)
    }

    /// Canonical filled vector of the current edits (T2940): see
    /// [`preview_template_filled_vector`]. Media slots read honestly
    /// unfilled here — this state carries no media values (only
    /// `open` / `template_id` / `placeholder_values`) — so the
    /// slideshow's required photos refuse until a media form exists;
    /// callers that do hold media values use the free builder with
    /// `media_filled = Some(..)` instead.
    pub fn filled_vector(&self, spec: &TemplateSpec) -> Vec<bool> {
        preview_template_filled_vector(spec, &self.placeholder_values, None)
    }

    /// Required-slot status of the current edits (T2940): see
    /// [`preview_template_slot_status`] and [`Self::filled_vector`].
    /// The preview modal paints this status under the text fields
    /// and disables Use while it is not complete (equivalently,
    /// while [`validate_template_slots`] refuses the filled vector).
    pub fn slot_status(&self, spec: &TemplateSpec) -> TemplatePreviewSlotStatus {
        preview_template_slot_status(spec, &self.filled_vector(spec))
    }

    /// Render the preview modal into `ui`'s context; method form of
    /// [`show_template_preview`].
    pub fn show(&mut self, ui: &mut Ui, spec: &TemplateSpec) -> Option<TemplateSpec> {
        show_template_preview(ui, spec, self)
    }
}

/// Modal body shared by [`show_template_preview`] and
/// [`render_template_preview_modal`]: the header thumbnail row
/// (T3001, see [`template_preview_thumb_slot`]), details lines, tag
/// chips, one labelled text field per text slot (bound into
/// `state.placeholder_values`), and the button row. Returns
/// `(use_clicked, close_clicked)` for this frame.
fn render_template_preview_content(
    ui: &mut Ui,
    spec: &TemplateSpec,
    state: &mut TemplatePreviewState,
) -> (bool, bool) {
    let mut use_clicked = false;
    let mut close_clicked = false;

    ui.label(egui::RichText::new(spec.name).strong());
    if !spec.description.trim().is_empty() {
        ui.label(spec.description);
    }
    ui.add_space(4.0);

    // T3001 (follow-up to T2958): header thumbnail row above the
    // fields. The header previously held name/description/metadata
    // labels only — no slot to paint into — so allocate the preview
    // slot here (320x180, clamped to the available width by
    // `template_preview_thumb_slot`) and paint the spec's gradient
    // into its aspect-true rect (`paint_template_thumbnail`), with
    // the initials centred on the painted rect, as on the gallery
    // cards. The slot is centred in the modal like the gallery grid
    // is centred in its panel (`gallery_grid_leading_space`'s
    // leading-space pattern); a degenerate slot paints nothing.
    let available_width = ui.available_width();
    let thumb_slot_size = template_preview_thumb_slot(available_width);
    let thumb_leading_space = if available_width.is_finite() {
        ((available_width - thumb_slot_size.x) / 2.0).max(0.0)
    } else {
        0.0
    };
    ui.horizontal(|ui| {
        ui.add_space(thumb_leading_space);
        let (slot, _response) =
            ui.allocate_exact_size(thumb_slot_size, Sense::hover());
        let painter = ui.painter();
        let thumb_rect = paint_template_thumbnail(painter, spec, slot);
        if thumb_rect.width() > 0.0 && thumb_rect.height() > 0.0 {
            painter.text(
                thumb_rect.center() + Vec2::new(1.5, 1.5),
                Align2::CENTER_CENTER,
                spec.initials,
                FontId::proportional(28.0),
                Color32::from_rgba_unmultiplied(0, 0, 0, 110),
            );
            painter.text(
                thumb_rect.center(),
                Align2::CENTER_CENTER,
                spec.initials,
                FontId::proportional(28.0),
                Color32::WHITE,
            );
        }
    });
    ui.add_space(4.0);

    let (width, height) = spec.dimensions();
    ui.label(format!("Category: {}", spec.category_label()));
    ui.label(format!(
        "Dimensions: {}x{} ({})",
        width,
        height,
        spec.aspect_label()
    ));
    ui.label(format!("Duration: {}", spec.duration_label()));
    ui.label(format!(
        "Clips: {} ({} media placeholders, {} text slots)",
        template_clip_count(spec),
        spec.media_placeholder_count(),
        spec.text_slots.len()
    ));
    if !spec.tags.is_empty() {
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            for tag in spec.tags {
                ui.label(
                    egui::RichText::new(format!("#{tag}"))
                        .small()
                        .color(Color32::from_gray(160)),
                );
            }
        });
    }

    ui.separator();
    ui.label(egui::RichText::new("Customize placeholders").strong());
    if spec.text_slots.is_empty() {
        ui.label("No text placeholders to customize.");
    } else {
        for slot in spec.text_slots {
            let value = state
                .placeholder_values
                .entry(slot.placeholder_id.to_string())
                .or_insert_with(|| slot.default_text.to_string());
            ui.horizontal(|ui| {
                ui.label(slot.label);
                ui.add(
                    egui::TextEdit::singleline(value)
                        .hint_text(slot.default_text)
                        .desired_width(220.0),
                );
            });
        }
    }

    // Required-slot status (T2940): the canonical filled vector from
    // the preview edits — text resolved against the slot defaults,
    // media honestly unfilled (the preview state carries no media
    // values) — painted under the fields, with Use disabled (hover
    // reason: the exact validation error) while validation refuses.
    let filled = state.filled_vector(spec);
    let status = preview_template_slot_status(spec, &filled);
    let validation = validate_template_slots(spec, &filled);
    ui.label(egui::RichText::new(status.summary_text()).strong());
    if !status.missing_required.is_empty() {
        ui.label(format!(
            "Missing required: {}",
            status.missing_required.join(", ")
        ));
    }

    ui.separator();
    ui.horizontal(|ui| {
        let use_response = match &validation {
            Ok(()) => ui.button("Use template"),
            Err(error) => ui
                .add_enabled(false, egui::Button::new("Use template"))
                .on_hover_text(error.clone()),
        };
        if use_response.clicked() {
            use_clicked = true;
        }
        if ui.button("Close").clicked() {
            close_clicked = true;
        }
    });

    (use_clicked, close_clicked)
}

/// Shared centred-window shell behind [`show_template_preview`] and
/// [`render_template_preview_modal`]: a no-op while `state.open` is
/// false, otherwise the pinned, screen-centred preview window.
/// Returns the customized spec only on the Use-click frame (and
/// closes the preview then); the close box and Close button simply
/// close. The window's `open` flag is a local mirrored back into
/// `state.open` after `show`, mirroring `render_about_window`, so the
/// body closure can keep mutating `state`.
fn show_template_preview_window(
    ctx: &egui::Context,
    spec: &TemplateSpec,
    state: &mut TemplatePreviewState,
) -> Option<TemplateSpec> {
    if !state.open {
        return None;
    }
    state.prepare_for(spec);

    let mut open = state.open;
    let mut use_clicked = false;
    let mut close_clicked = false;
    egui::Window::new(format!("Template: {}", spec.name))
        .id(egui::Id::new("openeditor.template-preview"))
        .open(&mut open)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .default_width(420.0)
        .collapsible(false)
        .show(ctx, |ui| {
            let (use_requested, close_requested) =
                render_template_preview_content(ui, spec, state);
            use_clicked = use_requested;
            close_clicked = close_requested;
        });

    state.open = open && !close_clicked;
    if use_clicked {
        state.open = false;
        return Some(state.customized_spec(spec));
    }
    None
}

/// Render the template preview modal for `spec` (see
/// [`TemplatePreviewState`] for holding/arming `state`): a centred
/// [`egui::Window`] (id `"openeditor.template-preview"`, title
/// `"Template: {name}"`) with the spec's name, description, an
/// aspect-true header thumbnail (T3001; [`paint_template_thumbnail`]
/// in a [`template_preview_thumb_slot`] box), category, tag chips,
/// dimensions, duration and clip count
/// ([`template_clip_count`]), a labelled text field per text slot
/// bound to `state.placeholder_values`, the required-slot status
/// line under the fields (T2940, see [`TemplatePreviewState::slot_status`]),
/// and Close / Use template buttons — Use disabled, with the
/// [`validate_template_slots`] error as its hover reason, while any
/// required slot is blank.
///
/// Returns `Some(customized_spec)` only on the frame "Use template"
/// is clicked — the spec with the current placeholder edits applied
/// via [`apply_placeholder_values`], ready for [`apply_template`] /
/// [`apply_template_to_project`] — and closes the preview. Every
/// other frame (including while closed, and on close-box/Close) it
/// returns `None`. Call it each frame while `state.open` is set;
/// `ui` is only used for its context, so the window is centred on
/// screen regardless of the panel it is called from. For top-level
/// use, [`render_template_preview_modal`] takes the `&Context`
/// directly.
pub fn show_template_preview(
    ui: &mut Ui,
    spec: &TemplateSpec,
    state: &mut TemplatePreviewState,
) -> Option<TemplateSpec> {
    let ctx = ui.ctx().clone();
    show_template_preview_window(&ctx, spec, state)
}

/// [`show_template_preview`] for top-level (per-frame, outside any
/// panel) callers: the same centred preview modal, shown directly on
/// `ctx` — cf. `render_about_window`'s `&mut bool` window pattern.
pub fn render_template_preview_modal(
    ctx: &egui::Context,
    spec: &TemplateSpec,
    state: &mut TemplatePreviewState,
) -> Option<TemplateSpec> {
    show_template_preview_window(ctx, spec, state)
}

// ---------------------------------------------------------------------------
// Template placeholder value validation
// ---------------------------------------------------------------------------

/// Validate that every *required* slot of `template` is filled,
/// against a caller-supplied filled/blank map.
///
/// `filled` parallels the canonical slot list (see
/// `template_required_flags` / [`template_slot_count`]): media slots
/// first — the slideshow's `image-1..5` — then text slots in order;
/// for the all-text builtins it is just the text slots. `filled[i]`
/// is whether slot `i` has a (non-blank) value. A slice shorter than
/// the slot count treats the missing tail as blank (so a required
/// slot the caller never supplied is still flagged); entries beyond
/// the slot count are ignored. Optional slots may be blank freely.
///
/// Returns `Ok(())` when no required slot is blank, otherwise `Err`
/// naming the *first* blank required slot in canonical order, in the
/// exact form `"missing required placeholder '{id}' ({label}) for
/// template '{template_id}'"` — e.g. for the slideshow with only
/// Photo 2 unfilled:
/// `"missing required placeholder 'image-2' (Photo 2) for template
/// 'builtin-slideshow'"`. This mirrors the web's required check in
/// `TemplateEngine.applyTemplate` (`template-engine.ts`, which
/// collects the labels of required-but-blank placeholders) —
/// except that here one named refusal is returned rather than a
/// list, and "filled" is the caller's bool rather than a replacement
/// value. Legacy derived media slots (no explicit `media_slots`)
/// carry no required data and never refuse. For text-slot value maps
/// see [`validate_placeholder_values`].
pub fn validate_template_slots(template: &TemplateSpec, filled: &[bool]) -> Result<(), String> {
    for (index, (placeholder_id, label, required)) in
        canonical_template_slots(template).iter().enumerate()
    {
        if *required && !filled.get(index).copied().unwrap_or(false) {
            return Err(format!(
                "missing required placeholder '{placeholder_id}' ({label}) for template '{}'",
                template.id
            ));
        }
    }
    Ok(())
}

/// Required-slot status of a template preview against a canonical
/// filled vector (T2940, from T2916's `validate_template_slots`
/// inputs): how many required slots are filled, how many slots are
/// filled in total, and the named list of required-but-blank slots
/// (canonical order, each as `"{placeholder_id} ({label})"` — the
/// same naming `validate_template_slots` uses in its error).
///
/// This mirrors `welcome::TemplateSlotStatus` field-for-field and in
/// text shape, but is duplicated here rather than imported, so the
/// preview modal's status builder stays self-contained in this
/// module: welcome already depends on this module for the template
/// types, and the two shapes are pinned against each other by the
/// tests (see `preview_template_slot_status` /
/// [`template_required_flags`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplatePreviewSlotStatus {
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

impl TemplatePreviewSlotStatus {
    /// Whether every required slot is filled (the gate passes).
    pub fn is_complete(&self) -> bool {
        self.missing_required.is_empty()
    }

    /// Count line, e.g. `"Required slots: 0/3 filled"` — the same
    /// text shape as `welcome::TemplateSlotStatus::summary_text`.
    pub fn summary_text(&self) -> String {
        format!(
            "Required slots: {}/{} filled",
            self.filled_required, self.required_total
        )
    }
}

/// `'id' ('label')` display name for one canonical slot (T2940): both
/// parts when present, whichever one exists otherwise. Anonymous
/// legacy derived media slots carry neither and are never required,
/// so they never reach the missing list. Mirrors the welcome-side
/// helper of the same shape (see [`TemplatePreviewSlotStatus`]).
fn preview_slot_display_name(placeholder_id: &str, label: &str) -> String {
    match (placeholder_id.is_empty(), label.is_empty()) {
        (false, false) => format!("{placeholder_id} ({label})"),
        (false, true) => placeholder_id.to_string(),
        (true, false) => label.to_string(),
        (true, true) => String::new(),
    }
}

/// Build the canonical `filled` vector for `spec` from preview form
/// state (T2940): media slots first (from `media_filled`, in order;
/// a short slice's missing tail and an absent slice both read as
/// unfilled), then one entry per text slot. A text slot is filled
/// when its *resolved* copy is non-blank after trimming: the
/// provided value from `placeholder_values` when present, otherwise
/// the slot's `default_text` — the web's defaults-fill-before-check
/// rule that [`validate_placeholder_values`] documents, so an absent
/// value with a non-blank default counts as filled and a
/// present-but-blank override counts as blank. The result length is
/// [`template_slot_count`], parallel to [`template_required_flags`]
/// and to the `filled` slice [`validate_template_slots`] consumes.
///
/// Media honesty (T2940): [`TemplatePreviewState`] carries no media
/// values (text edits only), so its [`TemplatePreviewState::filled_vector`]
/// passes `media_filled = None` and every media slot is unfilled —
/// the truthful input, not a default-true, which is exactly why the
/// slideshow refuses in the modal until a media form supplies real
/// values through this builder's `media_filled`. Mirrors
/// `welcome::template_filled_vector` (see [`TemplatePreviewSlotStatus`]).
pub fn preview_template_filled_vector(
    spec: &TemplateSpec,
    placeholder_values: &HashMap<String, String>,
    media_filled: Option<&[bool]>,
) -> Vec<bool> {
    let mut filled = Vec::with_capacity(template_slot_count(spec));
    for index in 0..spec.media_placeholder_count() {
        filled.push(
            media_filled
                .and_then(|media| media.get(index).copied())
                .unwrap_or(false),
        );
    }
    for slot in spec.text_slots {
        let resolved = placeholder_values
            .get(slot.placeholder_id)
            .map(|value| value.as_str())
            .unwrap_or(slot.default_text);
        filled.push(!resolved.trim().is_empty());
    }
    filled
}

/// [`TemplatePreviewSlotStatus`] of `spec` against a canonical
/// `filled` vector (T2940): required/total filled counts plus the
/// named missing-required list. A short `filled` reads its missing
/// tail as blank, exactly like [`validate_template_slots`], and
/// `is_complete` agrees with that fn's `Ok` on the same input (the
/// tests pin both against [`template_required_flags`] for every
/// builtin). The missing list is rebuilt from this module's own
/// canonical slot list (media included) rather than taken from
/// [`validate_placeholder_values`] / [`missing_placeholder_values`],
/// which cover text slots only and report provided-vs-absent rather
/// than resolved-blank.
pub fn preview_template_slot_status(
    spec: &TemplateSpec,
    filled: &[bool],
) -> TemplatePreviewSlotStatus {
    let mut status = TemplatePreviewSlotStatus {
        filled_required: 0,
        required_total: 0,
        filled: 0,
        total: template_slot_count(spec),
        missing_required: Vec::new(),
    };
    for (index, (placeholder_id, label, required)) in
        canonical_template_slots(spec).iter().enumerate()
    {
        let is_filled = filled.get(index).copied().unwrap_or(false);
        if is_filled {
            status.filled += 1;
        }
        if *required {
            status.required_total += 1;
            if is_filled {
                status.filled_required += 1;
            } else {
                status.missing_required.push(preview_slot_display_name(
                    placeholder_id,
                    label,
                ));
            }
        }
    }
    status
}

/// Problems with `values` as placeholder overrides for `spec`, in the
/// [`apply_placeholder_values`] keying scheme (exact, case-sensitive
/// match on [`TemplateTextSlot::placeholder_id`]): one string per
/// problem, empty when there are none. This is a pure check — `spec`
/// and `values` are not mutated and nothing is applied.
///
/// The resolved copy of a slot is the provided value when present,
/// otherwise its `default_text` (the web fills defaults before its
/// required check in `TemplateEngine.applyTemplate`). Problems are
/// reported in this order:
///
/// 1. Unknown placeholder ids — a key in `values` matching no text
///    slot of `spec` (which [`apply_placeholder_values`] would
///    silently ignore), reported as
///    `"unknown placeholder id: {id}"`, sorted lexicographically
///    by id.
/// 2. Per text slot, in `spec.text_slots` order, at most one of:
///    * a blank override of a non-blank default — the provided value
///      is blank (`value.trim().is_empty()`, so whitespace-only
///      counts) while `default_text` is non-blank, reported as
///      `"placeholder '{id}' has a blank value; its text clip will
///      be skipped"`. This is the value [`apply_placeholder_values`]
///      would install, after which the appliers skip blank-copy
///      slots (`template_text_clips` drops them), so the clip would
///      silently disappear; or
///    * a blank required slot — [`TemplateTextSlot::required`] is
///      set and the resolved copy is blank (absent value with a blank
///      default, or a blank provided value against a blank default),
///      reported as `"placeholder '{id}' is required but has no
///      value"`. An absent value with a non-blank default is *not*
///      flagged (the default fills it, as on the web), and an
///      optional slot with a blank default is not flagged either: its
///      clip is skipped because of the authored default alone, so
///      nothing is silently dropped. A provided value with non-blank
///      content surrounded by whitespace is likewise fine (used
///      verbatim, as [`apply_placeholder_values`] does).
///
/// Media slots have no text values to validate here; for the
/// filled/blank check over *all* slots (media included) see
/// [`validate_template_slots`].
///
/// An empty result means no unknown ids, no harmful blank overrides
/// and no blank required text slots; it does *not* mean every slot
/// was provided — see [`missing_placeholder_values`] for the slots
/// with no value at all.
pub fn validate_placeholder_values(
    spec: &TemplateSpec,
    values: &HashMap<String, String>,
) -> Vec<String> {
    let known_ids: BTreeSet<&str> = spec
        .text_slots
        .iter()
        .map(|slot| slot.placeholder_id)
        .collect();
    let mut unknown_ids: Vec<&String> = values
        .keys()
        .filter(|id| !known_ids.contains(id.as_str()))
        .collect();
    unknown_ids.sort();
    let mut problems: Vec<String> = unknown_ids
        .iter()
        .map(|id| format!("unknown placeholder id: {id}"))
        .collect();
    for slot in spec.text_slots {
        let provided = values.get(slot.placeholder_id);
        let provided_blank =
            provided.is_some_and(|value| value.trim().is_empty());
        let default_blank = slot.default_text.trim().is_empty();
        if provided_blank && !default_blank {
            problems.push(format!(
                "placeholder '{}' has a blank value; its text clip will be skipped",
                slot.placeholder_id
            ));
        } else if slot.required
            && provided
                .map(|value| value.trim().is_empty())
                .unwrap_or(default_blank)
        {
            problems.push(format!(
                "placeholder '{}' is required but has no value",
                slot.placeholder_id
            ));
        }
    }
    problems
}

/// Ids of `spec`'s text slots that have no entry in `values`, in
/// `spec.text_slots` order: the slots [`apply_placeholder_values`]
/// would leave at their authored `default_text`.
///
/// Every slot without a provided value is listed regardless of its
/// default — including a slot whose `default_text` is blank. A
/// present-but-blank value counts as provided (it is not missing;
/// see [`validate_placeholder_values`] for the blank-override
/// problem), and unknown ids in `values` fill no slot. An empty
/// result therefore means every slot has an entry, not that the
/// entries are valid or non-blank.
pub fn missing_placeholder_values(
    spec: &TemplateSpec,
    values: &HashMap<String, String>,
) -> Vec<String> {
    spec.text_slots
        .iter()
        .filter(|slot| !values.contains_key(slot.placeholder_id))
        .map(|slot| slot.placeholder_id.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str) -> &'static TemplateSpec {
        template_by_id(id).expect("built-in template id")
    }

    // -- data integrity: the nine web templates -----------------------------

    #[test]
    fn nine_templates_match_web_names_durations_and_order() {
        // (id, name, duration_secs, placeholder_count, category) straight
        // from BUILTIN_TEMPLATES in template-engine.ts.
        let expected: [(&str, &str, u32, usize, TemplateCategory); 9] = [
            ("builtin-youtube-intro", "YouTube Intro", 10, 1, TemplateCategory::YouTube),
            ("builtin-tiktok-promo", "TikTok Promo", 15, 1, TemplateCategory::TikTok),
            ("builtin-lower-third", "Lower Third", 5, 2, TemplateCategory::General),
            ("builtin-slideshow", "Photo Slideshow", 30, 6, TemplateCategory::General),
            ("builtin-instagram-reel", "Instagram Reel", 30, 2, TemplateCategory::Instagram),
            ("builtin-youtube-shorts", "YouTube Short", 60, 2, TemplateCategory::YouTube),
            ("builtin-quote-card", "Quote Card", 10, 2, TemplateCategory::Instagram),
            ("builtin-product-promo", "Product Promo", 15, 3, TemplateCategory::TikTok),
            ("builtin-countdown", "Countdown Timer", 10, 3, TemplateCategory::Instagram),
        ];
        assert_eq!(BUILTIN_TEMPLATES.len(), 9);
        assert_eq!(BUILTIN_TEMPLATES.len(), expected.len());
        for (template, &(id, name, duration, placeholders, category)) in
            BUILTIN_TEMPLATES.iter().zip(expected.iter())
        {
            assert_eq!(template.id, id);
            assert_eq!(template.name, name);
            assert_eq!(template.duration_secs, duration, "{id}");
            assert_eq!(template.placeholder_count, placeholders, "{id}");
            assert_eq!(template.category, category, "{id}");
            assert!(!template.description.is_empty(), "{id}");
        }
    }

    #[test]
    fn builtin_fps_matches_web_frame_rate_for_every_template() {
        // (id, fps) from each builtin's `settings.frameRate` in
        // template-engine.ts: 30 on all nine (intro :61, tiktok :135,
        // lower-third :212, slideshow :327, reel :487, shorts :602,
        // quote :711, product :823, countdown :976).
        let expected: [(&str, f64); 9] = [
            ("builtin-youtube-intro", 30.0),
            ("builtin-tiktok-promo", 30.0),
            ("builtin-lower-third", 30.0),
            ("builtin-slideshow", 30.0),
            ("builtin-instagram-reel", 30.0),
            ("builtin-youtube-shorts", 30.0),
            ("builtin-quote-card", 30.0),
            ("builtin-product-promo", 30.0),
            ("builtin-countdown", 30.0),
        ];
        assert_eq!(expected.len(), BUILTIN_TEMPLATES.len());
        for (template, &(id, fps)) in BUILTIN_TEMPLATES.iter().zip(expected.iter()) {
            assert_eq!(template.id, id);
            assert_eq!(template.fps, fps, "{id}");
            assert_eq!(template.frame_rate(), fps, "{id}");
            assert_eq!(summary_for(template).fps, fps, "{id}");
        }
    }

    #[test]
    fn builtin_required_flags_match_web_placeholders() {
        // (id, canonical required flags, required total, required
        // text, required media) from each builtin's web `placeholders`
        // in template-engine.ts. Canonical order is media slots
        // first, then text slots — the slideshow's web order.
        let expected: [(&str, &[bool], usize, usize, usize); 9] = [
            // channel-name required (:116)
            ("builtin-youtube-intro", &[true], 1, 1, 0),
            // cta-text required (:193)
            ("builtin-tiktok-promo", &[true], 1, 1, 0),
            // name required (:301), title optional (:308)
            ("builtin-lower-third", &[true, false], 1, 1, 0),
            // image-1..3 required (:459-461), image-4..5 optional
            // (:462-463), caption optional (:468)
            (
                "builtin-slideshow",
                &[true, true, true, false, false, false],
                3,
                0,
                3,
            ),
            // hook-text required (:576), cta-text optional (:583)
            ("builtin-instagram-reel", &[true, false], 1, 1, 0),
            // title required (:685), subscribe-cta optional (:692)
            ("builtin-youtube-shorts", &[true, false], 1, 1, 0),
            // quote (:797) and author (:804) both required
            ("builtin-quote-card", &[true, true], 2, 2, 0),
            // headline (:943), price (:950), cta (:957) all required
            ("builtin-product-promo", &[true, true, true], 3, 3, 0),
            // event-name (:1090), event-date (:1097) required,
            // swipe-cta optional (:1104)
            ("builtin-countdown", &[true, true, false], 2, 2, 0),
        ];
        assert_eq!(expected.len(), BUILTIN_TEMPLATES.len());
        for (template, &(id, flags, total, text, media)) in
            BUILTIN_TEMPLATES.iter().zip(expected.iter())
        {
            assert_eq!(template.id, id);
            assert_eq!(template_required_flags(template).as_slice(), flags, "{id}");
            assert_eq!(template.required_slot_count(), total, "{id}");
            assert_eq!(template_required_slot_count(template), total, "{id}");
            assert_eq!(template.required_text_slot_count(), text, "{id}");
            assert_eq!(template_required_text_slot_count(template), text, "{id}");
            assert_eq!(template.required_media_slot_count(), media, "{id}");
            assert_eq!(template_required_media_slot_count(template), media, "{id}");
            // Canonical flags cover exactly the editable slots.
            assert_eq!(flags.len(), template_slot_count(template), "{id}");
            assert_eq!(flags.len(), template.placeholder_count, "{id}");
        }
    }

    #[test]
    fn slideshow_media_slots_preserve_image_kind_ids_labels_and_timing() {
        // Web placeholders image-1..5 Photos 1-5 (:459-463) on the
        // image track `track-images`, clips at 0/6/12/18/24s + 6s
        // (:337-417).
        let slideshow = spec("builtin-slideshow");
        assert_eq!(slideshow.media_slots.len(), 5);
        assert_eq!(slideshow.media_placeholder_count(), 5);
        let ids: Vec<&str> = slideshow
            .media_slots
            .iter()
            .map(|slot| slot.placeholder_id)
            .collect();
        assert_eq!(ids, ["image-1", "image-2", "image-3", "image-4", "image-5"]);
        let labels: Vec<&str> = slideshow
            .media_slots
            .iter()
            .map(|slot| slot.label)
            .collect();
        assert_eq!(labels, ["Photo 1", "Photo 2", "Photo 3", "Photo 4", "Photo 5"]);
        let required: Vec<bool> = slideshow
            .media_slots
            .iter()
            .map(|slot| slot.required)
            .collect();
        assert_eq!(required, [true, true, true, false, false]);
        let timings: Vec<(f64, f64)> = slideshow
            .media_slots
            .iter()
            .map(|slot| (slot.start_time, slot.duration))
            .collect();
        assert_eq!(
            timings,
            [(0.0, 6.0), (6.0, 6.0), (12.0, 6.0), (18.0, 6.0), (24.0, 6.0)]
        );
        for (index, slot) in slideshow.media_slots.iter().enumerate() {
            // Image kind preserved, not collapsed to Video.
            assert_eq!(slot.kind, TemplateMediaKind::Image, "{}", slot.placeholder_id);
            assert_eq!(slot.kind.media_type(), model::MediaType::Image);
            assert_eq!(slot.kind.track_type(), model::TrackType::Image);
            assert_eq!(slot.kind.label(), "image");
            assert_eq!(slideshow.media_kind_for(index), TemplateMediaKind::Image);
        }
        // Out-of-range indexes fall back to the legacy Video kind.
        assert_eq!(slideshow.media_kind_for(5), TemplateMediaKind::Video);

        // Every other builtin is all-text: no explicit media slots.
        for template in BUILTIN_TEMPLATES.iter().filter(|t| t.id != "builtin-slideshow") {
            assert!(template.media_slots.is_empty(), "{}", template.id);
            assert_eq!(template.media_placeholder_count(), 0, "{}", template.id);
            assert_eq!(template.media_kind_for(0), TemplateMediaKind::Video, "{}", template.id);
        }
    }

    #[test]
    fn lower_third_is_the_five_second_two_editable_template() {
        let template = spec("builtin-lower-third");
        assert_eq!(template.name, "Lower Third");
        assert_eq!(template.duration_secs, 5);
        assert_eq!(template.placeholder_count, 2);
        assert_eq!(template.editable_label(), "2 editable");
        assert_eq!(template.duration_label(), "5s");
    }

    #[test]
    fn ids_and_names_are_unique() {
        for (index, template) in BUILTIN_TEMPLATES.iter().enumerate() {
            for other in &BUILTIN_TEMPLATES[index + 1..] {
                assert_ne!(template.id, other.id);
                assert_ne!(template.name, other.name);
            }
        }
    }

    #[test]
    fn builtin_template_count_and_ids_agree_and_are_nonempty() {
        let ids = builtin_template_ids();
        assert!(builtin_template_count() > 0);
        assert_eq!(builtin_template_count(), ids.len());
        assert_eq!(builtin_template_count(), BUILTIN_TEMPLATES.len());
        // Catalog order: ids are exactly each spec's `id`, in order.
        let catalog_ids: Vec<&str> = BUILTIN_TEMPLATES.iter().map(|spec| spec.id).collect();
        assert_eq!(ids, catalog_ids);
    }

    #[test]
    fn builtin_template_ids_are_unique() {
        let ids = builtin_template_ids();
        // Mirror the pairwise uniqueness check in
        // `ids_and_names_are_unique` above.
        for (index, id) in ids.iter().enumerate() {
            for other in &ids[index + 1..] {
                assert_ne!(id, other);
            }
        }
        // And the set-cardinality check in `assert_ids_unique` below.
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate ids in {ids:?}");
    }

    #[test]
    fn template_by_id_hits_and_misses() {
        assert_eq!(spec("builtin-countdown").name, "Countdown Timer");
        assert_eq!(template_by_id("builtin-nope"), None);
        assert_eq!(template_by_id("youtube-intro"), None);
        assert_eq!(template_by_id(""), None);
    }

    #[test]
    fn template_by_name_matches_known_name_case_variants_and_trim() {
        let intro = spec("builtin-youtube-intro");
        assert_eq!(template_by_name("YouTube Intro"), Some(intro));
        assert_eq!(template_by_name("youtube intro"), Some(intro));
        assert_eq!(template_by_name("YOUTUBE INTRO"), Some(intro));
        assert_eq!(template_by_name("YoUtUbE iNtRo"), Some(intro));
        assert_eq!(template_by_name("  YouTube Intro  "), Some(intro));
        assert_eq!(template_by_name("\tYouTube Intro\n"), Some(intro));
        assert_eq!(
            template_by_name("tIkToK pRoMo"),
            Some(spec("builtin-tiktok-promo"))
        );
        // Every built-in is found by its own name and its lowercased name.
        for template in BUILTIN_TEMPLATES {
            assert_eq!(template_by_name(template.name), Some(template));
            assert_eq!(
                template_by_name(&template.name.to_lowercase()),
                Some(template)
            );
        }
    }

    #[test]
    fn template_by_name_unknown_partial_id_and_blank_miss() {
        assert_eq!(template_by_name(""), None);
        assert_eq!(template_by_name("   "), None);
        assert_eq!(template_by_name("No Such Template"), None);
        // Exact match only: neither a substring nor an id counts.
        assert_eq!(template_by_name("YouTube"), None);
        assert_eq!(template_by_name("YouTube Intro!"), None);
        assert_eq!(template_by_name("builtin-youtube-intro"), None);
    }

    #[test]
    fn template_by_name_in_uses_the_given_slice() {
        let subset = &BUILTIN_TEMPLATES[..2];
        assert_eq!(
            template_by_name_in(subset, "TIKTOK PROMO"),
            Some(spec("builtin-tiktok-promo"))
        );
        assert_eq!(
            template_by_name_in(subset, "  youtube intro"),
            Some(spec("builtin-youtube-intro"))
        );
        // A built-in outside the slice, an unknown name and a blank
        // query all miss, as does any query on an empty slice.
        assert_eq!(template_by_name_in(subset, "Lower Third"), None);
        assert_eq!(template_by_name_in(subset, "No Such Template"), None);
        assert_eq!(template_by_name_in(subset, ""), None);
        assert_eq!(template_by_name_in(subset, "   "), None);
        assert_eq!(template_by_name_in(&[], "YouTube Intro"), None);
    }

    // -- categories and pill counts ------------------------------------------

    #[test]
    fn categories_cover_all_templates_and_counts_sum_to_nine() {
        // Every template sits in exactly one real pill category.
        for template in BUILTIN_TEMPLATES {
            assert_ne!(template.category, TemplateCategory::All, "{}", template.id);
            assert!(
                TemplateCategory::CATEGORIES.contains(&template.category),
                "{}",
                template.id
            );
        }
        // Every real category is populated.
        for category in TemplateCategory::CATEGORIES {
            assert!(count_for(category) > 0, "{:?} is empty", category);
        }

        // Pill counts from the data: TikTok 2, Instagram 3, YouTube 2,
        // General 2, All 9 — and the real pills sum to the `All` total.
        assert_eq!(count_for(TemplateCategory::All), 9);
        assert_eq!(count_for(TemplateCategory::TikTok), 2);
        assert_eq!(count_for(TemplateCategory::Instagram), 3);
        assert_eq!(count_for(TemplateCategory::YouTube), 2);
        assert_eq!(count_for(TemplateCategory::General), 2);
        let pill_sum: usize = TemplateCategory::CATEGORIES
            .iter()
            .map(|category| count_for(*category))
            .sum();
        assert_eq!(pill_sum, count_for(TemplateCategory::All));
        assert_eq!(pill_sum, BUILTIN_TEMPLATES.len());
    }

    #[test]
    fn category_counts_lists_all_pills_in_order() {
        assert_eq!(
            category_counts(),
            [
                (TemplateCategory::All, 9),
                (TemplateCategory::TikTok, 2),
                (TemplateCategory::Instagram, 3),
                (TemplateCategory::YouTube, 2),
                (TemplateCategory::General, 2),
            ]
        );
        assert_eq!(
            TemplateCategory::ALL_PILLS.map(|category| category.label()),
            ["All", "TikTok", "Instagram", "YouTube", "General"]
        );
    }

    #[test]
    fn filtered_templates_partition_the_list() {
        assert_eq!(filtered_templates(TemplateCategory::All).len(), 9);
        let mut seen: Vec<&str> = Vec::new();
        for category in TemplateCategory::CATEGORIES {
            let filtered = filtered_templates(category);
            assert_eq!(filtered.len(), count_for(category), "{category:?}");
            for template in filtered {
                assert_eq!(template.category, category);
                assert!(!seen.contains(&template.id), "duplicate {}", template.id);
                seen.push(template.id);
            }
        }
        assert_eq!(seen.len(), BUILTIN_TEMPLATES.len());
        // Order is preserved within a filter.
        let names: Vec<&str> = filtered_templates(TemplateCategory::Instagram)
            .iter()
            .map(|template| template.name)
            .collect();
        assert_eq!(names, ["Instagram Reel", "Quote Card", "Countdown Timer"]);
    }

    #[test]
    fn templates_in_category_preserves_input_order_and_matches_builtins() {
        // Expected ids are computed from the catalog itself (in
        // BUILTIN_TEMPLATES order) rather than pinned counts, so a
        // catalog addition does not brittle-fail this test; the exact
        // catalog contents are pinned by the data-integrity tests.
        for category in TemplateCategory::CATEGORIES {
            let expected: Vec<&str> = BUILTIN_TEMPLATES
                .iter()
                .filter(|template| template.category == category)
                .map(|template| template.id)
                .collect();
            assert!(!expected.is_empty(), "{category:?} has no built-ins");
            let actual: Vec<&str> = templates_in_category(BUILTIN_TEMPLATES, category)
                .iter()
                .map(|template| template.id)
                .collect();
            assert_eq!(actual, expected, "{category:?}");
        }
        // `All` is the matches-everything filter (as in `count_for` /
        // `filtered_templates`), not an empty result.
        assert_eq!(
            templates_in_category(BUILTIN_TEMPLATES, TemplateCategory::All).len(),
            BUILTIN_TEMPLATES.len()
        );
        // Arbitrary slice: the caller's input order (here reversed
        // catalog order) is preserved, not catalog order.
        let reversed: Vec<TemplateSpec> = BUILTIN_TEMPLATES.iter().rev().copied().collect();
        let expected: Vec<&str> = reversed
            .iter()
            .filter(|template| template.category == TemplateCategory::Instagram)
            .map(|template| template.id)
            .collect();
        let actual: Vec<&str> = templates_in_category(&reversed, TemplateCategory::Instagram)
            .iter()
            .map(|template| template.id)
            .collect();
        assert_eq!(actual, expected);
        assert!(templates_in_category(&[], TemplateCategory::TikTok).is_empty());
    }

    #[test]
    fn template_category_counts_sums_to_catalog_and_omits_zero_categories() {
        let counts = template_category_counts(BUILTIN_TEMPLATES);
        // No `All` entry and no zero-count entries, in pill order:
        // exactly the real categories the catalog uses.
        assert!(counts.iter().all(|(_, count)| *count > 0));
        assert!(!counts
            .iter()
            .any(|(category, _)| *category == TemplateCategory::All));
        let categories: Vec<TemplateCategory> =
            counts.iter().map(|(category, _)| *category).collect();
        let expected_categories: Vec<TemplateCategory> = TemplateCategory::CATEGORIES
            .iter()
            .copied()
            .filter(|category| {
                BUILTIN_TEMPLATES
                    .iter()
                    .any(|template| template.category == *category)
            })
            .collect();
        assert_eq!(categories, expected_categories);
        // Each listed count matches the catalog (computed here, not
        // pinned), agrees with the by-category selection, and the
        // counts together cover every built-in.
        for (category, count) in &counts {
            let catalog_count = BUILTIN_TEMPLATES
                .iter()
                .filter(|template| template.category == *category)
                .count();
            assert_eq!(*count, catalog_count, "{category:?}");
            assert!(*count > 0, "{category:?}");
            assert_eq!(
                *count,
                templates_in_category(BUILTIN_TEMPLATES, *category).len(),
                "{category:?}"
            );
        }
        assert_eq!(
            counts.iter().map(|(_, count)| *count).sum::<usize>(),
            BUILTIN_TEMPLATES.len()
        );
        // Every category used by a built-in is present in the counts.
        for template in BUILTIN_TEMPLATES {
            assert!(
                counts
                    .iter()
                    .any(|(category, _)| *category == template.category),
                "{} ({:?}) missing from counts",
                template.id,
                template.category
            );
        }

        // Empty input: no entries at all (zero counts are omitted,
        // not listed).
        assert!(template_category_counts(&[]).is_empty());

        // Custom slice: only represented categories appear, in pill
        // order regardless of input order (General precedes TikTok in
        // the input but follows it in pill order), and the
        // unrepresented categories are omitted rather than zero.
        let general = *spec("builtin-lower-third");
        let tiktok = *spec("builtin-tiktok-promo");
        let custom = vec![general, tiktok, tiktok];
        assert_eq!(
            template_category_counts(&custom),
            [
                (TemplateCategory::TikTok, 2),
                (TemplateCategory::General, 1),
            ]
        );
    }

    // -- query filtering (filter_templates / search_templates) ------------------

    fn filtered_ids<'a>(templates: &[&'a TemplateSpec]) -> Vec<&'a str> {
        templates.iter().map(|template| template.id).collect()
    }

    #[test]
    fn filter_templates_matches_name_description_tag_and_id() {
        // Name substring (including a multi-word phrase, matched as
        // one substring against the lowercased name).
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "lower third", None)),
            ["builtin-lower-third"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "youtube intro", None)),
            ["builtin-youtube-intro"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "promo", None)),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        // Description-only terms (absent from every name/id/tag).
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "logo", None)),
            ["builtin-youtube-intro"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "call-to-action", None)),
            ["builtin-tiktok-promo"]
        );
        // Tag-only terms (absent from every name/description/id).
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "ecommerce", None)),
            ["builtin-product-promo"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "memories", None)),
            ["builtin-slideshow"]
        );
        // Id-only terms (absent from every name/description/tag).
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "builtin-quote-card", None)),
            ["builtin-quote-card"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "builtin-product", None)),
            ["builtin-product-promo"]
        );
    }

    #[test]
    fn filter_templates_matches_category_label_and_source_category() {
        // Category-only terms: no built-in General template carries
        // "general" in its name/description/id/tags, so these hits
        // come from the category pill label alone.
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "general", None)),
            ["builtin-lower-third", "builtin-slideshow"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "GENERAL", None)),
            ["builtin-lower-third", "builtin-slideshow"]
        );

        // Isolated custom spec: name/description/id/tags carry none
        // of the needle, so label and raw source-category matching
        // are the only routes to a hit (and a different category
        // word does not hit).
        let mut custom = *spec("builtin-quote-card");
        custom.id = "custom-plain";
        custom.name = "Plain";
        custom.description = "Plain description";
        custom.tags = &["plain"];
        custom.category = TemplateCategory::General;
        custom.source_category = "misc-source";
        let templates = [custom];

        assert_eq!(
            filtered_ids(&filter_templates(&templates, "general", None)),
            ["custom-plain"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(&templates, "misc-source", None)),
            ["custom-plain"]
        );
        assert!(filter_templates(&templates, "tiktok", None).is_empty());
        // The pill restriction still applies on top of category text.
        assert!(filter_templates(
            BUILTIN_TEMPLATES,
            "general",
            Some(TemplateCategory::TikTok)
        )
        .is_empty());
    }

    #[test]
    fn filter_templates_is_case_insensitive_trimmed_and_blank_is_all() {
        let youtube = ["builtin-youtube-intro", "builtin-youtube-shorts"];
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "YOUTUBE", None)),
            youtube
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "yOuTuBe", None)),
            youtube
        );
        // Surrounding whitespace is trimmed before matching.
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "  promo\t", None)),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "PrOmO", None)),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        // Blank (empty or whitespace-only) queries match everything,
        // in BUILTIN_TEMPLATES order.
        let all_ids: Vec<&str> = BUILTIN_TEMPLATES.iter().map(|template| template.id).collect();
        assert_eq!(all_ids.len(), 9);
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "", None)),
            all_ids
        );
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "  \t ", None)),
            all_ids
        );
    }

    #[test]
    fn filter_templates_no_match_and_empty_input_are_empty() {
        assert!(filter_templates(BUILTIN_TEMPLATES, "zzzqqq", None).is_empty());
        assert!(
            filter_templates(BUILTIN_TEMPLATES, "zzzqqq", Some(TemplateCategory::TikTok))
                .is_empty()
        );
        assert!(filter_templates(&[], "promo", None).is_empty());
        assert!(filter_templates(&[], "", None).is_empty());
    }

    #[test]
    fn filter_templates_category_combinations() {
        let promos = ["builtin-tiktok-promo", "builtin-product-promo"];
        // None and Some(All) are both "no category restriction".
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "promo", None)),
            promos
        );
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "promo",
                Some(TemplateCategory::All)
            )),
            promos
        );
        // Query + matching category keeps the hits; a different
        // category drops them all.
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "promo",
                Some(TemplateCategory::TikTok)
            )),
            promos
        );
        assert!(filter_templates(
            BUILTIN_TEMPLATES,
            "promo",
            Some(TemplateCategory::YouTube)
        )
        .is_empty());
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "youtube",
                Some(TemplateCategory::YouTube)
            )),
            ["builtin-youtube-intro", "builtin-youtube-shorts"]
        );
        assert!(filter_templates(
            BUILTIN_TEMPLATES,
            "youtube",
            Some(TemplateCategory::TikTok)
        )
        .is_empty());
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "vertical",
                Some(TemplateCategory::TikTok)
            )),
            ["builtin-tiktok-promo"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "vertical",
                Some(TemplateCategory::Instagram)
            )),
            ["builtin-instagram-reel"]
        );
        // Blank query + category is exactly the pill filter.
        assert_eq!(
            filtered_ids(&filter_templates(
                BUILTIN_TEMPLATES,
                "",
                Some(TemplateCategory::Instagram)
            )),
            [
                "builtin-instagram-reel",
                "builtin-quote-card",
                "builtin-countdown"
            ]
        );
        for category in TemplateCategory::CATEGORIES {
            assert_eq!(
                filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "  ", Some(category))),
                filtered_ids(&filtered_templates(category)),
                "{category:?}"
            );
        }
    }

    #[test]
    fn filter_templates_preserves_input_order() {
        // Stable builtin order, never relevance order: "vertical"
        // hits a TikTok promo, an Instagram reel and a YouTube
        // short (via description/tags), returned in builtin order.
        assert_eq!(
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "vertical", None)),
            [
                "builtin-tiktok-promo",
                "builtin-instagram-reel",
                "builtin-youtube-shorts"
            ]
        );
        // The preserved order is the caller's slice order, not a
        // builtin re-sort: a reversed slice filters reversed.
        let mut reversed: Vec<TemplateSpec> = BUILTIN_TEMPLATES.to_vec();
        reversed.reverse();
        assert_eq!(
            filtered_ids(&filter_templates(&reversed, "youtube", None)),
            ["builtin-youtube-shorts", "builtin-youtube-intro"]
        );
    }

    #[test]
    fn search_templates_is_filter_templates_over_the_builtins() {
        assert_eq!(
            filtered_ids(&search_templates("promo")),
            filtered_ids(&filter_templates(BUILTIN_TEMPLATES, "promo", None))
        );
        assert_eq!(
            filtered_ids(&search_templates("promo")),
            ["builtin-tiktok-promo", "builtin-product-promo"]
        );
        // Case-insensitive tag match through the convenience fn.
        assert_eq!(
            filtered_ids(&search_templates("ECOMMERCE")),
            ["builtin-product-promo"]
        );
        assert_eq!(search_templates("").len(), BUILTIN_TEMPLATES.len());
        assert_eq!(search_templates("   ").len(), BUILTIN_TEMPLATES.len());
        assert!(search_templates("zzzqqq").is_empty());
    }

    #[test]
    fn filter_templates_unicode_lowercases_query_and_fields() {
        let mut custom = *spec("builtin-quote-card");
        custom.id = "custom-apfel";
        custom.name = "Äpfel Promo";
        custom.description = "Plain description";
        custom.tags = &["plain"];
        custom.category = TemplateCategory::General;
        let templates = [custom];

        // Full Unicode lowercasing (not ASCII-only): "Ä" folds to "ä".
        assert_eq!(
            filtered_ids(&filter_templates(&templates, "äpfel", None)),
            ["custom-apfel"]
        );
        assert_eq!(
            filtered_ids(&filter_templates(&templates, "ÄPFEL", None)),
            ["custom-apfel"]
        );
        assert!(filter_templates(&templates, "birne", None).is_empty());
    }

    #[test]
    fn source_category_mapping_agrees_with_each_template() {
        for template in BUILTIN_TEMPLATES {
            assert_eq!(
                gallery_category_for_source(template.source_category),
                template.category,
                "{} (source category {:?})",
                template.id,
                template.source_category
            );
        }
        // The mapping itself, mirroring CategoryTabs.
        assert_eq!(gallery_category_for_source("tiktok"), TemplateCategory::TikTok);
        assert_eq!(
            gallery_category_for_source("instagram"),
            TemplateCategory::Instagram
        );
        assert_eq!(
            gallery_category_for_source("instagram-reels"),
            TemplateCategory::Instagram
        );
        assert_eq!(
            gallery_category_for_source("youtube"),
            TemplateCategory::YouTube
        );
        assert_eq!(
            gallery_category_for_source("youtube-shorts"),
            TemplateCategory::YouTube
        );
        assert_eq!(
            gallery_category_for_source("lower-third"),
            TemplateCategory::General
        );
        assert_eq!(
            gallery_category_for_source("slideshow"),
            TemplateCategory::General
        );
        assert_eq!(gallery_category_for_source("custom"), TemplateCategory::General);
    }

    #[test]
    fn matches_semantics() {
        assert!(TemplateCategory::All.matches(TemplateCategory::TikTok));
        assert!(TemplateCategory::TikTok.matches(TemplateCategory::TikTok));
        assert!(!TemplateCategory::TikTok.matches(TemplateCategory::YouTube));
        assert!(!TemplateCategory::TikTok.is_all());
        assert!(TemplateCategory::default().is_all());
    }

    // -- initials and gradients ------------------------------------------------

    #[test]
    fn initials_match_web_initials_for() {
        let expected = [
            ("builtin-youtube-intro", "YI"),
            ("builtin-tiktok-promo", "TP"),
            ("builtin-lower-third", "LT"),
            ("builtin-slideshow", "PS"),
            ("builtin-instagram-reel", "IR"),
            ("builtin-youtube-shorts", "YS"),
            ("builtin-quote-card", "QC"),
            ("builtin-product-promo", "PP"),
            ("builtin-countdown", "CT"),
        ];
        for (id, initials) in expected {
            let template = spec(id);
            assert_eq!(template.initials, initials, "{id}");
            assert_eq!(initials_for(template.name, template.id), initials, "{id}");
        }
        // Fallbacks, mirroring TemplateThumb.tsx.
        assert_eq!(initials_for("YouTube Intro", "builtin-youtube-intro"), "YI");
        assert_eq!(initials_for("Solo", "builtin-solo"), "S");
        assert_eq!(initials_for("  !!  ", "builtin-x"), "B");
        assert_eq!(initials_for("", ""), "?");
    }

    #[test]
    fn gradient_stops_are_the_template_thumb_hues() {
        // YouTube Intro: base hue 4 (youtube) rotated by the id hash to
        // hsl(8 68% 44%) -> hsl(113 72% 30%).
        let intro = spec("builtin-youtube-intro");
        assert_eq!(intro.from_color, [188, 56, 36]);
        assert_eq!(intro.to_color, [34, 132, 21]);
        // TikTok Promo: base hue 190 (tiktok) -> hsl(173) -> hsl(233).
        let tiktok = spec("builtin-tiktok-promo");
        assert_eq!(tiktok.from_color, [36, 188, 171]);
        assert_eq!(tiktok.to_color, [21, 34, 132]);
        assert_eq!(
            intro.from_color32(),
            Color32::from_rgb(188, 56, 36)
        );
        assert_eq!(tiktok.to_color32(), Color32::from_rgb(21, 34, 132));

        // Every template has a real gradient (distinct stops) and no two
        // templates share the same stop pair.
        for (index, template) in BUILTIN_TEMPLATES.iter().enumerate() {
            assert_ne!(template.from_color, template.to_color, "{}", template.id);
            for other in &BUILTIN_TEMPLATES[index + 1..] {
                assert_ne!(
                    (template.from_color, template.to_color),
                    (other.from_color, other.to_color),
                    "{} vs {}",
                    template.id,
                    other.id
                );
            }
        }
    }

    #[test]
    fn gradient_color_at_interpolates_and_clamps() {
        let from = [0, 100, 200];
        let to = [100, 200, 40];
        assert_eq!(gradient_color_at(from, to, 0.0), Color32::from_rgb(0, 100, 200));
        assert_eq!(gradient_color_at(from, to, 1.0), Color32::from_rgb(100, 200, 40));
        assert_eq!(gradient_color_at(from, to, 0.5), Color32::from_rgb(50, 150, 120));
        assert_eq!(gradient_color_at(from, to, -1.0), Color32::from_rgb(0, 100, 200));
        assert_eq!(gradient_color_at(from, to, 2.0), Color32::from_rgb(100, 200, 40));
    }

    #[test]
    fn diagonal_clip_cuts_the_corners() {
        let origin = Pos2::new(0.0, 0.0);
        let square = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
            Pos2::new(10.0, 10.0),
            Pos2::new(0.0, 10.0),
        ];
        // Keeping everything leaves the square untouched.
        assert_eq!(clip_diagonal(square.clone(), origin, 100.0, true).len(), 4);
        // x + y <= 5 keeps the top-left triangle. (Limit 10 would pass
        // exactly through the (10, 0) / (0, 10) corners, yielding
        // duplicate boundary vertices instead of a clean triangle.)
        let kept = clip_diagonal(square.clone(), origin, 5.0, true);
        assert_eq!(kept.len(), 3);
        assert!(kept.contains(&Pos2::new(0.0, 0.0)));
        // The opposite half-plane is the complementary pentagon.
        let rest = clip_diagonal(square, origin, 5.0, false);
        assert_eq!(rest.len(), 5);
        assert!(clip_diagonal(Vec::new(), origin, 10.0, true).is_empty());
    }

    #[test]
    fn template_thumb_aspect_rect_fits_slot_preserving_aspect() {
        // T2958 (T2903 S3): (template_w, template_h, slot_size,
        // expected_size). The fit is the largest rect with the
        // template's proportions inside the slot, centred in it;
        // degenerate template dims fall back to 16:9.
        let cases: [(i64, i64, [f32; 2], [f32; 2]); 12] = [
            // Square slot, height-limited (vertical) / width-limited.
            (1080, 1920, [200.0, 200.0], [112.5, 200.0]),
            (1920, 1080, [200.0, 200.0], [200.0, 112.5]),
            (1080, 1080, [200.0, 200.0], [200.0, 200.0]),
            // Degenerate dims -> the 16:9 fallback, never empty.
            (0, 1080, [200.0, 200.0], [200.0, 112.5]),
            (1080, 0, [200.0, 200.0], [200.0, 112.5]),
            (0, 0, [200.0, 200.0], [200.0, 112.5]),
            (-1920, 1080, [200.0, 200.0], [200.0, 112.5]),
            (1920, -1080, [200.0, 200.0], [200.0, 112.5]),
            // Tall slot, width-limited for every aspect.
            (1080, 1920, [100.0, 400.0], [100.0, 177.77778]),
            (1920, 1080, [100.0, 400.0], [100.0, 56.25]),
            (1080, 1080, [100.0, 400.0], [100.0, 100.0]),
            (0, 0, [100.0, 400.0], [100.0, 56.25]),
        ];
        for (template_w, template_h, slot_size, expected_size) in cases {
            let slot = Rect::from_min_size(
                Pos2::new(10.0, 20.0),
                Vec2::new(slot_size[0], slot_size[1]),
            );
            let rect = template_thumb_aspect_rect(template_w, template_h, slot);
            let label = format!(
                "{template_w}x{template_h} in {}x{} slot",
                slot_size[0], slot_size[1]
            );
            assert!(
                (rect.width() - expected_size[0]).abs() < 0.001,
                "{label}: width {} != {}",
                rect.width(),
                expected_size[0]
            );
            assert!(
                (rect.height() - expected_size[1]).abs() < 0.001,
                "{label}: height {} != {}",
                rect.height(),
                expected_size[1]
            );
            // Centred in the slot and fully contained by it
            // (epsilon: 16:9 / 9:16 ratios are not exact in f32).
            assert!(
                (rect.center().x - slot.center().x).abs() < 0.001
                    && (rect.center().y - slot.center().y).abs() < 0.001,
                "{label}"
            );
            assert!(rect.min.x >= slot.min.x - 0.001, "{label}");
            assert!(rect.min.y >= slot.min.y - 0.001, "{label}");
            assert!(rect.max.x <= slot.max.x + 0.001, "{label}");
            assert!(rect.max.y <= slot.max.y + 0.001, "{label}");
        }

        // A degenerate slot yields a zero-size rect at its centre
        // (painting it draws nothing), for any template dims.
        for slot_size in [[0.0, 100.0], [100.0, 0.0], [0.0, 0.0], [-50.0, 100.0]] {
            let slot = Rect::from_min_size(
                Pos2::new(10.0, 20.0),
                Vec2::new(slot_size[0], slot_size[1]),
            );
            let rect = template_thumb_aspect_rect(1080, 1920, slot);
            assert_eq!(rect.size(), Vec2::ZERO, "slot {slot_size:?}");
            assert_eq!(rect.center(), slot.center(), "slot {slot_size:?}");
        }
    }

    #[test]
    fn template_thumb_rect_uses_each_builtins_aspect() {
        // T2958: the spec wrapper fits the spec's own dimensions, so
        // in a square slot vertical builtins paint tall, landscape
        // ones wide and the quote card square — the pre-T2958
        // always-16:9 stretch is gone.
        let slot = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(200.0, 200.0));
        let wide = [
            "builtin-youtube-intro",
            "builtin-lower-third",
            "builtin-slideshow",
        ];
        let tall = [
            "builtin-tiktok-promo",
            "builtin-instagram-reel",
            "builtin-youtube-shorts",
            "builtin-product-promo",
            "builtin-countdown",
        ];
        for id in wide {
            let rect = template_thumb_rect(spec(id), slot);
            assert!(rect.width() > rect.height(), "{id} should paint wide");
            assert!(
                (rect.width() / rect.height() - 16.0 / 9.0).abs() < 0.001,
                "{id}"
            );
            let (w, h) = spec(id).dimensions();
            assert_eq!(rect, template_thumb_aspect_rect(w, h, slot), "{id}");
        }
        for id in tall {
            let rect = template_thumb_rect(spec(id), slot);
            assert!(rect.height() > rect.width(), "{id} should paint tall");
            assert!(
                (rect.width() / rect.height() - 9.0 / 16.0).abs() < 0.001,
                "{id}"
            );
            let (w, h) = spec(id).dimensions();
            assert_eq!(rect, template_thumb_aspect_rect(w, h, slot), "{id}");
        }
        let square = template_thumb_rect(spec("builtin-quote-card"), slot);
        assert_eq!(square.width(), square.height());
        assert_eq!(square.size(), slot.size());
    }

    #[test]
    fn template_preview_thumb_slot_clamps_to_320x180_box() {
        // T3001: the preview modal's header slot is the 320x180 box
        // at any width at or above it (the modal's 420pt default
        // width included), shrinks proportionally (16:9) below it,
        // and is zero-size for a non-positive width; a non-finite
        // width falls back to the full box.
        assert_eq!(TEMPLATE_PREVIEW_THUMB_WIDTH, 320.0);
        assert_eq!(TEMPLATE_PREVIEW_THUMB_HEIGHT, 180.0);
        let cases: [(f32, [f32; 2]); 8] = [
            (420.0, [320.0, 180.0]),
            (320.0, [320.0, 180.0]),
            (10_000.0, [320.0, 180.0]),
            (200.0, [200.0, 112.5]),
            (160.0, [160.0, 90.0]),
            (0.0, [0.0, 0.0]),
            (-50.0, [0.0, 0.0]),
            (f32::INFINITY, [320.0, 180.0]),
        ];
        for (available_width, expected_size) in cases {
            let slot = template_preview_thumb_slot(available_width);
            assert!(
                (slot.x - expected_size[0]).abs() < 0.001
                    && (slot.y - expected_size[1]).abs() < 0.001,
                "available {available_width}: slot {slot:?}"
            );
        }
        assert_eq!(
            template_preview_thumb_slot(f32::NAN),
            Vec2::new(320.0, 180.0)
        );
    }

    #[test]
    fn template_preview_thumb_rect_uses_each_builtins_aspect_in_modal_slot() {
        // T3001, following the T2958 thumb-test pattern
        // (`template_thumb_rect_uses_each_builtins_aspect`): in the
        // modal's 320x180 slot, landscape builtins fill the slot,
        // vertical ones paint the height-limited 101.25x180
        // pillarbox and the quote card a 180x180 square — the
        // aspect-true rect `paint_template_thumbnail` paints in
        // the preview header.
        let slot = Rect::from_min_size(
            Pos2::new(0.0, 0.0),
            template_preview_thumb_slot(420.0),
        );
        assert_eq!(slot.size(), Vec2::new(320.0, 180.0));
        let wide = [
            "builtin-youtube-intro",
            "builtin-lower-third",
            "builtin-slideshow",
        ];
        let tall = [
            "builtin-tiktok-promo",
            "builtin-instagram-reel",
            "builtin-youtube-shorts",
            "builtin-product-promo",
            "builtin-countdown",
        ];
        for id in wide {
            let rect = template_thumb_rect(spec(id), slot);
            assert!(rect.width() > rect.height(), "{id} should paint wide");
            assert!(
                (rect.width() / rect.height() - 16.0 / 9.0).abs() < 0.001,
                "{id}"
            );
            assert!(
                (rect.width() - 320.0).abs() < 0.001
                    && (rect.height() - 180.0).abs() < 0.001,
                "{id} fills the modal slot: {rect:?}"
            );
            let (w, h) = spec(id).dimensions();
            assert_eq!(rect, template_thumb_aspect_rect(w, h, slot), "{id}");
        }
        for id in tall {
            let rect = template_thumb_rect(spec(id), slot);
            assert!(rect.height() > rect.width(), "{id} should paint tall");
            assert!(
                (rect.width() / rect.height() - 9.0 / 16.0).abs() < 0.001,
                "{id}"
            );
            // 9:16 in the 320x180 modal slot: height-limited, as in
            // the T2958 gallery smoke (101.25 x 180).
            assert!(
                (rect.width() - 101.25).abs() < 0.001
                    && (rect.height() - 180.0).abs() < 0.001,
                "{id} pillarboxes the modal slot: {rect:?}"
            );
            let (w, h) = spec(id).dimensions();
            assert_eq!(rect, template_thumb_aspect_rect(w, h, slot), "{id}");
        }
        let square = template_thumb_rect(spec("builtin-quote-card"), slot);
        assert_eq!(square.width(), square.height());
        assert_eq!(square.size(), Vec2::new(180.0, 180.0));
    }

    // -- formatting --------------------------------------------------------------

    #[test]
    fn duration_labels_match_web_format() {
        assert_eq!(format_duration_secs(5), "5s");
        assert_eq!(format_duration_secs(10), "10s");
        assert_eq!(format_duration_secs(59), "59s");
        assert_eq!(format_duration_secs(60), "1m");
        assert_eq!(format_duration_secs(65), "1m 5s");
        assert_eq!(format_duration_secs(120), "2m");
        assert_eq!(spec("builtin-youtube-shorts").duration_label(), "1m");
        assert_eq!(spec("builtin-slideshow").duration_label(), "30s");
    }

    #[test]
    fn template_total_duration_is_max_of_timeline_and_slot_ends() {
        // Built-ins: the timeline duration is the largest end (the
        // lower-third slots both end at 4.5s of its 5s timeline, the
        // intro slot ends at 9s of its 10s timeline).
        assert_eq!(template_total_duration(spec("builtin-lower-third")), 5.0);
        assert_eq!(template_total_duration(spec("builtin-youtube-intro")), 10.0);
        assert_eq!(template_total_duration(spec("builtin-slideshow")), 30.0);

        // A custom slot authored past the timeline duration extends
        // the total: 2.5s + 4.0s = 6.5s over a 5s timeline.
        let mut custom = *spec("builtin-lower-third");
        custom.text_slots = Box::leak(
            Vec::from([
                TemplateTextSlot {
                    placeholder_id: "late",
                    label: "Late",
                    default_text: "Late",
                    required: false,
                    start_time: 2.5,
                    duration: 4.0,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
                TemplateTextSlot {
                    placeholder_id: "early",
                    label: "Early",
                    default_text: "Early",
                    required: false,
                    start_time: 0.0,
                    duration: 1.0,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
            ])
            .into_boxed_slice(),
        );
        assert_eq!(template_total_duration(&custom), 6.5);
    }

    #[test]
    fn template_total_duration_empty_spec_and_sanitized_slots() {
        // Empty spec: no timeline duration and no slots.
        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.text_slots = &[];
        assert_eq!(template_total_duration(&empty), 0.0);

        // Negative/non-finite components contribute 0.0 each, so the
        // sanitized ends are 2.0 (NaN start), 4.0 (negative start),
        // 3.0 (negative duration) and 2.0 (infinite duration); the
        // maximum is 4.0 rather than a NaN/infinite total.
        let mut custom = empty;
        custom.text_slots = Box::leak(
            Vec::from([
                TemplateTextSlot {
                    placeholder_id: "nan-start",
                    label: "NaN Start",
                    default_text: "x",
                    required: false,
                    start_time: f64::NAN,
                    duration: 2.0,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
                TemplateTextSlot {
                    placeholder_id: "neg-start",
                    label: "Negative Start",
                    default_text: "x",
                    required: false,
                    start_time: -3.0,
                    duration: 4.0,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
                TemplateTextSlot {
                    placeholder_id: "neg-duration",
                    label: "Negative Duration",
                    default_text: "x",
                    required: false,
                    start_time: 3.0,
                    duration: -5.0,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
                TemplateTextSlot {
                    placeholder_id: "inf-duration",
                    label: "Infinite Duration",
                    default_text: "x",
                    required: false,
                    start_time: 2.0,
                    duration: f64::INFINITY,
                    position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                    fade: None,
                },
            ])
            .into_boxed_slice(),
        );
        assert_eq!(template_total_duration(&custom), 4.0);
    }

    #[test]
    fn template_total_duration_label_trims_point_zero_and_keeps_fraction() {
        // `{:.1}` with a trailing `.0` trimmed.
        assert_eq!(template_total_duration_label(spec("builtin-slideshow")), "30s");
        assert_eq!(template_total_duration_label(spec("builtin-lower-third")), "5s");
        // Always seconds, unlike `format_duration_secs` ("1m" at 60).
        assert_eq!(
            template_total_duration_label(spec("builtin-youtube-shorts")),
            "60s"
        );

        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.text_slots = &[];
        assert_eq!(template_total_duration_label(&empty), "0s");

        // A fractional slot end past the timeline keeps its decimal.
        let mut custom = empty;
        custom.text_slots = Box::leak(
            Vec::from([TemplateTextSlot {
                placeholder_id: "late",
                label: "Late",
                default_text: "Late",
                required: false,
                start_time: 2.5,
                duration: 4.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                fade: None,
            }])
            .into_boxed_slice(),
        );
        assert_eq!(template_total_duration(&custom), 6.5);
        assert_eq!(template_total_duration_label(&custom), "6.5s");
    }

    #[test]
    fn template_text_slot_count_counts_builtin_text_slots() {
        // The slideshow's six placeholders are five photos plus one
        // caption text slot.
        assert!(template_text_slot_count(spec("builtin-slideshow")) > 0);
        assert_eq!(template_text_slot_count(spec("builtin-slideshow")), 1);
        assert!(template_has_text_slots(spec("builtin-slideshow")));
        assert_eq!(template_text_slot_count(spec("builtin-lower-third")), 2);
        assert_eq!(template_text_slot_count(spec("builtin-youtube-intro")), 1);
        assert_eq!(template_text_slot_count(spec("builtin-product-promo")), 3);

        // Every built-in has at least one text slot.
        for template in BUILTIN_TEMPLATES {
            assert!(template_text_slot_count(template) > 0, "{}", template.id);
            assert!(template_has_text_slots(template), "{}", template.id);
            assert_eq!(
                template_has_text_slots(template),
                template_text_slot_count(template) > 0,
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn template_text_slot_count_empty_custom_spec_is_zero() {
        // Empty spec: no text slots (mirrors the empty-spec fixtures in
        // the `template_total_duration` tests above).
        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.text_slots = &[];
        assert_eq!(template_text_slot_count(&empty), 0);
        assert!(!template_has_text_slots(&empty));
    }

    #[test]
    fn template_slot_count_is_text_plus_media_for_builtin_slideshow() {
        let slideshow = spec("builtin-slideshow");
        // Expected value derived from the catalog entry's fields, not
        // a literal: its 1 caption text slot plus its media slots.
        let expected = slideshow.text_slots.len() + slideshow.media_placeholder_count();
        assert_eq!(template_slot_count(slideshow), expected);
        assert_eq!(
            slideshow.text_slots.len(),
            template_text_slot_count(slideshow)
        );
        // For every built-in, text slots do not outnumber the
        // editable count, so the total is the placeholder count.
        for template in BUILTIN_TEMPLATES {
            assert_eq!(
                template_slot_count(template),
                template.text_slots.len() + template.media_placeholder_count(),
                "{}",
                template.id
            );
            assert_eq!(
                template_slot_count(template),
                template.placeholder_count,
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn template_slot_count_empty_custom_spec_is_zero() {
        // Empty spec: no text slots and no editable placeholders
        // (mirrors the empty-spec fixture in
        // `template_text_slot_count_empty_custom_spec_is_zero` above).
        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.placeholder_count = 0;
        empty.text_slots = &[];
        assert_eq!(template_slot_count(&empty), 0);
        assert_eq!(
            template_slot_count(&empty),
            empty.text_slots.len() + empty.media_placeholder_count()
        );
    }

    #[test]
    fn template_placeholder_ids_and_has_placeholder_match_builtin_slideshow() {
        // The slideshow's six placeholders are five photos (ids on
        // `media_slots`) plus one caption text slot.
        let slideshow = spec("builtin-slideshow");
        assert_eq!(template_placeholder_ids(slideshow), vec!["caption"]);
        assert!(template_has_placeholder(slideshow, "caption"));
        // Exact match only: case, surrounding whitespace and other ids
        // (and the empty string) do not match.
        assert!(!template_has_placeholder(slideshow, "Caption"));
        assert!(!template_has_placeholder(slideshow, " caption"));
        assert!(!template_has_placeholder(slideshow, "caption "));
        assert!(!template_has_placeholder(slideshow, "name"));
        assert!(!template_has_placeholder(slideshow, ""));

        // Ids come back in slot order for multi-slot templates.
        let lower_third = spec("builtin-lower-third");
        assert_eq!(template_placeholder_ids(lower_third), vec!["name", "title"]);
        assert!(template_has_placeholder(lower_third, "title"));

        // Every built-in: ids are exactly its text slots' placeholder
        // ids, and each one is found by `template_has_placeholder`.
        for template in BUILTIN_TEMPLATES {
            let expected: Vec<&str> = template
                .text_slots
                .iter()
                .map(|slot| slot.placeholder_id)
                .collect();
            assert_eq!(template_placeholder_ids(template), expected, "{}", template.id);
            assert_eq!(
                template_placeholder_ids(template).len(),
                template_text_slot_count(template),
                "{}",
                template.id
            );
            for id in template_placeholder_ids(template) {
                assert!(template_has_placeholder(template, id), "{}", template.id);
            }
        }
    }

    #[test]
    fn template_placeholder_ids_empty_custom_spec_is_empty() {
        // Empty spec: no text slots (mirrors the empty-spec fixture in
        // `template_text_slot_count_empty_custom_spec_is_zero` above).
        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.text_slots = &[];
        assert_eq!(template_placeholder_ids(&empty), Vec::<&'static str>::new());
        assert!(!template_has_placeholder(&empty, "caption"));
        assert!(!template_has_placeholder(&empty, ""));
    }

    #[test]
    fn template_placeholder_defaults_match_builtin_slideshow_caption() {
        // Derive the expected caption pair from the catalog spec
        // itself, so this stays correct if the authored copy changes.
        let slideshow = spec("builtin-slideshow");
        let caption = slideshow
            .text_slots
            .iter()
            .find(|slot| slot.placeholder_id == "caption")
            .expect("slideshow has a caption text slot");
        assert_eq!(
            template_placeholder_defaults(slideshow),
            vec![(caption.placeholder_id, caption.default_text)]
        );

        // Every built-in: pairs are exactly its text slots' ids and
        // default texts, in slot order.
        for template in BUILTIN_TEMPLATES {
            let expected: Vec<(&'static str, &'static str)> = template
                .text_slots
                .iter()
                .map(|slot| (slot.placeholder_id, slot.default_text))
                .collect();
            assert_eq!(
                template_placeholder_defaults(template),
                expected,
                "{}",
                template.id
            );
            assert_eq!(
                template_placeholder_defaults(template).len(),
                template_text_slot_count(template),
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn template_placeholder_defaults_empty_custom_spec_is_empty() {
        let mut empty = *spec("builtin-lower-third");
        empty.text_slots = &[];
        assert_eq!(
            template_placeholder_defaults(&empty),
            Vec::<(&'static str, &'static str)>::new()
        );
    }

    #[test]
    fn badges_and_tags_carry_web_data() {
        let intro = spec("builtin-youtube-intro");
        assert_eq!(intro.editable_label(), "1 editable");
        assert_eq!(intro.category_label(), "YouTube");
        assert_eq!(intro.tags.len(), 3);
        assert_eq!(intro.tags[0], "youtube");
        assert_eq!(intro.tags[2], "animated");
        assert_eq!(spec("builtin-lower-third").tags.len(), 4);
        assert_eq!(spec("builtin-countdown").category_label(), "Instagram");
        assert_eq!(spec("builtin-product-promo").category_label(), "TikTok");
        assert_eq!(spec("builtin-slideshow").category_label(), "General");
    }

    // -- state and action ----------------------------------------------------------

    #[test]
    fn state_defaults_to_all_and_selects_pills() {
        let mut state = TemplatesState::default();
        assert_eq!(state.filter, TemplateCategory::All);
        assert_eq!(state.filtered_count(), 9);
        assert_eq!(TemplatesState::new(), state);

        state.select(TemplateCategory::TikTok);
        assert_eq!(state.filter, TemplateCategory::TikTok);
        assert_eq!(state.filtered_count(), 2);

        let state = TemplatesState::with_filter(TemplateCategory::YouTube);
        assert_eq!(state.filtered_count(), 2);
        assert!(state.filter.matches(TemplateCategory::YouTube));
    }

    #[test]
    fn action_accessors() {
        let none = TemplatesAction::None;
        assert!(none.is_none());
        assert_eq!(none.template_id(), None);
        assert_eq!(TemplatesAction::default(), none);

        let use_template = TemplatesAction::UseTemplate("builtin-quote-card");
        assert!(!use_template.is_none());
        assert_eq!(use_template.template_id(), Some("builtin-quote-card"));
        assert_eq!(
            spec(use_template.template_id().expect("id")).name,
            "Quote Card"
        );
    }

    // -- stateful gallery wrapper (T988) --------------------------------------

    #[test]
    fn gallery_state_new_and_default_have_empty_query_and_all_filter() {
        let via_new = TemplatesGalleryState::new();
        let via_default = TemplatesGalleryState::default();
        assert_eq!(via_new, via_default);
        assert_eq!(via_new.query, "");
        assert_eq!(via_new.state, TemplatesState::new());
        assert_eq!(via_new.state, TemplatesState::default());
        assert_eq!(via_new.state.filter, TemplateCategory::All);
        assert_eq!(via_new.state.filtered_count(), 9);
    }

    #[test]
    fn gallery_stateful_render_preserves_query_and_filter() {
        // Headless smoke (the `ctx.run` pattern used by the
        // welcome.rs tests): no input events, so nothing is
        // clicked, but the delegating render must run and leave
        // the held query/filter untouched.
        let ctx = egui::Context::default();
        let mut gallery = TemplatesGalleryState::new();
        gallery.query = "promo".to_string();
        gallery.state.select(TemplateCategory::TikTok);

        // Sentinel proves the frame actually assigned the action.
        let mut action = TemplatesAction::UseTemplate("builtin-sentinel");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = show_templates_gallery_stateful(ui, &mut gallery);
            });
        });

        assert_eq!(action, TemplatesAction::None);
        assert_eq!(gallery.query, "promo");
        assert_eq!(gallery.state.filter, TemplateCategory::TikTok);
    }

    #[test]
    fn gallery_with_search_internal_row_visible_and_hidden_modes_smoke() {
        // T3003 headless smoke for both search-row modes (the
        // `ctx.run` pattern above): the visible mode is the
        // standalone/editor form — the plain
        // `show_templates_gallery_with_search` wrapper, which
        // forwards with `hide_internal_search_row: false` — and
        // the hidden mode is the welcome form, which paints its
        // own search field for the same query string.
        //
        // Present/absent probe: with no input events, the only
        // layout difference between the two `promo` renders is
        // the internal search row (label + text field + trailing
        // space), so the visible render must consume measurably
        // more vertical space (`next_widget_position` advance,
        // the measure `welcome.rs` uses for its consumed-above
        // gallery budget). The hidden-mode matcher binding is
        // probed the same way: hidden + `"promo"` (2 matching
        // builtins) must consume less height than hidden + `""`
        // (all 9), which only holds if the hidden render still
        // filters by the caller-owned query string it was handed.
        let run_mode = |hide_internal_search_row: bool, query_text: &str| {
            let ctx = egui::Context::default();
            let mut state = TemplatesState::new();
            let mut query = query_text.to_string();
            // Sentinel proves the frame actually assigned the action.
            let mut action = TemplatesAction::UseTemplate("builtin-sentinel");
            let mut height = 0.0_f32;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let start_y = ui.next_widget_position().y;
                    action = show_templates_gallery_with_search_visibility(
                        ui,
                        &mut state,
                        &mut query,
                        hide_internal_search_row,
                    );
                    height = ui.next_widget_position().y - start_y;
                });
            });
            (height, query, state.filter, action)
        };

        let (visible_height, visible_query, visible_filter, visible_action) =
            run_mode(false, "promo");
        let (hidden_height, hidden_query, hidden_filter, hidden_action) =
            run_mode(true, "promo");
        let (
            hidden_empty_height,
            hidden_empty_query,
            hidden_empty_filter,
            hidden_empty_action,
        ) = run_mode(true, "");

        // No input events: nothing clicked, nothing mutated, in
        // either mode — the query string the matcher binds is the
        // caller's verbatim in both.
        for (label, query, filter, action) in [
            ("visible", &visible_query, visible_filter, visible_action),
            ("hidden", &hidden_query, hidden_filter, hidden_action),
            ("hidden-empty", &hidden_empty_query, hidden_empty_filter, hidden_empty_action),
        ] {
            assert_eq!(action, TemplatesAction::None, "{label} action");
            assert_eq!(filter, TemplateCategory::All, "{label} filter");
        }
        assert_eq!(visible_query, "promo");
        assert_eq!(hidden_query, "promo");
        assert_eq!(hidden_empty_query, "");

        assert!(visible_height > 0.0, "visible gallery height {visible_height}");
        assert!(hidden_height > 0.0, "hidden gallery height {hidden_height}");
        // Internal row present (standalone) vs absent (welcome):
        // the row plus its trailing 6pt space is the difference.
        assert!(
            visible_height > hidden_height + 10.0,
            "visible row must add height: visible={visible_height}, hidden={hidden_height}"
        );
        // Hidden mode still binds the query: filtering to the
        // `promo` matches paints fewer/shorter cards than the
        // blank query's full grid.
        assert!(
            filter_templates(BUILTIN_TEMPLATES, "promo", Some(TemplateCategory::All)).len() < 9
        );
        assert!(
            hidden_empty_height > hidden_height + 10.0,
            "hidden mode must still filter by query: empty={hidden_empty_height}, promo={hidden_height}"
        );
    }

    #[test]
    fn gallery_empty_search_label_table() {
        let cases: [(&str, Option<&str>); 7] = [
            ("", None),
            ("   \t\n  ", None),
            ("zzz-no-match", Some("No templates match \"zzz-no-match\"")),
            // Trimmed for display; case and internal spacing preserved.
            ("  Promo XYZ  ", Some("No templates match \"Promo XYZ\"")),
            ("you tube", Some("No templates match \"you tube\"")),
            ("café ☕", Some("No templates match \"café ☕\"")),
            ("a\"b", Some("No templates match \"a\"b\"")),
        ];
        for (query, expected) in cases {
            assert_eq!(
                gallery_empty_search_label(query).as_deref(),
                expected,
                "{query:?}"
            );
        }
        // The table's no-match query really matches nothing.
        assert!(filter_templates(BUILTIN_TEMPLATES, "zzz-no-match", Some(TemplateCategory::All)).is_empty());
    }

    #[test]
    fn gallery_grid_leading_space_table() {
        // T2909 (T2903 S1/N11): (available_width, columns, card_width,
        // gap, expected). The 280 px card width is the ceiling
        // `cell_width` is clamped to in `show_templates_gallery_inner`
        // (widths below it, where the unclamped cell already fills the
        // row, are the exact-fit cases); row width is
        // `card_width * columns + gap * (columns - 1)`.
        let cases: [(f32, usize, f32, f32, f32); 18] = [
            // Slack is halved: 1400 - (4*280 + 3*12) = 244 -> 122.
            (1400.0, 4, 280.0, 12.0, 122.0),
            // Odd slack halves exactly.
            (1157.0, 4, 280.0, 12.0, 0.5),
            // Exact fit: no leading space.
            (1156.0, 4, 280.0, 12.0, 0.0),
            (572.0, 2, 280.0, 12.0, 0.0),
            // Overflow (the clamped-minimum cell at a narrow width):
            // 0, never negative — the old left-packed layout.
            (1000.0, 4, 280.0, 12.0, 0.0),
            (500.0, 2, 280.0, 12.0, 0.0),
            (180.0, 1, 280.0, 12.0, 0.0),
            // Single column: no gap is counted.
            (300.0, 1, 280.0, 12.0, 10.0),
            // Zero gap is allowed.
            (1200.0, 4, 280.0, 0.0, 40.0),
            // Degenerate inputs all yield 0.
            (0.0, 4, 280.0, 12.0, 0.0),
            (-100.0, 4, 280.0, 12.0, 0.0),
            (1000.0, 0, 280.0, 12.0, 0.0),
            (1000.0, 4, 0.0, 12.0, 0.0),
            (1000.0, 4, -280.0, 12.0, 0.0),
            (1000.0, 4, 280.0, -12.0, 0.0),
            (f32::NAN, 4, 280.0, 12.0, 0.0),
            (f32::INFINITY, 4, 280.0, 12.0, 0.0),
            (1000.0, 4, f32::NAN, 12.0, 0.0),
        ];
        for (available_width, columns, card_width, gap, expected) in cases {
            assert_eq!(
                gallery_grid_leading_space(available_width, columns, card_width, gap),
                expected,
                "available={available_width}, columns={columns}, card_width={card_width}, gap={gap}"
            );
        }
    }

    #[test]
    fn template_thumbnail_render_smoke_paints_aspect_rects_and_gallery() {
        // T2958 headless smoke: painting a thumbnail for a vertical,
        // a landscape and the square builtin into the gallery's
        // 16:9 slot returns tall / full-slot / square rects
        // respectively, and a full gallery frame (All pill, so every
        // builtin's thumb paints through the new painter) runs
        // without clicking anything.
        let ctx = egui::Context::default();
        let slot = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(320.0, 180.0));
        let mut tall = Vec2::ZERO;
        let mut wide = Vec2::ZERO;
        let mut square = Vec2::ZERO;
        let mut gallery = TemplatesGalleryState::new();

        // Sentinel proves the frame actually assigned the action.
        let mut action = TemplatesAction::UseTemplate("builtin-sentinel");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                tall = paint_template_thumbnail(
                    ui.painter(),
                    spec("builtin-tiktok-promo"),
                    slot,
                )
                .size();
                wide = paint_template_thumbnail(
                    ui.painter(),
                    spec("builtin-youtube-intro"),
                    slot,
                )
                .size();
                square = paint_template_thumbnail(
                    ui.painter(),
                    spec("builtin-quote-card"),
                    slot,
                )
                .size();
                action = show_templates_gallery_stateful(ui, &mut gallery);
            });
        });

        // 9:16 in a 16:9 slot: height-limited, centred pillarbox.
        assert!((tall.x - 101.25).abs() < 0.001, "tall thumb {tall:?}");
        assert!((tall.y - 180.0).abs() < 0.001, "tall thumb {tall:?}");
        // 16:9 fills the slot, as before T2958 (epsilon: the ratio
        // is not exact in f32).
        assert!(
            (wide.x - 320.0).abs() < 0.001 && (wide.y - 180.0).abs() < 0.001,
            "wide thumb {wide:?}"
        );
        // 1:1 fills the slot height, square.
        assert_eq!(square, Vec2::new(180.0, 180.0));

        assert_eq!(action, TemplatesAction::None);
        assert_eq!(gallery.query, "");
        assert_eq!(gallery.state.filter, TemplateCategory::All);
    }

    #[test]
    fn gallery_stateful_render_with_no_matches_preserves_query_and_filter() {
        // Headless smoke for the empty-search branch: with no input
        // events nothing is clicked, so "Clear search" does not
        // fire and the held query/filter must survive untouched.
        let ctx = egui::Context::default();
        let mut gallery = TemplatesGalleryState::new();
        gallery.query = "zzz-no-match-xyz".to_string();
        gallery.state.select(TemplateCategory::TikTok);
        assert!(
            filter_templates(BUILTIN_TEMPLATES, &gallery.query, Some(gallery.state.filter))
                .is_empty()
        );
        assert_eq!(
            gallery_empty_search_label(&gallery.query).as_deref(),
            Some("No templates match \"zzz-no-match-xyz\"")
        );

        // Sentinel proves the frame actually assigned the action.
        let mut action = TemplatesAction::UseTemplate("builtin-sentinel");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = show_templates_gallery_stateful(ui, &mut gallery);
            });
        });

        assert_eq!(action, TemplatesAction::None);
        assert_eq!(gallery.query, "zzz-no-match-xyz");
        assert_eq!(gallery.state.filter, TemplateCategory::TikTok);
    }

    // -- apply_template (content instantiation) -------------------------------

    fn track(id: &str, track_type: model::TrackType, name: &str) -> model::Track {
        model::Track {
            id: id.to_string(),
            track_type,
            mode: Some("standard".to_string()),
            role: None,
            name: name.to_string(),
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

    /// Base file with deliberately non-template settings (640x480 at
    /// 24 fps, mono 44.1 kHz) and a 999s timeline, so tests can tell
    /// exactly what `apply_template` overwrites and what it preserves.
    fn base_project_file() -> model::ProjectFile {
        model::ProjectFile {
            version: model::SCHEMA_VERSION.to_string(),
            minimum_reader_version: None,
            capabilities: None,
            project: model::Project {
            linked_compositions: None,
                multicam_sources: Vec::new(),
                masks: Vec::new(),
                id: "base-project".to_string(),
                name: "Base Project".to_string(),
                created_at: 111,
                modified_at: 222,
                settings: model::ProjectSettings {
                    width: 640,
                    height: 480,
                    frame_rate: 24.0,
                    sample_rate: 44_100,
                    channels: 1,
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
                        track("video-1", model::TrackType::Video, "Video 1"),
                        track("audio-1", model::TrackType::Audio, "Audio 1"),
                    ],
                    subtitles: Vec::new(),
                    duration: 999.0,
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
            },
            extra: BTreeMap::new(),
        }
    }

    fn video_track(file: &model::ProjectFile) -> &model::Track {
        file.project
            .timeline
            .tracks
            .iter()
            .find(|track| track.track_type == model::TrackType::Video)
            .expect("a video track")
    }

    fn text_clips(file: &model::ProjectFile) -> &[model::TextClip] {
        file.project
            .text_clips
            .as_deref()
            .expect("template text clips")
    }

    #[test]
    fn apply_template_sets_dimensions_from_template_aspect() {
        // (id, width, height, aspect label) from the web templates'
        // `settings` in template-engine.ts.
        let expected = [
            ("builtin-youtube-intro", 1920, 1080, "16:9"),
            ("builtin-tiktok-promo", 1080, 1920, "9:16"),
            ("builtin-lower-third", 1920, 1080, "16:9"),
            ("builtin-slideshow", 1920, 1080, "16:9"),
            ("builtin-instagram-reel", 1080, 1920, "9:16"),
            ("builtin-youtube-shorts", 1080, 1920, "9:16"),
            ("builtin-quote-card", 1080, 1080, "1:1"),
            ("builtin-product-promo", 1080, 1920, "9:16"),
            ("builtin-countdown", 1080, 1920, "9:16"),
        ];
        assert_eq!(expected.len(), BUILTIN_TEMPLATES.len());
        for (id, width, height, aspect) in expected {
            let template = spec(id);
            assert_eq!(template.dimensions(), (width, height), "{id}");
            assert_eq!(template.aspect_label(), aspect, "{id}");

            let applied = apply_template(template, base_project_file());
            assert_eq!(applied.project.settings.width, width, "{id}");
            assert_eq!(applied.project.settings.height, height, "{id}");
        }
    }

    #[test]
    fn apply_template_infers_aspect_for_custom_specs() {
        let mut custom = *spec("builtin-quote-card");
        custom.id = "custom-vertical";
        custom.category = TemplateCategory::General;
        custom.source_category = "custom";
        custom.tags = &["custom"];
        custom.description = "A vertical thing";
        assert_eq!(custom.project_format(), ProjectFormat::Vertical);
        assert_eq!(custom.dimensions(), (1080, 1920));

        custom.tags = &["square"];
        custom.description = "A thing";
        assert_eq!(custom.project_format(), ProjectFormat::Square);

        custom.tags = &["custom"];
        custom.source_category = "tiktok";
        custom.description = "A thing";
        assert_eq!(custom.project_format(), ProjectFormat::Vertical);

        // Reset the id as well: the earlier "custom-vertical" would
        // still match the vertical marker in `inferred_project_format`.
        custom.id = "custom-plain";
        custom.source_category = "custom";
        custom.description = "A plain thing";
        assert_eq!(custom.project_format(), ProjectFormat::Horizontal);
    }

    #[test]
    fn apply_template_creates_placeholder_clips_on_the_video_track() {
        let template = spec("builtin-slideshow");
        let applied = apply_template(template, base_project_file());
        let video = video_track(&applied);

        assert_eq!(video.id, "video-1");
        // Intentional content change: of the slideshow's 6 editable
        // slots, 5 are media (photos) and 1 is the caption copy slot,
        // which is now a real text clip (asserted below) instead of a
        // sixth video placeholder. The 5 media placeholders match the
        // web image clips exactly: 6s each from 0, 6, 12, 18, 24.
        assert_eq!(template.media_placeholder_count(), 5);
        assert_eq!(video.clips.len(), 5);
        assert_eq!(applied.project.timeline.duration, 30.0);

        for (index, clip) in video.clips.iter().enumerate() {
            // Clips tile the 30s timeline back to back, 6s each.
            assert_eq!(clip.track_id, video.id, "clip {index}");
            assert_eq!(clip.start_time, 6.0 * index as f64, "clip {index}");
            assert_eq!(clip.duration, 6.0, "clip {index}");
            assert_eq!(clip.in_point, 0.0, "clip {index}");
            assert_eq!(clip.out_point, 6.0, "clip {index}");
            // Names come from the template description.
            let expected_label =
                format!("{} (placeholder {})", template.description, index + 1);
            assert_eq!(clip.label.as_deref(), Some(expected_label.as_str()), "clip {index}");
            // Each clip references a placeholder media item of the
            // same name, sized to the template.
            let media = applied
                .project
                .media_library
                .items
                .iter()
                .find(|item| item.id == clip.media_id)
                .expect("placeholder media item");
            assert_eq!(media.name, clip.label.as_deref().expect("label"));
            // Slideshow photo slots keep their Image kind on the
            // derived placeholder items (not collapsed to Video).
            assert_eq!(media.media_type, model::MediaType::Image);
            assert_eq!(media.is_placeholder, Some(true));
            assert_eq!((media.metadata.width, media.metadata.height), (1920, 1080));
            assert_eq!(media.metadata.duration, 6.0);
        }

        // The sixth editable slot is the web caption copy slot.
        let caption = text_clips(&applied);
        assert_eq!(caption.len(), 1);
        assert_eq!(caption[0].text, "My Photo Album");
        assert_eq!((caption[0].start_time, caption[0].duration), (2.0, 26.0));
        assert_eq!(caption[0].track_id, "video-1");

        // No other track gained clips.
        for track in &applied.project.timeline.tracks {
            if track.track_type != model::TrackType::Video {
                assert!(track.clips.is_empty(), "{}", track.id);
            }
        }
    }

    #[test]
    fn apply_template_duration_comes_from_the_spec() {
        let template = spec("builtin-lower-third");
        let applied = apply_template(template, base_project_file());
        assert_eq!(applied.project.timeline.duration, 5.0);
        // Intentional content change: both lower-third slots are copy
        // slots now instantiated as text clips at the web timings
        // (name 0.5s + 4s, title 0.7s + 3.8s), so the video track gets
        // no placeholder clips instead of two 2.5s tiles.
        assert!(video_track(&applied).clips.is_empty());
        assert_eq!(
            text_clips(&applied)
                .iter()
                .map(|clip| (clip.start_time, clip.duration))
                .collect::<Vec<_>>(),
            [(0.5, 4.0), (0.7, 3.8)]
        );

        let template = spec("builtin-youtube-shorts");
        let applied = apply_template(template, base_project_file());
        assert_eq!(applied.project.timeline.duration, 60.0);
        // Likewise all-text: no 30s placeholder tiles; the title and
        // subscribe copy slots carry the web timings instead.
        assert!(video_track(&applied).clips.is_empty());
        assert_eq!(
            text_clips(&applied)
                .iter()
                .map(|clip| (clip.start_time, clip.duration))
                .collect::<Vec<_>>(),
            [(0.0, 5.0), (50.0, 10.0)]
        );
    }

    #[test]
    fn apply_template_preserves_the_rest_of_the_base_file() {
        let base = base_project_file();
        let audio_before = base.project.timeline.tracks[1].clone();
        let applied = apply_template(spec("builtin-tiktok-promo"), base);

        // Settings other than width/height/frame_rate survive
        // untouched; the frame rate now comes from the template's
        // stored fps (TikTok Promo: web settings.frameRate 30), not
        // the base's 24.
        assert_eq!(applied.project.settings.frame_rate, 30.0);
        assert_eq!(applied.project.settings.sample_rate, 44_100);
        assert_eq!(applied.project.settings.channels, 1);

        // Project identity, envelope and other tracks are preserved.
        assert_eq!(applied.version, model::SCHEMA_VERSION);
        assert_eq!(applied.project.id, "base-project");
        assert_eq!(applied.project.name, "Base Project");
        assert_eq!(applied.project.created_at, 111);
        assert_eq!(applied.project.modified_at, 222);
        assert_eq!(applied.project.timeline.tracks[1], audio_before);

        // No background is applied: `ProjectSettings` has no background
        // field and the spec's colours are thumbnail gradient stops,
        // so the timeline background colour stays as the base had it.
        assert_eq!(applied.project.timeline.layout_background_color, None);
    }

    #[test]
    fn apply_template_writes_template_fps_to_settings_and_media() {
        // Every builtin carries web frameRate 30 over the base's 24.
        for template in BUILTIN_TEMPLATES {
            let applied = apply_template(template, base_project_file());
            assert_eq!(applied.project.settings.frame_rate, 30.0, "{}", template.id);
        }

        // A custom fps wins, including in placeholder media metadata.
        let mut custom = *spec("builtin-slideshow");
        custom.fps = 25.0;
        let applied = apply_template(&custom, base_project_file());
        assert_eq!(applied.project.settings.frame_rate, 25.0);
        assert_eq!(applied.project.media_library.items.len(), 5);
        for item in &applied.project.media_library.items {
            assert_eq!(item.metadata.frame_rate, 25.0, "{}", item.id);
            assert_eq!(item.media_type, model::MediaType::Image, "{}", item.id);
        }

        // A non-finite or non-positive fps preserves the base rate.
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut custom = *spec("builtin-slideshow");
            custom.fps = bad;
            let applied = apply_template(&custom, base_project_file());
            assert_eq!(applied.project.settings.frame_rate, 24.0, "fps={bad}");
        }
    }

    #[test]
    fn apply_template_replaces_existing_video_clips() {
        let first = apply_template(spec("builtin-slideshow"), base_project_file());
        // Intentional content change: 5 media placeholders, not 6 —
        // the sixth slideshow slot is now the caption text clip.
        assert_eq!(video_track(&first).clips.len(), 5);

        let second_template = spec("builtin-countdown");
        let second = apply_template(second_template, first);
        // Intentional content change: countdown is all-copy (event,
        // date, swipe), so applying it clears the slideshow's video
        // placeholders and installs its three text clips instead of
        // three placeholder video clips.
        let clips = &video_track(&second).clips;
        assert!(clips.is_empty());
        let countdown_text: Vec<&model::TextClip> = text_clips(&second)
            .iter()
            .filter(|clip| clip.id.starts_with("builtin-countdown-text-"))
            .collect();
        assert_eq!(countdown_text.len(), second_template.text_slots.len());
        assert_eq!(
            countdown_text
                .iter()
                .map(|clip| clip.text.as_str())
                .collect::<Vec<_>>(),
            ["LAUNCH DAY", "January 20th", "Swipe Up for Details"]
        );
        // Preserve contract: the earlier template's caption text clip
        // is another source's entry and survives (like its orphaned
        // placeholder media items); only same-template clips replace.
        assert!(text_clips(&second)
            .iter()
            .any(|clip| clip.id == "builtin-slideshow-text-caption"));
        assert_eq!(second.project.timeline.duration, 10.0);
    }

    #[test]
    fn apply_template_is_pure_deterministic_and_idempotent() {
        let template = spec("builtin-instagram-reel");
        let base = base_project_file();

        let via_fn = apply_template(template, base.clone());
        let via_method = template.apply_template(base.clone());
        assert_eq!(via_fn, via_method);

        // Same inputs, same outputs; re-applying to the result is a
        // no-op (same clips, no duplicated placeholder media items).
        let reapplied = apply_template(template, via_fn.clone());
        assert_eq!(reapplied, via_fn);
        // Intentional content change: both reel slots are copy slots,
        // so there are no placeholder media items any more — the two
        // editable slots are the hook/CTA text clips, and re-applying
        // replaces them instead of duplicating them.
        assert_eq!(template.media_placeholder_count(), 0);
        assert_eq!(reapplied.project.media_library.items.len(), 0);
        assert_eq!(text_clips(&reapplied).len(), template.text_slots.len());
        assert_eq!(text_clips(&via_fn).len(), template.text_slots.len());

        // The base file itself was consumed, not mutated in place:
        // it still describes the un-applied project.
        assert_eq!(base.project.settings.width, 640);
        assert!(video_track(&base).clips.is_empty());
    }

    #[test]
    fn apply_template_handles_zero_placeholders_and_zero_duration() {
        let mut no_placeholders = *spec("builtin-countdown");
        no_placeholders.placeholder_count = 0;
        let applied = apply_template(&no_placeholders, base_project_file());
        assert_eq!(applied.project.settings.width, 1080);
        assert_eq!(applied.project.timeline.duration, 10.0);
        assert!(video_track(&applied).clips.is_empty());
        assert!(applied.project.media_library.items.is_empty());
        // Copy slots are independent of the media placeholder count:
        // zeroing `placeholder_count` still instantiates countdown's
        // three text clips at their authored timings.
        assert_eq!(text_clips(&applied).len(), 3);

        let mut zero_duration = *spec("builtin-youtube-intro");
        zero_duration.duration_secs = 0;
        zero_duration.placeholder_count = 2;
        let applied = apply_template(&zero_duration, base_project_file());
        assert_eq!(applied.project.timeline.duration, 0.0);
        // Intentional content change: of the two editable slots one is
        // the channel-name copy slot, leaving a single (zero-length)
        // media placeholder clip.
        let clips = &video_track(&applied).clips;
        assert_eq!(clips.len(), 1);
        assert!(clips
            .iter()
            .all(|clip| clip.duration == 0.0 && clip.start_time == 0.0 && clip.out_point == 0.0));
        assert_eq!(text_clips(&applied)[0].text, "Your Channel");
    }

    #[test]
    fn apply_template_creates_a_video_track_when_the_base_has_none() {
        let mut base = base_project_file();
        base.project
            .timeline
            .tracks
            .retain(|track| track.track_type != model::TrackType::Video);

        let applied = apply_template(spec("builtin-tiktok-promo"), base);
        let videos: Vec<&model::Track> = applied
            .project
            .timeline
            .tracks
            .iter()
            .filter(|track| track.track_type == model::TrackType::Video)
            .collect();
        assert_eq!(videos.len(), 1);
        // Intentional content change: TikTok Promo's only slot is the
        // CTA copy slot, so the created track carries no video clips;
        // the text clip is anchored to the created track instead.
        assert!(videos[0].clips.is_empty());
        assert_eq!(text_clips(&applied).len(), 1);
        assert_eq!(text_clips(&applied)[0].track_id, videos[0].id);
        assert_eq!(text_clips(&applied)[0].text, "Swipe Up!");
        // The audio track is still there.
        assert!(applied
            .project
            .timeline
            .tracks
            .iter()
            .any(|track| track.track_type == model::TrackType::Audio));
    }

    #[test]
    fn apply_template_uses_only_the_first_video_track() {
        let mut base = base_project_file();
        base.project
            .timeline
            .tracks
            .push(track("video-2", model::TrackType::Video, "Video 2"));

        let applied = apply_template(spec("builtin-youtube-intro"), base);
        let videos: Vec<&model::Track> = applied
            .project
            .timeline
            .tracks
            .iter()
            .filter(|track| track.track_type == model::TrackType::Video)
            .collect();
        assert_eq!(videos.len(), 2);
        // Intentional content change: YouTube Intro's only slot is the
        // channel-name copy slot — no video placeholder clips on either
        // track, and the text clip anchors to the first video track.
        assert!(videos[0].clips.is_empty());
        assert!(videos[1].clips.is_empty());
        assert_eq!(text_clips(&applied).len(), 1);
        assert_eq!(text_clips(&applied)[0].track_id, "video-1");
    }

    // -- real text-clip instantiation ------------------------------------------

    #[test]
    fn builtin_text_slots_partition_the_editable_counts() {
        // Web parity: every builtin's text placeholders are a subset of
        // its editable placeholders, authored inside its duration, and
        // only the slideshow has media slots (its five photos).
        for template in BUILTIN_TEMPLATES {
            assert!(
                template.text_slots.len() <= template.placeholder_count,
                "{}",
                template.id
            );
            for slot in template.text_slots {
                assert!(!slot.default_text.trim().is_empty(), "{}", template.id);
                assert!(
                    slot.start_time + slot.duration <= f64::from(template.duration_secs),
                    "{} slot {}",
                    template.id,
                    slot.placeholder_id
                );
            }
        }
        assert_eq!(spec("builtin-slideshow").media_placeholder_count(), 5);
        for template in BUILTIN_TEMPLATES.iter().filter(|t| t.id != "builtin-slideshow") {
            assert_eq!(template.media_placeholder_count(), 0, "{}", template.id);
            assert!(!template.text_slots.is_empty(), "{}", template.id);
        }
    }

    #[test]
    fn apply_template_creates_real_text_clips_with_web_copy_timing_and_style() {
        let applied = apply_template(spec("builtin-lower-third"), base_project_file());
        let clips = text_clips(&applied);
        assert_eq!(clips.len(), 2);

        let (name, title) = (&clips[0], &clips[1]);
        assert_eq!(name.id, "builtin-lower-third-text-name");
        assert_eq!(name.text, "John Smith");
        assert_eq!((name.start_time, name.duration), (0.5, 4.0));
        assert_eq!(name.track_id, "video-1");
        assert_eq!(name.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.15, y: 0.82 });

        assert_eq!(title.id, "builtin-lower-third-text-title");
        assert_eq!(title.text, "CEO, Company Inc.");
        assert_eq!((title.start_time, title.duration), (0.7, 3.8));
        assert_eq!(title.track_id, "video-1");
        assert_eq!(title.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.15, y: 0.88 });

        // Style mirrors the web `materializeTemplateText` defaults,
        // including its title-label font-size rule (32 vs 48) and its
        // default fade animation (preset "fade", ease-out, 0.5/0.3).
        for clip in clips {
            assert_eq!(clip.style.font_family, "Inter");
            assert_eq!(clip.style.font_weight, serde_json::json!(600));
            assert_eq!(clip.style.color, "#ffffff");
            assert_eq!(clip.style.text_align, "center");
            assert_eq!(
                clip.animation,
                Some(serde_json::json!({
                    "preset": "fade",
                    "params": { "easing": "ease-out" },
                    "inDuration": 0.5,
                    "outDuration": 0.3,
                }))
            );
            assert_eq!(
                clip.metadata,
                Some(serde_json::json!({ "wrapWidthRatio": 0.84 }))
            );
        }
        assert_eq!(name.style.font_size, 48.0);
        assert_eq!(title.style.font_size, 32.0);
    }

    #[test]
    fn apply_template_builtin_text_clips_carry_web_default_fade() {
        // Slot data (T2964, T2903 audit S4): every built-in text slot
        // carries the web `materializeTemplateText` default fade
        // (`template-project-content.ts:170-175`), and no built-in
        // media slot carries a fade (web timeline clips have none).
        assert!(TemplateFadeSpec::WEB_DEFAULT.is_valid());
        assert_eq!(
            TemplateFadeSpec::WEB_DEFAULT,
            TemplateFadeSpec { fade_in: 0.5, fade_out: 0.3 }
        );
        for template in BUILTIN_TEMPLATES {
            for slot in template.text_slots {
                assert_eq!(
                    slot.fade,
                    Some(TemplateFadeSpec::WEB_DEFAULT),
                    "{} slot {}",
                    template.id,
                    slot.placeholder_id
                );
            }
            for slot in template.media_slots {
                assert_eq!(slot.fade, None, "{} slot {}", template.id, slot.placeholder_id);
            }
            assert_eq!(template.media_fade_for(0), template.media_slots.first().and_then(|slot| slot.fade));
        }

        // The intro text clip materializes with the fade animation.
        let applied = apply_template(spec("builtin-youtube-intro"), base_project_file());
        let clips = text_clips(&applied);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, "builtin-youtube-intro-text-channel-name");
        assert_eq!(
            clips[0].animation,
            Some(serde_json::json!({
                "preset": "fade",
                "params": { "easing": "ease-out" },
                "inDuration": 0.5,
                "outDuration": 0.3,
            }))
        );

        // Built-in media placeholders stay fade-free (`Clip.fade`).
        let applied = apply_template(spec("builtin-slideshow"), base_project_file());
        assert_eq!(video_track(&applied).clips.len(), 5);
        assert!(video_track(&applied).clips.iter().all(|clip| clip.fade.is_none()));
    }

    #[test]
    fn apply_template_custom_fade_specs_carry_to_animation_and_clip_fade() {
        // A custom spec authoring its own fade durations: text slots
        // carry them to `TextClip.animation` in/out durations, media
        // slots to the typed `Clip.fade`.
        let mut custom = *spec("builtin-slideshow");
        let mut caption = spec("builtin-slideshow").text_slots[0].clone();
        caption.fade = Some(TemplateFadeSpec { fade_in: 1.25, fade_out: 0.75 });
        custom.text_slots = Box::leak(vec![caption].into_boxed_slice());
        let mut media: Vec<TemplateMediaSlot> = spec("builtin-slideshow").media_slots.to_vec();
        media[0].fade = Some(TemplateFadeSpec { fade_in: 0.4, fade_out: 0.2 });
        custom.media_slots = Box::leak(media.into_boxed_slice());

        let expected_animation = Some(serde_json::json!({
            "preset": "fade",
            "params": { "easing": "ease-out" },
            "inDuration": 1.25,
            "outDuration": 0.75,
        }));
        let expected_clip_fade = Some(model::ClipFade {
            fade_in: 0.4,
            fade_out: 0.2,
            origin: None,
            extra: BTreeMap::new(),
        });

        // Replace-style applier.
        let applied = apply_template(&custom, base_project_file());
        assert_eq!(text_clips(&applied)[0].animation, expected_animation);
        let clips = &video_track(&applied).clips;
        assert_eq!(clips[0].fade, expected_clip_fade);
        assert!(clips[1..].iter().all(|clip| clip.fade.is_none()));

        // Append-style applier carries the same fades.
        let mut project = base_project_file().project;
        apply_template_to_project(&custom, &mut project).expect("apply custom fade spec");
        let text = project.text_clips.as_deref().expect("appended text clips");
        assert_eq!(text[0].animation, expected_animation);
        let appended = project.timeline.tracks.last().expect("appended track");
        assert_eq!(appended.clips.len(), 5);
        assert_eq!(appended.clips[0].fade, expected_clip_fade);
        assert!(appended.clips[1..].iter().all(|clip| clip.fade.is_none()));

        // Customizing copy via the preview path keeps the fade spec
        // (slots are cloned, not rebuilt).
        let customized = apply_placeholder_values(
            &custom,
            &HashMap::from([("caption".to_string(), "New Caption".to_string())]),
        );
        assert_eq!(customized.text_slots[0].fade, custom.text_slots[0].fade);
        assert_eq!(customized.text_slots[0].default_text, "New Caption");
    }

    #[test]
    fn apply_template_absent_or_invalid_fade_leaves_clips_unchanged() {
        // Absent fade (`None` on the slots): no animation/fade keys
        // are emitted — exactly the pre-fade-carry output.
        let mut custom = *spec("builtin-lower-third");
        let slots: Vec<TemplateTextSlot> = custom
            .text_slots
            .iter()
            .map(|slot| {
                let mut slot = slot.clone();
                slot.fade = None;
                slot
            })
            .collect();
        custom.text_slots = Box::leak(slots.into_boxed_slice());
        let applied = apply_template(&custom, base_project_file());
        assert_eq!(text_clips(&applied).len(), 2);
        for clip in text_clips(&applied) {
            assert_eq!(clip.animation, None);
            let value = serde_json::to_value(clip).expect("serialize text clip");
            assert!(value.get("animation").is_none(), "no animation key: {value}");
        }

        // Invalid fade specs (non-finite/negative durations) drop
        // like absent ones, on both text and media clips.
        let mut custom = *spec("builtin-slideshow");
        let mut caption = spec("builtin-slideshow").text_slots[0].clone();
        caption.fade = Some(TemplateFadeSpec { fade_in: f64::NAN, fade_out: 0.3 });
        custom.text_slots = Box::leak(vec![caption].into_boxed_slice());
        let mut media: Vec<TemplateMediaSlot> = spec("builtin-slideshow").media_slots.to_vec();
        media[0].fade = Some(TemplateFadeSpec { fade_in: -0.5, fade_out: 0.2 });
        media[1].fade = Some(TemplateFadeSpec { fade_in: 0.4, fade_out: f64::INFINITY });
        custom.media_slots = Box::leak(media.into_boxed_slice());

        let applied = apply_template(&custom, base_project_file());
        assert_eq!(text_clips(&applied)[0].animation, None);
        for clip in &video_track(&applied).clips {
            assert_eq!(clip.fade, None);
            let value = serde_json::to_value(clip).expect("serialize clip");
            assert!(value.get("fade").is_none(), "no fade key: {value}");
        }
    }

    #[test]
    fn apply_template_fade_survives_json_round_trip() {
        // Built-in text fade plus a custom media-slot fade, through
        // `apply_template` -> serialize -> re-parse.
        let mut custom = *spec("builtin-slideshow");
        let mut media: Vec<TemplateMediaSlot> = spec("builtin-slideshow").media_slots.to_vec();
        media[0].fade = Some(TemplateFadeSpec { fade_in: 0.4, fade_out: 0.2 });
        custom.media_slots = Box::leak(media.into_boxed_slice());

        let applied = apply_template(&custom, base_project_file());
        let json = serde_json::to_string(&applied).expect("serialize applied file");
        // Wire spellings: text `inDuration`/`outDuration`, timeline
        // `fadeIn`/`fadeOut` (camelCase `ClipFade`).
        assert!(json.contains("\"preset\":\"fade\""), "{json}");
        assert!(json.contains("\"inDuration\":0.5"), "{json}");
        assert!(json.contains("\"outDuration\":0.3"), "{json}");
        assert!(json.contains("\"fadeIn\":0.4"), "{json}");
        assert!(json.contains("\"fadeOut\":0.2"), "{json}");

        let reparsed: model::ProjectFile =
            serde_json::from_str(&json).expect("re-parse applied file");
        assert_eq!(reparsed, applied);
        assert_eq!(
            text_clips(&reparsed)[0].animation,
            Some(serde_json::json!({
                "preset": "fade",
                "params": { "easing": "ease-out" },
                "inDuration": 0.5,
                "outDuration": 0.3,
            }))
        );
        assert_eq!(
            video_track(&reparsed).clips[0].fade,
            Some(model::ClipFade {
                fade_in: 0.4,
                fade_out: 0.2,
                origin: None,
                extra: BTreeMap::new(),
            })
        );
    }

    #[test]
    fn apply_template_no_copy_spec_keeps_placeholders_and_leaves_text_clips_untouched() {
        let mut no_copy = *spec("builtin-slideshow");
        no_copy.text_slots = &[];
        // Clear the explicit photo slots too: with them present the
        // explicit list (5) would be authoritative over the derived
        // count this fixture exercises (2 - 0 = 2 media placeholders).
        no_copy.media_slots = &[];
        no_copy.placeholder_count = 2;

        // On a fresh base: placeholders only, `textClips` stays absent.
        let applied = apply_template(&no_copy, base_project_file());
        assert!(applied.project.text_clips.is_none());
        let clips = &video_track(&applied).clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(
            clips
                .iter()
                .map(|clip| (clip.start_time, clip.duration))
                .collect::<Vec<_>>(),
            [(0.0, 15.0), (15.0, 15.0)]
        );
        assert_eq!(applied.project.media_library.items.len(), 2);

        // On a base that already has text clips: they are preserved
        // verbatim while the media placeholders are replaced.
        let with_text = apply_template(spec("builtin-lower-third"), base_project_file());
        let text_before = with_text.project.text_clips.clone();
        let reapplied = apply_template(&no_copy, with_text);
        assert_eq!(reapplied.project.text_clips, text_before);
        assert_eq!(video_track(&reapplied).clips.len(), 2);
    }

    #[test]
    fn apply_template_reapply_does_not_duplicate_text_clips() {
        let template = spec("builtin-lower-third");
        let once = apply_template(template, base_project_file());
        let twice = apply_template(template, once.clone());
        let thrice = apply_template(template, twice.clone());

        // Re-application replaces this template's text clips (by id)
        // instead of appending — the result is a fixed point.
        assert_eq!(twice, once);
        assert_eq!(thrice, once);
        let ids: Vec<&str> = text_clips(&thrice).iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "builtin-lower-third-text-name",
                "builtin-lower-third-text-title"
            ]
        );
    }

    // -- apply_template_to_project (append-only) --------------------------------

    /// Every track/clip/media/text id in `project`, for uniqueness checks.
    fn all_project_ids(project: &model::Project) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for track in &project.timeline.tracks {
            ids.push(track.id.clone());
            for clip in &track.clips {
                ids.push(clip.id.clone());
            }
        }
        for clip in project.text_clips.as_deref().unwrap_or(&[]) {
            ids.push(clip.id.clone());
        }
        for item in &project.media_library.items {
            ids.push(item.id.clone());
        }
        ids
    }

    fn assert_ids_unique(project: &model::Project) {
        let ids = all_project_ids(project);
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate ids in {ids:?}");
    }

    fn blank_text_slot() -> TemplateTextSlot {
        TemplateTextSlot {
            placeholder_id: "blank",
            label: "Blank",
            default_text: "   ",
            required: false,
            start_time: 0.0,
            duration: 1.0,
            position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
            fade: None,
        }
    }

    #[test]
    fn template_clip_count_counts_media_and_nonblank_text_slots() {
        // Slideshow: 5 media placeholders + 1 non-blank caption.
        assert_eq!(template_clip_count(spec("builtin-slideshow")), 6);
        // All-text builtins: no media, every copy slot counts.
        assert_eq!(template_clip_count(spec("builtin-lower-third")), 2);
        assert_eq!(template_clip_count(spec("builtin-countdown")), 3);

        // Blank copy slots do not count (mirroring `template_text_clips`).
        let blank = blank_text_slot();
        let mut blank_only = *spec("builtin-countdown");
        blank_only.placeholder_count = 1; // 1 slot - 1 text slot = 0 media
        blank_only.text_slots = Box::leak(vec![blank].into_boxed_slice());
        assert_eq!(template_clip_count(&blank_only), 0);

        // Copy slots outnumbering the editable count saturate media at 0.
        let mut saturated = *spec("builtin-countdown");
        saturated.placeholder_count = 1;
        assert_eq!(template_clip_count(&saturated), 3);

        let mut empty = *spec("builtin-countdown");
        empty.placeholder_count = 0;
        empty.text_slots = &[];
        assert_eq!(template_clip_count(&empty), 0);
    }

    #[test]
    fn apply_template_to_project_appends_track_clips_media_and_text() {
        let template = spec("builtin-slideshow");
        let mut project = base_project_file().project;
        project.timeline.duration = 5.0;
        let tracks_before = project.timeline.tracks.len();
        assert_eq!(template_clip_count(template), 6);

        let added = apply_template_to_project(template, &mut project)
            .expect("slideshow is not empty");
        assert_eq!(added, 6, "5 timeline clips + 1 text clip");

        // One new track appended at the end, named after the template.
        assert_eq!(project.timeline.tracks.len(), tracks_before + 1);
        let new_track = project.timeline.tracks.last().expect("appended track");
        assert_eq!(new_track.track_type, model::TrackType::Video);
        assert_eq!(new_track.name, "Photo Slideshow");
        assert_eq!(new_track.clips.len(), 5);
        for (index, clip) in new_track.clips.iter().enumerate() {
            assert_eq!(clip.track_id, new_track.id, "clip {index}");
            assert_eq!(clip.start_time, 6.0 * index as f64, "clip {index}");
            assert_eq!(clip.duration, 6.0, "clip {index}");
            // Reminted: never the deterministic original id.
            assert_ne!(
                clip.id,
                format!("{}-placeholder-{}", template.id, index + 1),
                "clip {index}"
            );
            assert!(clip.id.ends_with("-template"), "clip {index}: {}", clip.id);
            // The referenced placeholder media item was appended too.
            let media = project
                .media_library
                .items
                .iter()
                .find(|item| item.id == clip.media_id)
                .expect("placeholder media item");
            assert_eq!(media.name, clip.label.as_deref().expect("label"));
            // Photo slots keep their Image kind on the appended items.
            assert_eq!(media.media_type, model::MediaType::Image);
            assert_eq!((media.metadata.width, media.metadata.height), (1920, 1080));
            // Target settings preserved for the media metadata (the
            // append path does not overwrite settings with template fps).
            assert_eq!(media.metadata.frame_rate, 24.0);
        }
        assert_eq!(project.media_library.items.len(), 5);

        // The caption copy slot became a text clip anchored to the new
        // track, with a reminted id.
        let text_clips = project.text_clips.as_deref().expect("text clips");
        assert_eq!(text_clips.len(), 1);
        assert_eq!(text_clips[0].text, "My Photo Album");
        assert_eq!(text_clips[0].track_id, new_track.id);
        assert_ne!(text_clips[0].id, "builtin-slideshow-text-caption");
        assert!(text_clips[0].id.ends_with("-template"));

        // Append-only: existing tracks/settings preserved, duration
        // only raised to cover the template.
        assert_eq!(project.timeline.tracks[0].id, "video-1");
        assert_eq!(project.settings.width, 640);
        assert_eq!(project.settings.height, 480);
        assert_eq!(project.timeline.duration, 30.0);
        assert_ids_unique(&project);
    }

    #[test]
    fn apply_template_to_project_all_text_template_appends_track_and_text_clips() {
        let template = spec("builtin-lower-third");
        let mut project = base_project_file().project;
        let tracks_before = project.timeline.tracks.len();

        let added = apply_template_to_project(template, &mut project)
            .expect("lower third is not empty");
        assert_eq!(added, 2, "0 timeline clips + 2 text clips");
        assert_eq!(added, template_clip_count(template));
        assert!(project.media_library.items.is_empty());

        assert_eq!(project.timeline.tracks.len(), tracks_before + 1);
        let new_track = project.timeline.tracks.last().expect("appended track");
        assert_eq!(new_track.name, "Lower Third");
        assert!(new_track.clips.is_empty());

        let text_clips = project.text_clips.as_deref().expect("text clips");
        assert_eq!(text_clips.len(), 2);
        assert_eq!(text_clips[0].text, "John Smith");
        assert!(text_clips
            .iter()
            .all(|clip| clip.track_id == new_track.id));
        assert_ids_unique(&project);
    }

    #[test]
    fn apply_template_to_project_reapply_remints_ids_and_suffixes_name() {
        let template = spec("builtin-slideshow");
        let mut project = base_project_file().project;

        apply_template_to_project(template, &mut project).expect("first apply");
        let first_ids: BTreeSet<String> = all_project_ids(&project).into_iter().collect();
        let tracks_after_first = project.timeline.tracks.len();

        let added = apply_template_to_project(template, &mut project).expect("reapply");
        assert_eq!(added, 6);
        assert_eq!(project.timeline.tracks.len(), tracks_after_first + 1);

        // Second appended track: name suffix and `-template-2` ids,
        // disjoint from every id minted by the first apply.
        let second_track = project.timeline.tracks.last().expect("second track");
        assert_eq!(second_track.name, "Photo Slideshow (2)");
        assert!(second_track.id.ends_with("-template-2"), "{}", second_track.id);
        assert!(!first_ids.contains(&second_track.id));
        assert!(second_track
            .clips
            .iter()
            .all(|clip| clip.id.ends_with("-template-2") && !first_ids.contains(&clip.id)));
        // The second batch's media items and text clip are fresh too.
        assert!(second_track.clips.iter().all(|clip| project
            .media_library
            .items
            .iter()
            .any(|item| item.id == clip.media_id && !first_ids.contains(&item.id))));
        let text_clips = project.text_clips.as_deref().expect("text clips");
        assert_eq!(text_clips.len(), 2);
        assert!(text_clips[1].id.ends_with("-template-2"));
        assert!(!first_ids.contains(&text_clips[1].id));
        assert_ids_unique(&project);
    }

    #[test]
    fn apply_template_to_project_suffixes_colliding_track_names() {
        // "(2)" when the base name is taken, "(3)" once "(2)" is too.
        let mut project = base_project_file().project;
        project
            .timeline
            .tracks
            .push(track("existing-1", model::TrackType::Video, "Photo Slideshow"));
        project.timeline.tracks.push(track(
            "existing-2",
            model::TrackType::Video,
            "Photo Slideshow (2)",
        ));
        apply_template_to_project(spec("builtin-slideshow"), &mut project)
            .expect("apply with colliding names");
        let new_track = project.timeline.tracks.last().expect("appended track");
        assert_eq!(new_track.name, "Photo Slideshow (3)");
        assert_ids_unique(&project);

        // And the plain collision stops at "(2)".
        let mut project = base_project_file().project;
        project
            .timeline
            .tracks
            .push(track("existing-1", model::TrackType::Video, "Lower Third"));
        apply_template_to_project(spec("builtin-lower-third"), &mut project)
            .expect("apply with colliding name");
        assert_eq!(
            project.timeline.tracks.last().expect("appended track").name,
            "Lower Third (2)"
        );
    }

    #[test]
    fn apply_template_to_project_rejects_empty_template_without_mutating() {
        let mut empty = *spec("builtin-countdown");
        empty.placeholder_count = 0;
        empty.text_slots = &[];
        assert_eq!(template_clip_count(&empty), 0);

        let mut project = base_project_file().project;
        let before = project.clone();
        let error = apply_template_to_project(&empty, &mut project)
            .expect_err("empty template must be rejected");
        assert!(error.contains("empty"), "{error}");
        assert!(error.contains("builtin-countdown"), "{error}");
        assert_eq!(project, before, "failed apply must not mutate");

        // A template whose only slot is blank copy is empty too.
        let blank = blank_text_slot();
        let mut blank_only = *spec("builtin-countdown");
        blank_only.placeholder_count = 1;
        blank_only.text_slots = Box::leak(vec![blank].into_boxed_slice());
        assert_eq!(template_clip_count(&blank_only), 0);
        let error = apply_template_to_project(&blank_only, &mut project)
            .expect_err("blank-only template must be rejected");
        assert!(error.contains("empty"), "{error}");
        assert_eq!(project, before);
    }

    // -- template summaries and detail text ------------------------------------

    #[test]
    fn summary_for_slideshow_has_five_media_and_one_text_slot() {
        let summary = summary_for(spec("builtin-slideshow"));
        assert_eq!(summary.id, "builtin-slideshow");
        assert_eq!(summary.name, "Photo Slideshow");
        assert_eq!(summary.duration_sec, 30.0);
        assert_eq!(summary.category, TemplateCategory::General);
        // 6 editable = 5 photo media slots + the caption copy slot.
        assert_eq!(summary.media_placeholders, 5);
        assert_eq!(summary.text_slots, 1);
        assert_eq!(
            summary.media_placeholders + summary.text_slots,
            spec("builtin-slideshow").placeholder_count
        );
    }

    #[test]
    fn summary_for_all_text_builtin_has_zero_media_slots() {
        let summary = summary_for(spec("builtin-lower-third"));
        assert_eq!(summary.id, "builtin-lower-third");
        assert_eq!(summary.name, "Lower Third");
        assert_eq!(summary.duration_sec, 5.0);
        assert_eq!(summary.category, TemplateCategory::General);
        assert_eq!(summary.media_placeholders, 0);
        assert_eq!(summary.text_slots, 2);

        // Every other built-in is likewise all-text.
        for template in BUILTIN_TEMPLATES.iter().filter(|t| t.id != "builtin-slideshow") {
            let summary = summary_for(template);
            assert_eq!(summary.media_placeholders, 0, "{}", template.id);
            assert_eq!(summary.category, template.category, "{}", template.id);
            assert_eq!(
                summary.duration_sec,
                f64::from(template.duration_secs),
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn summaries_for_preserves_order_and_handles_empty_input() {
        let summaries = summaries_for(BUILTIN_TEMPLATES);
        assert_eq!(summaries.len(), BUILTIN_TEMPLATES.len());
        for (summary, template) in summaries.iter().zip(BUILTIN_TEMPLATES.iter()) {
            assert_eq!(summary, &summary_for(template), "{}", template.id);
        }
        assert_eq!(summaries[0].id, "builtin-youtube-intro");
        assert_eq!(summaries[3].id, "builtin-slideshow");
        assert_eq!(summaries[3].media_placeholders, 5);

        // Input order is the caller's slice order, not builtin order.
        let subset = [*spec("builtin-countdown"), *spec("builtin-slideshow")];
        let subset_summaries = summaries_for(&subset);
        let subset_ids: Vec<&str> = subset_summaries
            .iter()
            .map(|summary| summary.id.as_str())
            .collect();
        assert_eq!(subset_ids, ["builtin-countdown", "builtin-slideshow"]);

        assert!(summaries_for(&[]).is_empty());
    }

    #[test]
    fn template_detail_text_is_the_documented_multiline_format() {
        // Exact format (see `template_detail_text` docs): name, `m:ss`
        // duration, both slot counts, then the verbatim description.
        assert_eq!(
            template_detail_text(spec("builtin-slideshow")),
            "Photo Slideshow\n\
             Duration: 0:30\n\
             Media placeholders: 5\n\
             Text slots: 1\n\
             Description: 30-second slideshow with 5 image slots"
        );
        // An all-text builtin: zero media, both slots are copy slots.
        let lower_third = template_detail_text(spec("builtin-lower-third"));
        assert_eq!(
            lower_third,
            "Lower Third\n\
             Duration: 0:05\n\
             Media placeholders: 0\n\
             Text slots: 2\n\
             Description: Professional name & title overlay for interviews"
        );
        // The required pieces are all present for UI use.
        for (id, duration) in [
            ("builtin-youtube-intro", "Duration: 0:10"),
            ("builtin-youtube-shorts", "Duration: 1:00"),
        ] {
            let template = spec(id);
            let detail = template_detail_text(template);
            assert!(detail.contains(template.name), "{id}: {detail}");
            assert!(detail.contains(duration), "{id}: {detail}");
            assert!(
                detail.contains(&format!(
                    "Media placeholders: {}",
                    template.media_placeholder_count()
                )),
                "{id}: {detail}"
            );
            assert!(
                detail.contains(&format!("Text slots: {}", template.text_slots.len())),
                "{id}: {detail}"
            );
            assert!(detail.contains(template.description), "{id}: {detail}");
            assert!(!detail.ends_with('\n'), "{id}");
        }
    }

    #[test]
    fn template_appearance_summary_pins_builtin_literals() {
        // builtin-youtube-intro: 1920x1080 (Horizontal), 10s, and
        // 1 placeholder whose sole text slot is non-blank (0 media +
        // 1 text = 1 clip, singular).
        assert_eq!(
            template_appearance_summary(spec("builtin-youtube-intro")),
            "1920x1080 · 10s · 1 clip"
        );
        // builtin-tiktok-promo: 1080x1920 (Vertical), 15s, 1 clip.
        assert_eq!(
            template_appearance_summary(spec("builtin-tiktok-promo")),
            "1080x1920 · 15s · 1 clip"
        );
        // builtin-slideshow: 1920x1080, 30s, 5 media + 1 caption = 6 clips.
        assert_eq!(
            template_appearance_summary(spec("builtin-slideshow")),
            "1920x1080 · 30s · 6 clips"
        );
        // builtin-quote-card: 1080x1080 (Square), 10s, 2 clips.
        assert_eq!(
            template_appearance_summary(spec("builtin-quote-card")),
            "1080x1080 · 10s · 2 clips"
        );
    }

    #[test]
    fn template_appearance_summary_matches_helper_values_for_all_builtins() {
        for template in BUILTIN_TEMPLATES {
            let (width, height) = template.dimensions();
            let clip_count = template_clip_count(template);
            let expected = format!(
                "{width}x{height} · {} · {clip_count} {}",
                template_total_duration_label(template),
                if clip_count == 1 { "clip" } else { "clips" }
            );
            assert_eq!(
                template_appearance_summary(template),
                expected,
                "{}",
                template.id
            );
        }

        // Zero clips takes the plural: an empty spec (0 placeholders,
        // no text slots, 0s) on a Horizontal builtin id.
        let mut empty = *spec("builtin-lower-third");
        empty.duration_secs = 0;
        empty.placeholder_count = 0;
        empty.text_slots = &[];
        assert_eq!(template_clip_count(&empty), 0);
        assert_eq!(
            template_appearance_summary(&empty),
            "1920x1080 · 0s · 0 clips"
        );
    }

    #[test]
    fn duration_m_ss_format_pads_seconds_only() {
        assert_eq!(format_duration_m_ss(0), "0:00");
        assert_eq!(format_duration_m_ss(5), "0:05");
        assert_eq!(format_duration_m_ss(59), "0:59");
        assert_eq!(format_duration_m_ss(60), "1:00");
        assert_eq!(format_duration_m_ss(65), "1:05");
        assert_eq!(format_duration_m_ss(600), "10:00");
    }

    #[test]
    fn templates_matching_media_count_filters_the_builtins() {
        // 0 matches everything (all built-ins have >= 0 media slots),
        // in builtin order.
        assert_eq!(
            filtered_ids(&templates_matching_media_count(0)),
            filtered_ids(&search_templates(""))
        );
        assert_eq!(templates_matching_media_count(0).len(), BUILTIN_TEMPLATES.len());

        // The slideshow is the only builtin with media slots (5 photos).
        assert_eq!(
            filtered_ids(&templates_matching_media_count(1)),
            ["builtin-slideshow"]
        );
        assert_eq!(
            filtered_ids(&templates_matching_media_count(5)),
            ["builtin-slideshow"]
        );
        // Past the slideshow's count nothing matches.
        assert!(templates_matching_media_count(6).is_empty());
        assert!(templates_matching_media_count(usize::MAX).is_empty());
    }

    // -- template preview modal + placeholder customization (2.6 partial) ----

    #[test]
    fn apply_placeholder_values_replaces_known_slots_and_ignores_unknown_ids() {
        let spec = spec("builtin-lower-third");
        let values: HashMap<String, String> = HashMap::from([
            ("name".to_string(), "Ada Lovelace".to_string()),
            ("unknown-id".to_string(), "ignored".to_string()),
        ]);

        let customized = apply_placeholder_values(spec, &values);

        assert_eq!(customized.text_slots.len(), 2);
        assert_eq!(customized.text_slots[0].placeholder_id, "name");
        assert_eq!(customized.text_slots[0].default_text, "Ada Lovelace");
        // A slot with no entry keeps its authored default.
        assert_eq!(customized.text_slots[1].default_text, "CEO, Company Inc.");
        // Everything else about the slot and the spec is preserved.
        assert_eq!(customized.text_slots[0].label, spec.text_slots[0].label);
        assert_eq!(
            customized.text_slots[0].start_time,
            spec.text_slots[0].start_time
        );
        assert_eq!(
            customized.text_slots[0].duration,
            spec.text_slots[0].duration
        );
        assert_eq!(
            customized.text_slots[0].position,
            spec.text_slots[0].position
        );
        assert_eq!(customized.id, spec.id);
        assert_eq!(customized.name, spec.name);
        assert_eq!(customized.duration_secs, spec.duration_secs);
        assert_eq!(customized.placeholder_count, spec.placeholder_count);
        assert_eq!(customized.tags, spec.tags);
        // The input spec is untouched, and the appliers see the new copy.
        assert_eq!(spec.text_slots[0].default_text, "John Smith");
        let texts: Vec<String> = template_text_clips(&customized, "track-video-1")
            .into_iter()
            .map(|clip| clip.text)
            .collect();
        assert_eq!(texts, ["Ada Lovelace", "CEO, Company Inc."]);
        assert_eq!(template_clip_count(&customized), 2);
    }

    #[test]
    fn apply_placeholder_values_missing_unknown_and_same_values_keep_original_slots() {
        let spec = spec("builtin-lower-third");
        // Empty map, unknown ids only, and restating the authored
        // default are all no-effective-change: the original static
        // slot slice is returned untouched.
        for values in [
            HashMap::new(),
            HashMap::from([("nope".to_string(), "ignored".to_string())]),
            HashMap::from([("name".to_string(), "John Smith".to_string())]),
        ] {
            let customized = apply_placeholder_values(spec, &values);
            assert!(std::ptr::eq(customized.text_slots, spec.text_slots));
            assert_eq!(customized, *spec);
        }

        // A present-but-empty value does replace (and blanks the slot,
        // dropping it from the clip count like any blank copy slot).
        let values = HashMap::from([("name".to_string(), String::new())]);
        let customized = apply_placeholder_values(spec, &values);
        assert_eq!(customized.text_slots[0].default_text, "");
        assert_eq!(customized.text_slots[1].default_text, "CEO, Company Inc.");
        assert_eq!(template_clip_count(&customized), 1);
    }

    #[test]
    fn validate_placeholder_values_flags_unknown_ids_sorted() {
        let spec = spec("builtin-lower-third");
        // HashMap iteration order is unspecified; unknown ids must
        // come back sorted, and a known id alongside them is fine.
        let values: HashMap<String, String> = HashMap::from([
            ("zebra".to_string(), "ignored".to_string()),
            ("name".to_string(), "Ada Lovelace".to_string()),
            ("alpha".to_string(), "ignored".to_string()),
        ]);

        assert_eq!(
            validate_placeholder_values(spec, &values),
            [
                "unknown placeholder id: alpha",
                "unknown placeholder id: zebra",
            ]
        );
    }

    #[test]
    fn validate_placeholder_values_flags_blank_overrides_of_nonblank_defaults() {
        let spec = spec("builtin-lower-third");
        // Empty and whitespace-only provided values both count as
        // blank. Unknown ids sort first; blanks follow in slot order
        // (`name` before `title`), regardless of map order.
        let values: HashMap<String, String> = HashMap::from([
            ("title".to_string(), String::new()),
            ("name".to_string(), "   ".to_string()),
            ("zzz-unknown".to_string(), "ignored".to_string()),
        ]);

        assert_eq!(
            validate_placeholder_values(spec, &values),
            [
                "unknown placeholder id: zzz-unknown",
                "placeholder 'name' has a blank value; its text clip will be skipped",
                "placeholder 'title' has a blank value; its text clip will be skipped",
            ]
        );
        // The flagged consequence is real: applying these values
        // blanks both slots, and blank-copy slots get no text clip.
        assert_eq!(
            template_clip_count(&apply_placeholder_values(spec, &values)),
            0
        );

        // An optional (`required: false`) slot whose authored default
        // is already blank is never flagged, whether the value is
        // provided blank or absent: a blank/absent value is only a
        // problem when it overrides a non-blank default (or, for a
        // required slot, leaves the resolved copy blank — see
        // `validate_placeholder_values_flags_blank_required_slot`).
        let mut custom = *spec;
        custom.text_slots = Box::leak(
            Vec::from([TemplateTextSlot {
                placeholder_id: "tagline",
                label: "Tagline",
                default_text: "",
                required: false,
                start_time: 0.0,
                duration: 1.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                fade: None,
            }])
            .into_boxed_slice(),
        );
        assert!(
            validate_placeholder_values(
                &custom,
                &HashMap::from([("tagline".to_string(), "  ".to_string())]),
            )
            .is_empty()
        );
        assert!(validate_placeholder_values(&custom, &HashMap::new()).is_empty());
    }

    #[test]
    fn validate_template_slots_table_names_first_blank_required() {
        // Lower Third: name required, title optional.
        let lower = spec("builtin-lower-third");
        assert_eq!(validate_template_slots(lower, &[true, true]), Ok(()));
        assert_eq!(validate_template_slots(lower, &[true, false]), Ok(()));
        // Entries past the slot count are ignored.
        assert_eq!(validate_template_slots(lower, &[true, false, false]), Ok(()));
        let name_err = "missing required placeholder 'name' (Name) for template 'builtin-lower-third'";
        assert_eq!(validate_template_slots(lower, &[false, true]), Err(name_err.to_string()));
        // A short slice treats the missing tail as blank.
        assert_eq!(validate_template_slots(lower, &[false]), Err(name_err.to_string()));
        assert_eq!(validate_template_slots(lower, &[]), Err(name_err.to_string()));

        // Slideshow canonical order: image-1..5 (Photos 1-3 required,
        // 4-5 optional) then caption (optional).
        let slideshow = spec("builtin-slideshow");
        assert_eq!(
            validate_template_slots(slideshow, &[true, true, true, false, false, false]),
            Ok(())
        );
        assert_eq!(
            validate_template_slots(slideshow, &[true, true, true, true, true, true]),
            Ok(())
        );
        assert_eq!(
            validate_template_slots(slideshow, &[true, false, true, true, true, true]),
            Err("missing required placeholder 'image-2' (Photo 2) for template 'builtin-slideshow'".to_string())
        );
        assert_eq!(
            validate_template_slots(slideshow, &[false, true, true, true, true, true]),
            Err("missing required placeholder 'image-1' (Photo 1) for template 'builtin-slideshow'".to_string())
        );
        // A one-true slice fills image-1 (media-first canonical
        // order); the short tail leaves image-2.. blank.
        assert_eq!(
            validate_template_slots(slideshow, &[true]),
            Err("missing required placeholder 'image-2' (Photo 2) for template 'builtin-slideshow'".to_string())
        );

        // Single-slot and later-slot refusals name that slot.
        assert_eq!(
            validate_template_slots(spec("builtin-youtube-intro"), &[false]),
            Err("missing required placeholder 'channel-name' (Channel Name) for template 'builtin-youtube-intro'".to_string())
        );
        assert_eq!(
            validate_template_slots(spec("builtin-quote-card"), &[true, false]),
            Err("missing required placeholder 'author' (Author) for template 'builtin-quote-card'".to_string())
        );
        assert_eq!(
            validate_template_slots(spec("builtin-countdown"), &[true, false, true]),
            Err("missing required placeholder 'event-date' (Date) for template 'builtin-countdown'".to_string())
        );
        assert_eq!(
            validate_template_slots(spec("builtin-product-promo"), &[true, true, false]),
            Err("missing required placeholder 'cta' (Call to Action) for template 'builtin-product-promo'".to_string())
        );
        // All-required-filled passes for every builtin, and a fully
        // blank map always refuses at the first required slot.
        for template in BUILTIN_TEMPLATES {
            let filled = vec![true; template_slot_count(template)];
            assert_eq!(validate_template_slots(template, &filled), Ok(()), "{}", template.id);
            let blank = vec![false; template_slot_count(template)];
            assert!(validate_template_slots(template, &blank).is_err(), "{}", template.id);
        }

        // Legacy derived media slots (no explicit media_slots) carry
        // no required data and never refuse.
        let mut legacy = *spec("builtin-slideshow");
        legacy.media_slots = &[];
        legacy.text_slots = &[];
        legacy.placeholder_count = 2;
        assert_eq!(validate_template_slots(&legacy, &[]), Ok(()));
    }

    #[test]
    fn validate_placeholder_values_flags_blank_required_slot() {
        // A required slot with a blank default has no resolved value
        // when absent or provided blank: flagged by name, once.
        let mut custom = *spec("builtin-lower-third");
        custom.text_slots = Box::leak(
            Vec::from([TemplateTextSlot {
                placeholder_id: "tagline",
                label: "Tagline",
                default_text: "",
                required: true,
                start_time: 0.0,
                duration: 1.0,
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                fade: None,
            }])
            .into_boxed_slice(),
        );
        let expected = ["placeholder 'tagline' is required but has no value"];
        assert_eq!(validate_placeholder_values(&custom, &HashMap::new()), expected);
        assert_eq!(
            validate_placeholder_values(
                &custom,
                &HashMap::from([("tagline".to_string(), "  ".to_string())]),
            ),
            expected
        );
        assert!(validate_placeholder_values(
            &custom,
            &HashMap::from([("tagline".to_string(), "hi".to_string())]),
        )
        .is_empty());

        // A required slot with a non-blank default is fine when
        // absent (the default fills it, as on the web): Lower
        // Third's `name` is required with default "John Smith".
        assert!(validate_placeholder_values(spec("builtin-lower-third"), &HashMap::new()).is_empty());
    }

    #[test]
    fn missing_placeholder_values_lists_slots_without_a_provided_value() {
        let spec = spec("builtin-lower-third");

        // Slot order, regardless of default text.
        assert_eq!(
            missing_placeholder_values(spec, &HashMap::new()),
            ["name", "title"]
        );
        assert_eq!(
            missing_placeholder_values(
                spec,
                &HashMap::from([("name".to_string(), "Ada Lovelace".to_string())]),
            ),
            ["title"]
        );
        // A present-but-blank value counts as provided, and unknown
        // ids fill no slot.
        let values: HashMap<String, String> = HashMap::from([
            ("name".to_string(), String::new()),
            ("nope".to_string(), "ignored".to_string()),
        ]);
        assert_eq!(missing_placeholder_values(spec, &values), ["title"]);
    }

    #[test]
    fn validate_and_missing_are_empty_when_all_values_are_good() {
        let spec = spec("builtin-lower-third");
        let all_provided: HashMap<String, String> = HashMap::from([
            ("name".to_string(), "Ada Lovelace".to_string()),
            ("title".to_string(), "CTO".to_string()),
        ]);
        assert!(validate_placeholder_values(spec, &all_provided).is_empty());
        assert!(missing_placeholder_values(spec, &all_provided).is_empty());

        // A partially provided map is still valid (absent slots keep
        // their defaults) even though it is missing a value.
        let partial: HashMap<String, String> =
            HashMap::from([("name".to_string(), "Ada Lovelace".to_string())]);
        assert!(validate_placeholder_values(spec, &partial).is_empty());
        assert_eq!(missing_placeholder_values(spec, &partial), ["title"]);
    }

    #[test]
    fn template_preview_state_open_for_resets_placeholder_values_per_template() {
        let mut state = TemplatePreviewState::default();
        assert!(!state.open);
        assert!(!state.is_open());
        assert_eq!(state.template_id, None);
        assert!(state.placeholder_values.is_empty());
        assert_eq!(TemplatePreviewState::new(), state);

        state.open_for(spec("builtin-lower-third"));
        assert!(state.is_open());
        assert_eq!(state.template_id.as_deref(), Some("builtin-lower-third"));
        assert_eq!(
            state.placeholder_values,
            HashMap::from([
                ("name".to_string(), "John Smith".to_string()),
                ("title".to_string(), "CEO, Company Inc.".to_string()),
            ])
        );

        state
            .placeholder_values
            .insert("name".to_string(), "Ada Lovelace".to_string());
        assert_eq!(
            state
                .customized_spec(spec("builtin-lower-third"))
                .text_slots[0]
                .default_text,
            "Ada Lovelace"
        );

        state.close();
        assert!(!state.is_open());

        // Opening a different template resets the edits to its defaults.
        state.open_for(spec("builtin-slideshow"));
        assert!(state.is_open());
        assert_eq!(state.template_id.as_deref(), Some("builtin-slideshow"));
        assert_eq!(
            state.placeholder_values,
            HashMap::from([(
                "caption".to_string(),
                "My Photo Album".to_string()
            )])
        );
    }

    #[test]
    fn template_preview_render_smoke_preserves_edits_until_use_click() {
        // Headless smoke (the `ctx.run` pattern used by the gallery
        // tests): no input events, so no button is clicked, the
        // outcome must stay `None`, and preset edits must survive.
        let ctx = egui::Context::default();
        let template = spec("builtin-lower-third");
        let mut state = TemplatePreviewState::new();
        state.open_for(template);
        state
            .placeholder_values
            .insert("name".to_string(), "Ada Lovelace".to_string());

        // Sentinel proves the frame actually assigned the outcome.
        let mut outcome = Some(*spec("builtin-quote-card"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = show_template_preview(ui, template, &mut state);
            });
        });
        assert!(outcome.is_none());
        assert!(state.is_open(), "no click may close the preview");
        assert_eq!(
            state.placeholder_values.get("name").map(String::as_str),
            Some("Ada Lovelace")
        );
        assert_eq!(
            state.placeholder_values.get("title").map(String::as_str),
            Some("CEO, Company Inc.")
        );

        // Closed state is a no-op frame: nothing renders or changes.
        state.close();
        let mut outcome = Some(*spec("builtin-quote-card"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = show_template_preview(ui, template, &mut state);
            });
        });
        assert!(outcome.is_none());
        assert!(!state.is_open());
        assert_eq!(
            state.placeholder_values.get("name").map(String::as_str),
            Some("Ada Lovelace")
        );

        // The `&Context` entry point renders the same modal top-level.
        let mut modal_state = TemplatePreviewState::new();
        modal_state.open_for(template);
        let mut modal_outcome = Some(*spec("builtin-quote-card"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            modal_outcome = render_template_preview_modal(ctx, template, &mut modal_state);
        });
        assert!(modal_outcome.is_none());
        assert!(modal_state.is_open());
        assert_eq!(
            modal_state
                .placeholder_values
                .get("name")
                .map(String::as_str),
            Some("John Smith")
        );
    }

    #[test]
    fn template_preview_render_smoke_paints_modal_thumbnail_without_panic() {
        // T3001 headless smoke (the `ctx.run` pattern of the
        // neighbouring preview smokes): one case per aspect —
        // landscape, vertical, square — the modal paints its
        // header thumbnail (aspect-true rect pinned by
        // `template_preview_thumb_rect_uses_each_builtins_aspect_in_modal_slot`
        // above) without panicking; with no input events nothing
        // is clicked, so the outcome stays `None`, the preview
        // stays open and the preset edit survives.
        let cases = [
            ("builtin-youtube-intro", "channel-name"),
            ("builtin-tiktok-promo", "cta-text"),
            ("builtin-quote-card", "quote"),
        ];
        for (id, slot_id) in cases {
            let ctx = egui::Context::default();
            let template = spec(id);
            let mut state = TemplatePreviewState::new();
            state.open_for(template);
            state
                .placeholder_values
                .insert(slot_id.to_string(), "Edited".to_string());

            // Sentinel proves the frame actually assigned the outcome.
            let mut outcome = Some(*spec("builtin-slideshow"));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    outcome = show_template_preview(ui, template, &mut state);
                });
            });
            assert!(outcome.is_none(), "{id}");
            assert!(state.is_open(), "{id}: no click may close the preview");
            assert_eq!(
                state.placeholder_values.get(slot_id).map(String::as_str),
                Some("Edited"),
                "{id}"
            );
        }

        // The `&Context` entry point paints the same header thumb
        // top-level (vertical case).
        let ctx = egui::Context::default();
        let tall = spec("builtin-tiktok-promo");
        let mut modal_state = TemplatePreviewState::new();
        modal_state.open_for(tall);
        let mut modal_outcome = Some(*spec("builtin-slideshow"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            modal_outcome = render_template_preview_modal(ctx, tall, &mut modal_state);
        });
        assert!(modal_outcome.is_none());
        assert!(modal_state.is_open());
    }

    #[test]
    fn preview_filled_and_status_table_slideshow_blocked_text_defaults_pass() {
        // T2940 pure builders, canonical order (media first, then
        // text; see `canonical_template_slots`).

        // Slideshow: image-1..5 (Photos 1-3 required, 4-5 optional)
        // then caption (optional, default "My Photo Album"). The
        // preview state carries no media values, so from preview
        // state every photo reads honestly unfilled: blocked at
        // 0/3 with the full named missing list.
        let slideshow = spec("builtin-slideshow");
        let mut preview = TemplatePreviewState::new();
        preview.open_for(slideshow);
        let filled = preview.filled_vector(slideshow);
        assert_eq!(filled, [false, false, false, false, false, true]);
        let status = preview.slot_status(slideshow);
        assert_eq!(status.filled_required, 0);
        assert_eq!(status.required_total, 3);
        assert_eq!(status.filled, 1);
        assert_eq!(status.total, 6);
        assert_eq!(
            status.missing_required,
            ["image-1 (Photo 1)", "image-2 (Photo 2)", "image-3 (Photo 3)"]
        );
        assert!(!status.is_complete());
        assert_eq!(status.summary_text(), "Required slots: 0/3 filled");
        assert_eq!(
            validate_template_slots(slideshow, &filled),
            Err("missing required placeholder 'image-1' (Photo 1) for template 'builtin-slideshow'".to_string())
        );

        // The free builder with caller-supplied media: a short slice
        // leaves its tail blank (Photo 3 still missing at 2/3); the
        // three required photos pass, optional 4-5 may stay blank.
        let short = preview_template_filled_vector(
            slideshow,
            &HashMap::new(),
            Some(&[true, true]),
        );
        assert_eq!(short, [true, true, false, false, false, true]);
        let short_status = preview_template_slot_status(slideshow, &short);
        assert_eq!(short_status.summary_text(), "Required slots: 2/3 filled");
        assert_eq!(short_status.missing_required, ["image-3 (Photo 3)"]);
        let supplied = preview_template_filled_vector(
            slideshow,
            &HashMap::new(),
            Some(&[true, true, true]),
        );
        assert_eq!(supplied, [true, true, true, false, false, true]);
        assert!(preview_template_slot_status(slideshow, &supplied).is_complete());
        assert_eq!(validate_template_slots(slideshow, &supplied), Ok(()));

        // All-text templates pass on their defaults (absent values
        // resolve to `default_text`): Lower Third `name` (required,
        // "John Smith") / `title` (optional), untouched preview and
        // empty-map free builder agree.
        let lower = spec("builtin-lower-third");
        let mut preview = TemplatePreviewState::new();
        preview.open_for(lower);
        assert_eq!(preview.filled_vector(lower), [true, true]);
        assert_eq!(
            preview_template_filled_vector(lower, &HashMap::new(), None),
            [true, true]
        );
        let status = preview.slot_status(lower);
        assert!(status.is_complete());
        assert_eq!(status.summary_text(), "Required slots: 1/1 filled");
        assert_eq!(validate_template_slots(lower, &preview.filled_vector(lower)), Ok(()));

        // Blanking the required edit overrides the default: that
        // slot alone un-fills (0/1, named), the optional title
        // stays filled by its default.
        preview
            .placeholder_values
            .insert("name".to_string(), "  ".to_string());
        assert_eq!(preview.filled_vector(lower), [false, true]);
        let status = preview.slot_status(lower);
        assert_eq!(status.summary_text(), "Required slots: 0/1 filled");
        assert_eq!(status.missing_required, ["name (Name)"]);
        assert!(!status.is_complete());
        assert_eq!(
            validate_template_slots(lower, &preview.filled_vector(lower)),
            Err("missing required placeholder 'name' (Name) for template 'builtin-lower-third'".to_string())
        );

        // Every builtin: the vector parallels the canonical length,
        // status totalling agrees with `template_required_flags`,
        // completeness agrees with `validate_template_slots`, and
        // (absent form, no media) every all-text builtin passes
        // while only the slideshow blocks.
        for template in BUILTIN_TEMPLATES {
            let filled = preview_template_filled_vector(template, &HashMap::new(), None);
            let flags = template_required_flags(template);
            assert_eq!(filled.len(), flags.len(), "{}", template.id);
            let status = preview_template_slot_status(template, &filled);
            assert_eq!(status.total, template_slot_count(template), "{}", template.id);
            assert_eq!(
                status.required_total,
                flags.iter().filter(|required| **required).count(),
                "{}",
                template.id
            );
            assert_eq!(
                status.is_complete(),
                validate_template_slots(template, &filled).is_ok(),
                "{}",
                template.id
            );
            assert_eq!(
                status.is_complete(),
                template.id != "builtin-slideshow",
                "{}",
                template.id
            );
        }
    }

    #[test]
    fn template_preview_render_smoke_slideshow_status_disables_use() {
        // T2940 headless smoke (same `ctx.run` pattern as the
        // neighbouring preview smokes): the slideshow modal paints
        // its status with Use disabled (no media values in preview
        // state), so a no-input frame can neither close the preview
        // nor return a spec, and the caption edit survives.
        let ctx = egui::Context::default();
        let slideshow = spec("builtin-slideshow");
        let mut state = TemplatePreviewState::new();
        state.open_for(slideshow);
        state
            .placeholder_values
            .insert("caption".to_string(), "Custom Caption".to_string());

        let mut outcome = Some(*spec("builtin-quote-card"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = show_template_preview(ui, slideshow, &mut state);
            });
        });
        assert!(outcome.is_none());
        assert!(state.is_open(), "disabled Use may not close the preview");
        assert_eq!(
            state.placeholder_values.get("caption").map(String::as_str),
            Some("Custom Caption")
        );
        let status = state.slot_status(slideshow);
        assert_eq!(status.summary_text(), "Required slots: 0/3 filled");
        assert!(!status.is_complete());

        // A blanked required text slot likewise keeps the modal
        // open on a no-input frame (status 0/1 behind disabled Use).
        let lower = spec("builtin-lower-third");
        let mut state = TemplatePreviewState::new();
        state.open_for(lower);
        state
            .placeholder_values
            .insert("name".to_string(), String::new());
        let mut outcome = Some(*spec("builtin-quote-card"));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = show_template_preview(ui, lower, &mut state);
            });
        });
        assert!(outcome.is_none());
        assert!(state.is_open());
        assert_eq!(
            state.slot_status(lower).summary_text(),
            "Required slots: 0/1 filled"
        );
    }
}
