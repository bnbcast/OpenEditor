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

use egui::{Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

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
        // x + y <= 10 keeps the top-left triangle's three corners.
        let kept = clip_diagonal(square.clone(), origin, 10.0, true);
        assert_eq!(kept.len(), 3);
        assert!(kept.contains(&Pos2::new(0.0, 0.0)));
        // The opposite half-plane is the complementary pentagon.
        let rest = clip_diagonal(square, origin, 10.0, false);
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
}
