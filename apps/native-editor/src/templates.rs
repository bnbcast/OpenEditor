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
//! alphanumeric words of the name, uppercased.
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
//! Applying a template is currently a pure stub (see [`apply_template`]):
//! it consumes a base [`model::ProjectFile`], sets the project settings
//! width/height from the template's aspect (the web template `settings`
//! dimensions, via the welcome-screen `NewProjectSpec` presets), sets the
//! timeline duration from the template, and replaces the clips on the
//! first video track with `placeholder_count` placeholder clips (each
//! labelled from the template description, backed by a placeholder media
//! item). Everything else in the base file is preserved.

use std::collections::BTreeMap;

use egui::{Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use crate::model;
use crate::welcome::{NewProjectSpec, ProjectFormat};

/// Number of diagonal bands painted per thumbnail gradient.
const GRADIENT_STEPS: usize = 24;
/// Minimum card width (points) used to pick the grid column count.
const CARD_MIN_WIDTH: f32 = 230.0;
/// Horizontal/vertical gap between gallery cards, in points.
const GRID_SPACING: f32 = 12.0;

// ---------------------------------------------------------------------------
// Gallery categories (the web platform pills, plus the `All` filter)
// ---------------------------------------------------------------------------

/// Gallery category: one of the web welcome-screen platform pills
/// (TikTok / Instagram / YouTube / General), plus [`Self::All`], which
/// is only a filter value — no template is categorised `All`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemplateCategory {
    /// Filter matching every template. Never a template's own category.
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

impl Default for TemplateCategory {
    fn default() -> Self {
        Self::All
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

/// One built-in template: the gallery-relevant slice of a web
/// `BUILTIN_TEMPLATES` entry (identity, duration, editable-placeholder
/// count, tags) plus the `TemplateThumb` fallback gradient stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// Number of placeholders — the web card's "{count} editable" badge.
    pub placeholder_count: usize,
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
pub const BUILTIN_TEMPLATES: &[TemplateSpec] = &[
    TemplateSpec {
        id: "builtin-youtube-intro",
        name: "YouTube Intro",
        description: "10-second animated intro with logo and channel name",
        category: TemplateCategory::YouTube,
        source_category: "youtube",
        duration_secs: 10,
        placeholder_count: 1,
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
        placeholder_count: 1,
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
        placeholder_count: 2,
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
        placeholder_count: 6,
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
        placeholder_count: 2,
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
        placeholder_count: 2,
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
        placeholder_count: 2,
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
        placeholder_count: 3,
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
        placeholder_count: 3,
        tags: &["instagram", "stories", "countdown", "event"],
        // hsl(288 68% 44%) -> hsl(29 72% 30%)
        from_color: [158, 36, 188],
        to_color: [132, 75, 21],
        initials: "CT",
    },
];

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

/// Templates matching `filter`, in [`BUILTIN_TEMPLATES`] order.
pub fn filtered_templates(filter: TemplateCategory) -> Vec<&'static TemplateSpec> {
    BUILTIN_TEMPLATES
        .iter()
        .filter(|template| filter.matches(template.category))
        .collect()
}

// ---------------------------------------------------------------------------
// Applying a template (pure stub)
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
fn placeholder_transform() -> model::Transform {
    model::Transform {
        position: model::Point { x: 0.5, y: 0.5 },
        scale: model::Point { x: 1.0, y: 1.0 },
        rotation: 0.0,
        anchor: model::Point { x: 0.5, y: 0.5 },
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

/// Apply `spec` to `base_project_file` and return the resulting
/// project file. This is a stub for real template instantiation: it
/// performs no I/O, reads no clock and generates no random ids, so
/// the result is a pure, deterministic function of its inputs (in
/// particular, applying the same template twice is idempotent).
///
/// What it does:
///
/// * sets `project.settings.width`/`height` from the template aspect
///   (see [`TemplateSpec::dimensions`]); the frame rate, sample rate,
///   channels and every other setting are preserved from the base;
/// * sets `project.timeline.duration` to `spec.duration_secs`;
/// * replaces the clips on the first video track (creating one,
///   `"Video 1"`, when the base has none) with `spec.placeholder_count`
///   placeholder clips that tile the timeline back to back from 0,
///   each `spec.duration_secs / spec.placeholder_count` long (none
///   when the count is 0). Each clip is labelled from the template
///   description (see `placeholder_name`) and references a new
///   placeholder video media item of the same name in the media
///   library (`isPlaceholder = true`, sized to the template
///   dimensions); media items from an earlier application of the same
///   template are replaced rather than duplicated.
///
/// Everything else — project identity and timestamps, the media
/// library's other items, other tracks (and any later video tracks),
/// subtitles, markers and unknown/extra fields — is preserved
/// verbatim from the base. Per-sequence settings/timelines and the
/// web templates' real clips, effects and placeholders are not
/// touched; the app shell owns filling the placeholders in.
pub fn apply_template(
    spec: &TemplateSpec,
    mut base_project_file: model::ProjectFile,
) -> model::ProjectFile {
    let (width, height) = spec.dimensions();
    base_project_file.project.settings.width = width;
    base_project_file.project.settings.height = height;
    let frame_rate = base_project_file.project.settings.frame_rate;
    let sample_rate = base_project_file.project.settings.sample_rate;
    let channels = base_project_file.project.settings.channels;

    let total_duration = f64::from(spec.duration_secs);
    base_project_file.project.timeline.duration = total_duration;
    let clip_duration = if spec.placeholder_count > 0 {
        total_duration / (spec.placeholder_count as f64)
    } else {
        0.0
    };

    // The first video track carries the placeholders; create an empty
    // one when the base project has none.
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

    let mut clips = Vec::with_capacity(spec.placeholder_count);
    let mut media_items = Vec::with_capacity(spec.placeholder_count);
    for index in 0..spec.placeholder_count {
        let number = index + 1;
        let name = placeholder_name(spec, index);
        let media_id = format!("{}-placeholder-media-{number}", spec.id);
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
            label: Some(name.clone()),
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::new(),
        });
        media_items.push(model::MediaItem {
            id: media_id,
            name,
            media_type: model::MediaType::Video,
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

    base_project_file.project.timeline.tracks[video_index].clips = clips;
    base_project_file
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

    /// How many templates the active pill selects (from the data).
    pub fn filtered_count(&self) -> usize {
        count_for(self.filter)
    }

    /// Render the gallery into `ui`; method form of
    /// [`show_templates_gallery`].
    pub fn show_gallery(&mut self, ui: &mut Ui) -> TemplatesAction {
        show_templates_gallery(ui, self)
    }
}

impl Default for TemplatesState {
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

/// Render the templates gallery into `ui`: a heading, the category
/// pill row (All/TikTok/Instagram/YouTube/General with template
/// counts from the data), and a grid of cards under the active pill.
///
/// Each card paints the template's diagonal gradient thumbnail with
/// its initials, then shows the name and duration/editable/category
/// badges plus up to two tag badges (web `TemplateCard` style).
/// Clicking a card's thumbnail or name, or its "Use template" button,
/// returns [`TemplatesAction::UseTemplate`] with the template id;
/// otherwise the action is [`TemplatesAction::None`]. Pill clicks
/// update `state.filter` directly.
///
/// Column count adapts to the available width (230pt per card, 1..=4).
pub fn show_templates_gallery(ui: &mut Ui, state: &mut TemplatesState) -> TemplatesAction {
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

    let filtered = filtered_templates(state.filter);
    if filtered.is_empty() {
        ui.label("No templates in this category.");
    } else {
        let available_width = ui.available_width().max(180.0);
        let columns = ((available_width / CARD_MIN_WIDTH) as usize).clamp(1, 4);
        let cell_width =
            ((available_width - GRID_SPACING * (columns - 1) as f32) / columns as f32)
                .clamp(120.0, 280.0);
        let thumb_height = (cell_width * 9.0 / 16.0).clamp(56.0, 180.0);

        egui::Grid::new("templates_gallery_grid")
            .num_columns(columns)
            .spacing([GRID_SPACING, GRID_SPACING])
            .show(ui, |ui| {
                for template in filtered {
                    ui.vertical(|ui| {
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(cell_width, thumb_height),
                            Sense::click(),
                        );
                        let painter = ui.painter();
                        paint_diagonal_gradient(
                            painter,
                            rect,
                            template.from_color,
                            template.to_color,
                        );
                        painter.text(
                            rect.center() + Vec2::new(1.5, 1.5),
                            Align2::CENTER_CENTER,
                            template.initials,
                            FontId::proportional(28.0),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 110),
                        );
                        painter.text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            template.initials,
                            FontId::proportional(28.0),
                            Color32::WHITE,
                        );
                        if response.on_hover_cursor(CursorIcon::PointingHand).clicked()
                            && pending_id.is_none()
                        {
                            pending_id = Some(template.id);
                        }

                        ui.add_space(4.0);
                        if ui
                            .selectable_label(false, template.name)
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                            && pending_id.is_none()
                        {
                            pending_id = Some(template.id);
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
                        if ui.button("Use template").clicked() && pending_id.is_none() {
                            pending_id = Some(template.id);
                        }
                    });
                }
            });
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
    fn template_by_id_hits_and_misses() {
        assert_eq!(spec("builtin-countdown").name, "Countdown Timer");
        assert_eq!(template_by_id("builtin-nope"), None);
        assert_eq!(template_by_id("youtube-intro"), None);
        assert_eq!(template_by_id(""), None);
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

    // -- apply_template (pure stub) -------------------------------------------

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
        assert_eq!(video.clips.len(), template.placeholder_count);
        assert_eq!(applied.project.timeline.duration, 30.0);

        for (index, clip) in video.clips.iter().enumerate() {
            // Clips tile the 30s timeline back to back, 5s each.
            assert_eq!(clip.track_id, video.id, "clip {index}");
            assert_eq!(clip.start_time, 5.0 * index as f64, "clip {index}");
            assert_eq!(clip.duration, 5.0, "clip {index}");
            assert_eq!(clip.in_point, 0.0, "clip {index}");
            assert_eq!(clip.out_point, 5.0, "clip {index}");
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
            assert_eq!(media.media_type, model::MediaType::Video);
            assert_eq!(media.is_placeholder, Some(true));
            assert_eq!((media.metadata.width, media.metadata.height), (1920, 1080));
            assert_eq!(media.metadata.duration, 5.0);
        }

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
        let clips = &video_track(&applied).clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(
            clips
                .iter()
                .map(|clip| (clip.start_time, clip.duration))
                .collect::<Vec<_>>(),
            [(0.0, 2.5), (2.5, 2.5)]
        );

        let template = spec("builtin-youtube-shorts");
        let applied = apply_template(template, base_project_file());
        assert_eq!(applied.project.timeline.duration, 60.0);
        assert_eq!(video_track(&applied).clips.len(), 2);
        assert_eq!(video_track(&applied).clips[0].duration, 30.0);
    }

    #[test]
    fn apply_template_preserves_the_rest_of_the_base_file() {
        let base = base_project_file();
        let audio_before = base.project.timeline.tracks[1].clone();
        let applied = apply_template(spec("builtin-tiktok-promo"), base);

        // Settings other than width/height survive untouched.
        assert_eq!(applied.project.settings.frame_rate, 24.0);
        assert_eq!(applied.project.settings.sample_rate, 44_100);
        assert_eq!(applied.project.settings.channels, 1);

        // Project identity, envelope and other tracks are preserved.
        assert_eq!(applied.version, model::SCHEMA_VERSION);
        assert_eq!(applied.project.id, "base-project");
        assert_eq!(applied.project.name, "Base Project");
        assert_eq!(applied.project.created_at, 111);
        assert_eq!(applied.project.modified_at, 222);
        assert_eq!(applied.project.timeline.tracks[1], audio_before);
    }

    #[test]
    fn apply_template_replaces_existing_video_clips() {
        let first = apply_template(spec("builtin-slideshow"), base_project_file());
        assert_eq!(video_track(&first).clips.len(), 6);

        let second_template = spec("builtin-countdown");
        let second = apply_template(second_template, first);
        let clips = &video_track(&second).clips;
        assert_eq!(clips.len(), second_template.placeholder_count);
        for clip in clips {
            assert!(clip.id.starts_with("builtin-countdown-placeholder-"));
            assert_eq!(
                clip.label.as_deref().map(|label| label.contains(second_template.description)),
                Some(true)
            );
        }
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
        assert_eq!(
            reapplied.project.media_library.items.len(),
            template.placeholder_count
        );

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

        let mut zero_duration = *spec("builtin-youtube-intro");
        zero_duration.duration_secs = 0;
        zero_duration.placeholder_count = 2;
        let applied = apply_template(&zero_duration, base_project_file());
        assert_eq!(applied.project.timeline.duration, 0.0);
        let clips = &video_track(&applied).clips;
        assert_eq!(clips.len(), 2);
        assert!(clips
            .iter()
            .all(|clip| clip.duration == 0.0 && clip.start_time == 0.0 && clip.out_point == 0.0));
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
        assert_eq!(videos[0].clips.len(), 1);
        assert_eq!(videos[0].clips[0].track_id, videos[0].id);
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
        assert_eq!(videos[0].clips.len(), 1);
        assert_eq!(videos[0].clips[0].track_id, "video-1");
        assert!(videos[1].clips.is_empty());
    }
}
