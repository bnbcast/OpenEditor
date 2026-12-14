//! Shapes assets panel (T560) and preview overlay: the
//! insertable-shape catalog, a pure creation helper, preview-overlay
//! painting ([`render_shape_overlay`]), and an egui button grid that
//! emits [`ShapesAction::Add`].
//!
//! Kind verification: `crate::model::ShapeClip.shape_type` is a plain
//! `String` (model.rs keeps the TS union open; its doc comment names
//! `"rectangle"`, `"path"` and `"mesh-cube"` as examples). The closed
//! list it mirrors is `SHAPE_TYPES` in
//! `packages/core/src/graphics/types.ts` (lines 134-150), fifteen wire
//! strings: `rectangle`, `circle`, `ellipse`, `triangle`, `arrow`,
//! `line`, `polygon`, `path`, `star`, and the six `mesh-*` primitives.
//! [`ShapeKind`] mirrors that list exactly — note in particular that
//! the rectangle's wire string is `"rectangle"` (not `"rect"`) and
//! that `"star"` really is a core shape type. Speculative spellings
//! such as `"rect"` or `"rounded-rectangle"` are rejected by
//! [`ShapeKind::from_wire_str`].
//!
//! Panel scope follows the web graphics panel
//! (`apps/web/src/components/editor/WorkspaceGraphicsPanel.tsx`): its
//! primary shape grid (rectangle, circle, triangle, line, arrow,
//! star), the "more shapes" polygon, and its 3D-object meshes. Two
//! web entries are deliberately not kinds here: "Rounded rectangle"
//! is the same `rectangle` kind with a `cornerRadius` style override
//! (inspector territory), and "Speech bubble" is not a `ShapeType` at
//! all — the web inserts it as an imported SVG clip. Stickers are a
//! separate catalog (`model::StickerClip`, fed by core's
//! `graphics/sticker-library.ts`) with their own picker; this module
//! is the shapes section only.
//!
//! Creation: [`make_shape_clip`] is pure placement — kind, start
//! second, and the web panel's default 5-second duration. It invents
//! no id or track id (those need project state); convert with
//! [`ShapeClipView::to_model`] once the integrator has picked a
//! graphics track and an id. Defaults in the conversion follow core:
//! `DEFAULT_SHAPE_STYLE` (solid `#3b82f6` fill, `#1d4ed8` stroke of
//! width 2) and `DEFAULT_GRAPHIC_TRANSFORM` (centred at 0.5/0.5, unit
//! scale, no rotation), plus the web panel's `rotate3d` tilt
//! (`x: -18, y: 28`) for `mesh-*` shapes, a default hexagon point list
//! for `polygon`, and a two-point diagonal for `path` (both point
//! lists normalised 0..1, as core expects).
//!
//! Preview overlay: [`ShapeOverlayClip`] is the native preview clip
//! (picture-normalized rect, fill/stroke RGBA); [`shape_rect`]
//! maps/clamps it into a picture `Rect`, and [`render_shape_overlay`]
//! paints the clips visible at the playhead (half-open, like text
//! clips) under a picture clip rect, mirroring
//! `text_clip::render_preview_overlay`. Rect, circle, ellipse,
//! triangle, horizontal line, arrow, hexagon polygon, diagonal path
//! and star are painted; `mesh-*` kinds fall back to a filled/stroked
//! rect placeholder (there is no 2D primitive for them).
//!
//! ```ignore
//! // Next to the text overlay call in `app.rs`, over the same
//! // resolved picture rect:
//! shapes::render_shape_overlay(ui.painter(), picture_rect, &shape_overlay_clips, playhead_sec);
//! ```
//!
//! Wire-up in the app crate: hold nothing — call
//! [`render_shapes_panel`] each frame and act on the returned action:
//!
//! ```ignore
//! let action = shapes::render_shapes_panel(ui);
//! if let shapes::ShapesAction::Add(kind) = action {
//!     let view = shapes::make_shape_clip(kind, playhead_sec);
//!     let clip = view.to_model(&next_shape_id, graphics_track_id);
//!     project.shape_clips.get_or_insert_default().push(clip);
//! }
//! ```

use std::collections::BTreeMap;

use egui::epaint::{EllipseShape, PathShape};
use egui::{Grid, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model;
use crate::text_clip::color32_from_rgba;

/// Duration (seconds) of a shape inserted from the panel; matches the
/// web graphics panel (`createShapeClip`'s default and its 5s insert).
pub const DEFAULT_DURATION_SEC: f64 = 5.0;

/// Default fill colour of a new shape (core `DEFAULT_SHAPE_STYLE`).
pub const DEFAULT_FILL_COLOR: &str = "#3b82f6";
/// Default stroke colour of a new shape (core `DEFAULT_SHAPE_STYLE`).
pub const DEFAULT_STROKE_COLOR: &str = "#1d4ed8";
/// Default stroke width of a new shape (core `DEFAULT_SHAPE_STYLE`).
pub const DEFAULT_STROKE_WIDTH: f64 = 2.0;

/// Same sanitize rule as `text_clip.rs`: non-finite or negative times
/// become `0.0`.
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// One insertable shape kind, mirroring core's `SHAPE_TYPES` exactly.
/// [`Self::as_str`] (and the serde spelling) is the wire string stored
/// in `model::ShapeClip.shape_type`, e.g. `Rect` is `"rectangle"` and
/// `MeshCube` is `"mesh-cube"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ShapeKind {
    /// `"rectangle"` (the wire string is not `"rect"`).
    #[default]
    #[serde(rename = "rectangle")]
    Rect,
    #[serde(rename = "circle")]
    Circle,
    #[serde(rename = "ellipse")]
    Ellipse,
    #[serde(rename = "triangle")]
    Triangle,
    #[serde(rename = "arrow")]
    Arrow,
    #[serde(rename = "line")]
    Line,
    #[serde(rename = "polygon")]
    Polygon,
    #[serde(rename = "path")]
    Path,
    /// `"star"` — a real core `ShapeType`, not just a panel icon.
    #[serde(rename = "star")]
    Star,
    #[serde(rename = "mesh-cube")]
    MeshCube,
    #[serde(rename = "mesh-sphere")]
    MeshSphere,
    #[serde(rename = "mesh-torus")]
    MeshTorus,
    #[serde(rename = "mesh-cone")]
    MeshCone,
    #[serde(rename = "mesh-cylinder")]
    MeshCylinder,
    #[serde(rename = "mesh-icosahedron")]
    MeshIcosahedron,
}

/// Every [`ShapeKind`], in core `SHAPE_TYPES` order.
pub const SHAPE_KINDS: [ShapeKind; 15] = [
    ShapeKind::Rect,
    ShapeKind::Circle,
    ShapeKind::Ellipse,
    ShapeKind::Triangle,
    ShapeKind::Arrow,
    ShapeKind::Line,
    ShapeKind::Polygon,
    ShapeKind::Path,
    ShapeKind::Star,
    ShapeKind::MeshCube,
    ShapeKind::MeshSphere,
    ShapeKind::MeshTorus,
    ShapeKind::MeshCone,
    ShapeKind::MeshCylinder,
    ShapeKind::MeshIcosahedron,
];

/// The nine 2D kinds, in panel order (the first nine of
/// [`SHAPE_KINDS`]).
pub const SHAPE_KINDS_2D: [ShapeKind; 9] = [
    ShapeKind::Rect,
    ShapeKind::Circle,
    ShapeKind::Ellipse,
    ShapeKind::Triangle,
    ShapeKind::Arrow,
    ShapeKind::Line,
    ShapeKind::Polygon,
    ShapeKind::Path,
    ShapeKind::Star,
];

/// The six `mesh-*` 3D kinds, in panel order (the last six of
/// [`SHAPE_KINDS`]).
pub const MESH_KINDS: [ShapeKind; 6] = [
    ShapeKind::MeshCube,
    ShapeKind::MeshSphere,
    ShapeKind::MeshTorus,
    ShapeKind::MeshCone,
    ShapeKind::MeshCylinder,
    ShapeKind::MeshIcosahedron,
];

impl ShapeKind {
    /// Every kind, in core `SHAPE_TYPES` order (same list as
    /// [`SHAPE_KINDS`], for `ShapeKind::ALL` call sites).
    pub const ALL: &'static [ShapeKind; 15] = &SHAPE_KINDS;

    /// The exact core wire string, e.g. `"rectangle"`, `"star"`,
    /// `"mesh-cube"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rect => "rectangle",
            Self::Circle => "circle",
            Self::Ellipse => "ellipse",
            Self::Triangle => "triangle",
            Self::Arrow => "arrow",
            Self::Line => "line",
            Self::Polygon => "polygon",
            Self::Path => "path",
            Self::Star => "star",
            Self::MeshCube => "mesh-cube",
            Self::MeshSphere => "mesh-sphere",
            Self::MeshTorus => "mesh-torus",
            Self::MeshCone => "mesh-cone",
            Self::MeshCylinder => "mesh-cylinder",
            Self::MeshIcosahedron => "mesh-icosahedron",
        }
    }

    /// Alias for [`Self::as_str`]: the core wire string.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Parse a core wire string back into a kind (exact, case-sensitive;
    /// `"rect"`, `"Rectangle"` and `"mesh_cube"` are `None` — core has
    /// no such types).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.as_str() == wire)
    }

    /// Human-readable button label, e.g. `"Rectangle"`, `"Cube"`
    /// (the web panel's mesh labels).
    pub fn label(self) -> &'static str {
        match self {
            Self::Rect => "Rectangle",
            Self::Circle => "Circle",
            Self::Ellipse => "Ellipse",
            Self::Triangle => "Triangle",
            Self::Arrow => "Arrow",
            Self::Line => "Line",
            Self::Polygon => "Polygon",
            Self::Path => "Path",
            Self::Star => "Star",
            Self::MeshCube => "Cube",
            Self::MeshSphere => "Sphere",
            Self::MeshTorus => "Torus",
            Self::MeshCone => "Cone",
            Self::MeshCylinder => "Cylinder",
            Self::MeshIcosahedron => "Icosahedron",
        }
    }

    /// Whether this is one of the six `mesh-*` 3D primitives.
    pub fn is_mesh(self) -> bool {
        matches!(
            self,
            Self::MeshCube
                | Self::MeshSphere
                | Self::MeshTorus
                | Self::MeshCone
                | Self::MeshCylinder
                | Self::MeshIcosahedron
        )
    }
}

impl std::fmt::Display for ShapeKind {
    /// Formats as the core wire string, like [`ShapeKind::as_str`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ShapeKind {
    type Err = ();

    /// Parses a core wire string; see [`ShapeKind::from_wire_str`].
    fn from_str(wire: &str) -> Result<Self, ()> {
        Self::from_wire_str(wire).ok_or(())
    }
}

/// A shape clip as the panel/new-clip workflow sees it: placement plus
/// kind, before a project id and track id exist. The project-file
/// mirror is [`model::ShapeClip`]; convert with [`Self::to_model`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShapeClipView {
    /// Shape kind; serialises as its core wire string.
    pub kind: ShapeKind,
    /// Start time in seconds (`>= 0` after sanitising).
    pub start_time: f64,
    /// Duration in seconds ([`DEFAULT_DURATION_SEC`] when invalid).
    pub duration: f64,
}

impl ShapeClipView {
    /// Construct with sanitized placement: start clamped to `>= 0`
    /// (non-finite -> 0), duration falling back to
    /// [`DEFAULT_DURATION_SEC`] when non-finite or non-positive.
    pub fn new(kind: ShapeKind, start_time: f64, duration: f64) -> Self {
        Self {
            kind,
            start_time: sanitize_sec(start_time),
            duration: if duration.is_finite() && duration > 0.0 {
                duration
            } else {
                DEFAULT_DURATION_SEC
            },
        }
    }

    pub fn end_time(&self) -> f64 {
        self.start_time + self.duration
    }

    /// Half-open visibility: visible at `start_time`, gone at
    /// `end_time`. Non-finite times/durations (or a non-positive
    /// duration) are never visible.
    pub fn is_visible_at(&self, time_sec: f64) -> bool {
        time_sec.is_finite()
            && self.start_time.is_finite()
            && self.duration.is_finite()
            && self.duration > 0.0
            && time_sec >= self.start_time
            && time_sec < self.end_time()
    }

    /// Convert to a project-file [`model::ShapeClip`] on track
    /// `track_id` with the given clip `id`. Pure: the view is
    /// sanitised on a copy, never mutated. Style/transform defaults
    /// are core's (see the module docs); `polygon` gets a default
    /// closed hexagon point list and `path` a two-point diagonal.
    pub fn to_model(&self, id: &str, track_id: &str) -> model::ShapeClip {
        let clean = Self::new(self.kind, self.start_time, self.duration);
        let (points, closed) = match clean.kind {
            ShapeKind::Polygon => (Some(default_polygon_points()), Some(true)),
            ShapeKind::Path => (Some(default_path_points()), None),
            _ => (None, None),
        };
        model::ShapeClip {
            id: id.to_string(),
            track_id: track_id.to_string(),
            start_time: clean.start_time,
            duration: clean.duration,
            clip_type: "shape".to_string(),
            shape_type: clean.kind.as_str().to_string(),
            style: default_shape_style(),
            transform: default_transform(clean.kind),
            keyframes: Vec::new(),
            effects: None,
            blend_mode: None,
            blend_opacity: None,
            emphasis_animation: None,
            metadata: None,
            points,
            path_data: None,
            closed,
            extent: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Create a shape clip view of `kind` starting at `at_sec` (seconds,
/// sanitised to `>= 0`) with the default [`DEFAULT_DURATION_SEC`]
/// duration. Pure; inserts nothing and assigns no id/track — see
/// [`ShapeClipView::to_model`].
pub fn make_shape_clip(kind: ShapeKind, at_sec: f64) -> ShapeClipView {
    ShapeClipView::new(kind, at_sec, DEFAULT_DURATION_SEC)
}

/// Core `DEFAULT_SHAPE_STYLE` as the opaque `style` object
/// [`model::ShapeClip`] carries.
fn default_shape_style() -> Value {
    let fill = DEFAULT_FILL_COLOR;
    let stroke = DEFAULT_STROKE_COLOR;
    let width = DEFAULT_STROKE_WIDTH;
    serde_json::json!({
        "fill": {"type": "solid", "color": fill, "opacity": 1},
        "stroke": {"color": stroke, "width": width, "opacity": 1},
    })
}

/// Core `DEFAULT_GRAPHIC_TRANSFORM` (centred, unit scale), with the
/// web panel's `rotate3d` tilt added for `mesh-*` kinds.
fn default_transform(kind: ShapeKind) -> model::Transform {
    model::Transform {
        position: model::Point { x: 0.5, y: 0.5 },
        scale: model::Point { x: 1.0, y: 1.0 },
        rotation: 0.0,
        anchor: model::Point { x: 0.5, y: 0.5 },
        opacity: 1.0,
        border_radius: None,
        fit_mode: None,
        rotate_3d: kind.is_mesh().then_some(model::Point3 {
            x: -18.0,
            y: 28.0,
            z: 0.0,
        }),
        perspective: None,
        transform_style: None,
        crop: None,
        extra: BTreeMap::new(),
    }
}

/// Default hexagon for a fresh `polygon` (normalised 0..1 points,
/// centred on 0.5/0.5); core draws nothing for a point-less polygon.
fn default_polygon_points() -> Value {
    serde_json::json!([
        {"x": 1.0, "y": 0.5},
        {"x": 0.75, "y": 0.933},
        {"x": 0.25, "y": 0.933},
        {"x": 0.0, "y": 0.5},
        {"x": 0.25, "y": 0.067},
        {"x": 0.75, "y": 0.067},
    ])
}

/// Default two-point diagonal for a fresh `path` (normalised 0..1
/// points, open).
fn default_path_points() -> Value {
    serde_json::json!([
        {"x": 0.15, "y": 0.85},
        {"x": 0.85, "y": 0.15},
    ])
}

/// What the shapes panel asks the app to do, returned by
/// [`render_shapes_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShapesAction {
    /// A shape button was clicked: insert a new clip of this kind at
    /// the playhead.
    Add(ShapeKind),
    /// Nothing was chosen this frame.
    #[default]
    None,
}

impl ShapesAction {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// The chosen shape kind, when a button was clicked.
    pub fn kind(&self) -> Option<ShapeKind> {
        match self {
            Self::Add(kind) => Some(*kind),
            Self::None => None,
        }
    }
}

/// Render the shapes panel into `ui`: a heading, a 3-column grid of
/// 2D-shape buttons, then a "3D objects" section with the `mesh-*`
/// buttons. Clicking a button returns [`ShapesAction::Add`] with that
/// button's kind (the first click in a frame wins); otherwise the
/// action is [`ShapesAction::None`]. Stateless — the caller owns
/// inserting the clip (see [`make_shape_clip`]).
pub fn render_shapes_panel(ui: &mut Ui) -> ShapesAction {
    let mut pending: Option<ShapeKind> = None;

    ui.heading("Shapes");
    ui.separator();

    Grid::new("shapes_grid")
        .num_columns(3)
        .spacing([6.0, 6.0])
        .show(ui, |ui| {
            for (index, kind) in SHAPE_KINDS_2D.iter().enumerate() {
                if ui.button(kind.label()).clicked() && pending.is_none() {
                    pending = Some(*kind);
                }
                if (index + 1) % 3 == 0 {
                    ui.end_row();
                }
            }
        });

    ui.add_space(8.0);
    ui.label("3D objects");

    Grid::new("meshes_grid")
        .num_columns(3)
        .spacing([6.0, 6.0])
        .show(ui, |ui| {
            for (index, kind) in MESH_KINDS.iter().enumerate() {
                if ui.button(kind.label()).clicked() && pending.is_none() {
                    pending = Some(*kind);
                }
                if (index + 1) % 3 == 0 {
                    ui.end_row();
                }
            }
        });

    match pending {
        Some(kind) => ShapesAction::Add(kind),
        None => ShapesAction::None,
    }
}

// ---------------------------------------------------------------------------
// Preview overlay painting
// ---------------------------------------------------------------------------

fn default_overlay_duration_sec() -> f64 {
    DEFAULT_DURATION_SEC
}

fn default_overlay_rect_frac() -> [f32; 4] {
    [0.25, 0.25, 0.5, 0.5]
}

/// Core `DEFAULT_SHAPE_STYLE` fill (`#3b82f6`) as linear RGBA.
fn default_overlay_fill_rgba() -> [f32; 4] {
    [59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0, 1.0]
}

/// Core `DEFAULT_SHAPE_STYLE` stroke (`#1d4ed8`) as linear RGBA.
fn default_overlay_stroke_rgba() -> [f32; 4] {
    [29.0 / 255.0, 78.0 / 255.0, 216.0 / 255.0, 1.0]
}

fn default_overlay_stroke_width_px() -> f32 {
    DEFAULT_STROKE_WIDTH as f32
}

/// A shape clip as the preview overlay sees it: placement, kind,
/// picture-normalized rect, and fill/stroke style. Distinct from
/// [`ShapeClipView`] (placement before an id exists, no picture rect
/// or colours) and from `model::ShapeClip` (the project-file mirror);
/// the integrator maps between them. Colours are RGBA `[f32; 4]` with
/// linear 0..=1 channels (straight alpha), like `text_clip` styles,
/// and are converted (clamped) at paint time via
/// `text_clip::color32_from_rgba`.
///
/// Serde: every field has a default (the [`Default`] impl's values —
/// centred half-size rect, core default fill/stroke), so partial JSON
/// still loads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapeOverlayClip {
    #[serde(default)]
    pub id: String,
    /// Start time in seconds.
    #[serde(default)]
    pub start_sec: f64,
    /// Duration in seconds ([`DEFAULT_DURATION_SEC`] when invalid).
    #[serde(default = "default_overlay_duration_sec")]
    pub duration_sec: f64,
    #[serde(default)]
    pub kind: ShapeKind,
    /// `[x, y, w, h]` normalized 0..1 of the picture rect; see
    /// [`shape_rect`].
    #[serde(default = "default_overlay_rect_frac")]
    pub rect_frac: [f32; 4],
    /// Fill colour, RGBA linear 0..=1.
    #[serde(default = "default_overlay_fill_rgba")]
    pub fill_rgba: [f32; 4],
    /// Stroke colour, RGBA linear 0..=1.
    #[serde(default = "default_overlay_stroke_rgba")]
    pub stroke_rgba: [f32; 4],
    /// Stroke width in px (screen-space, like text font sizes).
    #[serde(default = "default_overlay_stroke_width_px")]
    pub stroke_width_px: f32,
}

impl Default for ShapeOverlayClip {
    fn default() -> Self {
        Self {
            id: String::new(),
            start_sec: 0.0,
            duration_sec: default_overlay_duration_sec(),
            kind: ShapeKind::default(),
            rect_frac: default_overlay_rect_frac(),
            fill_rgba: default_overlay_fill_rgba(),
            stroke_rgba: default_overlay_stroke_rgba(),
            stroke_width_px: default_overlay_stroke_width_px(),
        }
    }
}

impl ShapeOverlayClip {
    /// Construct with sanitized placement: start clamped to `>= 0`
    /// (non-finite -> 0, same rule as [`ShapeClipView::new`]), duration
    /// falling back to [`DEFAULT_DURATION_SEC`] when non-finite or
    /// non-positive. Rect/colours/width are stored raw and sanitized
    /// at paint/layout time (see [`shape_rect`]).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        start_sec: f64,
        duration_sec: f64,
        kind: ShapeKind,
        rect_frac: [f32; 4],
        fill_rgba: [f32; 4],
        stroke_rgba: [f32; 4],
        stroke_width_px: f32,
    ) -> Self {
        Self {
            id: id.into(),
            start_sec: sanitize_sec(start_sec),
            duration_sec: if duration_sec.is_finite() && duration_sec > 0.0 {
                duration_sec
            } else {
                DEFAULT_DURATION_SEC
            },
            kind,
            rect_frac,
            fill_rgba,
            stroke_rgba,
            stroke_width_px,
        }
    }

    /// Start clamped to `>= 0` (non-finite -> 0), as in
    /// `text_clip::TextClip::is_visible_at`, so raw struct literals
    /// behave like constructed ones.
    fn clamped_start_sec(&self) -> f64 {
        if self.start_sec.is_finite() {
            self.start_sec.max(0.0)
        } else {
            0.0
        }
    }

    pub fn end_sec(&self) -> f64 {
        self.clamped_start_sec() + self.duration_sec
    }

    /// Alias for [`Self::end_sec`], matching `ShapeClipView::end_time`
    /// and `text_clip::TextClip::end_time` naming.
    pub fn end_time(&self) -> f64 {
        self.end_sec()
    }

    /// Half-open visibility: visible at the (clamped) start, gone at
    /// start + duration. Non-finite times/durations (or a
    /// non-positive duration) are never visible.
    pub fn is_visible_at(&self, time_sec: f64) -> bool {
        if !time_sec.is_finite()
            || !self.start_sec.is_finite()
            || !self.duration_sec.is_finite()
            || self.duration_sec <= 0.0
        {
            return false;
        }
        let start = self.clamped_start_sec();
        time_sec >= start && time_sec < start + self.duration_sec
    }
}

/// The clips visible at `time_sec`, in slice order. Pure.
pub fn visible_shape_clips(
    clips: &[ShapeOverlayClip],
    time_sec: f64,
) -> Vec<&ShapeOverlayClip> {
    clips
        .iter()
        .filter(|clip| clip.is_visible_at(time_sec))
        .collect()
}

/// Stroke width to paint with: the clip's width when finite and
/// positive, else core's [`DEFAULT_STROKE_WIDTH`] (so a `line` never
/// gets a zero/invisible or non-finite stroke from crafted data).
fn sanitize_stroke_width_px(width_px: f32) -> f32 {
    if width_px.is_finite() && width_px > 0.0 {
        width_px
    } else {
        DEFAULT_STROKE_WIDTH as f32
    }
}

/// A star radius to paint with: finite positive radii verbatim,
/// anything else (non-finite or non-positive) becomes 0.
fn sanitize_radius(radius: f32) -> f32 {
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.0
    }
}

/// Map a clip's normalized `[x, y, w, h]` rect into `picture`,
/// clamped inside it: a partially off-picture shape is cut at the
/// picture edge, a fully off-picture one vanishes. Pure.
///
/// A non-finite `picture`, a degenerate (zero/negative-area)
/// `picture`, any non-finite `rect_frac` component, or a
/// non-positive rect width/height yields the empty rect
/// (`Rect::ZERO`, not `is_positive()`). Finite-but-huge fractions saturate
/// through the coordinate clamps instead of overflowing.
pub fn shape_rect(picture: Rect, clip: &ShapeOverlayClip) -> Rect {
    if !picture.is_finite() || picture.width() <= 0.0 || picture.height() <= 0.0 {
        return Rect::ZERO;
    }
    let [x, y, w, h] = clip.rect_frac;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return Rect::ZERO;
    }
    // Clamp bounds are the finite picture edges (min <= max because
    // the picture passed the positive-size check), so `f32::clamp`
    // cannot panic; huge finite fractions overflow to ±inf here and
    // clamp onto the edges.
    let left = (picture.left() + x * picture.width()).clamp(picture.left(), picture.right());
    let right = (picture.left() + (x + w) * picture.width()).clamp(picture.left(), picture.right());
    let top = (picture.top() + y * picture.height()).clamp(picture.top(), picture.bottom());
    let bottom =
        (picture.top() + (y + h) * picture.height()).clamp(picture.top(), picture.bottom());
    if right <= left || bottom <= top {
        return Rect::ZERO;
    }
    Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom))
}

/// The 10 points of a 5-point star around `center`: outer radius at
/// even indices, inner radius at odd ones, stepping PI/5 per point
/// (core `drawStar` in `graphics-engine.ts`). With `rotation == 0`
/// the first point is straight up (`center.y - r_outer`); `rotation`
/// is in radians, clockwise on screen (y down). Pure.
///
/// Degenerate inputs never panic and stay finite: a non-finite
/// center becomes `Pos2::ZERO`, non-finite/non-positive radii become
/// 0 (that point sits on the center), and a non-finite rotation is
/// treated as 0.
pub fn star_points(center: Pos2, r_outer: f32, r_inner: f32, rotation: f32) -> [Pos2; 10] {
    let center = if center.is_finite() { center } else { Pos2::ZERO };
    let r_outer = sanitize_radius(r_outer);
    let r_inner = sanitize_radius(r_inner);
    let rotation = if rotation.is_finite() { rotation } else { 0.0 };
    let mut points = [Pos2::ZERO; 10];
    for (index, point) in points.iter_mut().enumerate() {
        let radius = if index % 2 == 0 { r_outer } else { r_inner };
        let angle =
            rotation - std::f32::consts::FRAC_PI_2 + index as f32 * (std::f32::consts::PI / 5.0);
        *point = Pos2::new(
            center.x + angle.cos() * radius,
            center.y + angle.sin() * radius,
        );
    }
    points
}

/// Draw every clip visible at `time_sec` over the picture `rect`:
/// the shape for each clip's [`ShapeKind`] filled with `fill_rgba`
/// and stroked with `stroke_rgba` at `stroke_width_px` (sanitized).
///
/// Each clip is re-checked against `time_sec` (half-open
/// `[start_sec, start_sec + duration_sec)`, like text clips), so
/// passing the full list is fine. Painting is clipped to `rect`
/// (`with_clip_rect`, mirroring `text_clip::render_preview_overlay`):
/// strokes centred on a shape that touches the picture edge cannot
/// paint outside it. A non-finite or degenerate (zero/negative-area)
/// `rect` paints nothing.
///
/// Kinds: `Rect` (and the `mesh-*` kinds, as a rect placeholder) via
/// rect filled + stroke, `Circle` via `Painter::circle` (radius =
/// half the smaller side), `Ellipse` via one `Shape::Ellipse`
/// (egui 0.29 has no combined ellipse constructor/`Painter::ellipse`
/// — only `ellipse_filled`/`ellipse_stroke` on `Shape`, combined
/// here through `EllipseShape`), `Triangle` via
/// `Shape::convex_polygon`, `Star` via [`star_points`] (centre-fan
/// triangles plus a closed outline — `convex_polygon`'s fan fill
/// from the first vertex spills outside a concave star), `Line` as
/// a thick horizontal midline segment (core's box line), `Arrow` via
/// `Painter::arrow`, `Polygon` as the regular hexagon of
/// [`ShapeClipView::to_model`]'s default points, and `Path` as the
/// default two-point diagonal, both in stroke colour.
///
/// Call-site: paint after the frame texture, next to the text
/// overlay, over the same resolved picture rect; see the module docs.
pub fn render_shape_overlay(
    painter: &Painter,
    picture: Rect,
    clips: &[ShapeOverlayClip],
    time_sec: f64,
) {
    if !picture.is_finite() || picture.width() <= 0.0 || picture.height() <= 0.0 {
        return;
    }
    for clip in visible_shape_clips(clips, time_sec) {
        let rect = shape_rect(picture, clip);
        if !rect.is_positive() {
            continue;
        }
        let fill = color32_from_rgba(clip.fill_rgba);
        let stroke = Stroke::new(
            sanitize_stroke_width_px(clip.stroke_width_px),
            color32_from_rgba(clip.stroke_rgba),
        );
        let clipped = painter.with_clip_rect(picture);
        match clip.kind {
            // `mesh-*` kinds have no 2D primitive: filled/stroked
            // rect placeholder so the clip is still visible.
            ShapeKind::Rect
            | ShapeKind::MeshCube
            | ShapeKind::MeshSphere
            | ShapeKind::MeshTorus
            | ShapeKind::MeshCone
            | ShapeKind::MeshCylinder
            | ShapeKind::MeshIcosahedron => {
                clipped.rect_filled(rect, 0.0, fill);
                clipped.rect_stroke(rect, 0.0, stroke);
            }
            ShapeKind::Circle => {
                let radius = rect.width().min(rect.height()) / 2.0;
                clipped.circle(rect.center(), radius, fill, stroke);
            }
            ShapeKind::Ellipse => {
                clipped.add(Shape::Ellipse(EllipseShape {
                    center: rect.center(),
                    radius: Vec2::new(rect.width() / 2.0, rect.height() / 2.0),
                    fill,
                    stroke,
                }));
            }
            ShapeKind::Line => {
                clipped.line_segment(
                    [
                        Pos2::new(rect.left(), rect.center().y),
                        Pos2::new(rect.right(), rect.center().y),
                    ],
                    stroke,
                );
            }
            ShapeKind::Triangle => {
                let points = vec![
                    Pos2::new(rect.center().x, rect.top()),
                    Pos2::new(rect.right(), rect.bottom()),
                    Pos2::new(rect.left(), rect.bottom()),
                ];
                clipped.add(Shape::convex_polygon(points, fill, stroke));
            }
            ShapeKind::Star => {
                let center = rect.center();
                let r_outer = rect.width().min(rect.height()) / 2.0;
                let points = star_points(center, r_outer, r_outer * 0.5, 0.0);
                // Centre fan: each (center, p_i, p_i+1) slice is a
                // convex triangle and the slices tile the concave
                // star exactly; `convex_polygon` on the 10 points
                // would fan from p0 and spill outside it.
                for index in 0..points.len() {
                    let slice = vec![center, points[index], points[(index + 1) % points.len()]];
                    clipped.add(Shape::convex_polygon(slice, fill, Stroke::NONE));
                }
                clipped.add(Shape::Path(PathShape::closed_line(
                    points.to_vec(),
                    stroke,
                )));
            }
            ShapeKind::Arrow => {
                clipped.arrow(
                    Pos2::new(rect.left(), rect.center().y),
                    Vec2::new(rect.width(), 0.0),
                    stroke,
                );
            }
            ShapeKind::Polygon => {
                // Regular hexagon inscribed in the rect — the pixel
                // form of `default_polygon_points` (angle 0 first).
                let center = rect.center();
                let mut points = Vec::with_capacity(6);
                for index in 0..6 {
                    let angle = index as f32 * (std::f32::consts::TAU / 6.0);
                    points.push(Pos2::new(
                        center.x + angle.cos() * rect.width() / 2.0,
                        center.y + angle.sin() * rect.height() / 2.0,
                    ));
                }
                clipped.add(Shape::convex_polygon(points, fill, stroke));
            }
            ShapeKind::Path => {
                // The default two-point diagonal of
                // `default_path_points`, in stroke colour.
                let start = rect.min + Vec2::new(rect.width() * 0.15, rect.height() * 0.85);
                let end = rect.min + Vec2::new(rect.width() * 0.85, rect.height() * 0.15);
                clipped.line_segment([start, end], stroke);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `SHAPE_TYPES` from `packages/core/src/graphics/types.ts`
    /// (lines 134-150), in order — the wire strings the kinds must
    /// match (and the values `model::ShapeClip.shape_type` carries).
    const CORE_SHAPE_TYPES: [&str; 15] = [
        "rectangle",
        "circle",
        "ellipse",
        "triangle",
        "arrow",
        "line",
        "polygon",
        "path",
        "star",
        "mesh-cube",
        "mesh-sphere",
        "mesh-torus",
        "mesh-cone",
        "mesh-cylinder",
        "mesh-icosahedron",
    ];

    // --- kind wire strings -------------------------------------------------

    #[test]
    fn kind_wire_strings_match_core_shape_types() {
        assert_eq!(ShapeKind::ALL.len(), 15);
        let wires: Vec<&str> = ShapeKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(wires.as_slice(), CORE_SHAPE_TYPES.as_slice());

        // The kinds named in the spec, spot-checked individually.
        // Note `Rect`'s wire string is "rectangle", not "rect", and
        // `Star` really is a core shape type.
        assert_eq!(ShapeKind::Rect.as_str(), "rectangle");
        assert_eq!(ShapeKind::Circle.as_str(), "circle");
        assert_eq!(ShapeKind::Triangle.as_str(), "triangle");
        assert_eq!(ShapeKind::Line.as_str(), "line");
        assert_eq!(ShapeKind::Arrow.as_str(), "arrow");
        assert_eq!(ShapeKind::Star.as_str(), "star");

        // Round-trip every kind through its wire string.
        for kind in ShapeKind::ALL.iter().copied() {
            assert_eq!(ShapeKind::from_wire_str(kind.as_str()), Some(kind));
            assert_eq!(kind.wire_str(), kind.as_str());
            assert_eq!(kind.to_string(), kind.as_str());
            assert!(!kind.label().is_empty(), "{kind:?}");
            assert_eq!(kind.is_mesh(), kind.as_str().starts_with("mesh-"));
        }

        // Serde uses the same wire strings.
        assert_eq!(
            serde_json::to_string(&ShapeKind::Rect).unwrap(),
            "\"rectangle\""
        );
        assert_eq!(
            serde_json::to_string(&ShapeKind::MeshCube).unwrap(),
            "\"mesh-cube\""
        );
        assert_eq!(
            serde_json::from_str::<ShapeKind>("\"star\"").unwrap(),
            ShapeKind::Star
        );

        // Labels are button-ready and unique.
        use std::collections::BTreeSet;
        let labels: BTreeSet<&str> = ShapeKind::ALL.iter().map(|k| k.label()).collect();
        assert_eq!(labels.len(), 15);
    }

    #[test]
    fn kind_parsing_rejects_non_core_spellings() {
        assert_eq!(ShapeKind::from_wire_str("rect"), None);
        assert_eq!(ShapeKind::from_wire_str("Rectangle"), None);
        assert_eq!(ShapeKind::from_wire_str("mesh_cube"), None);
        assert_eq!(ShapeKind::from_wire_str(""), None);
        assert_eq!(ShapeKind::from_wire_str("star "), None);
        assert_eq!("star".parse::<ShapeKind>(), Ok(ShapeKind::Star));
        assert_eq!("nope".parse::<ShapeKind>(), Err(()));
        assert_eq!(ShapeKind::default(), ShapeKind::Rect);
    }

    #[test]
    fn panel_sections_partition_all_kinds() {
        assert_eq!(SHAPE_KINDS_2D.len(), 9);
        assert_eq!(MESH_KINDS.len(), 6);
        let mut sectioned: Vec<ShapeKind> = SHAPE_KINDS_2D.to_vec();
        sectioned.extend(MESH_KINDS.iter().copied());
        assert_eq!(sectioned, SHAPE_KINDS.to_vec());
        assert!(SHAPE_KINDS_2D.iter().all(|kind| !kind.is_mesh()));
        assert!(MESH_KINDS.iter().all(|kind| kind.is_mesh()));
    }

    // --- creation (make_shape_clip) ----------------------------------------

    #[test]
    fn make_shape_clip_defaults_to_five_seconds_at_start() {
        let view = make_shape_clip(ShapeKind::Rect, 2.5);
        assert_eq!(view.kind, ShapeKind::Rect);
        assert_eq!(view.start_time, 2.5);
        assert_eq!(view.duration, DEFAULT_DURATION_SEC);
        assert_eq!(view.duration, 5.0);
        assert_eq!(view.end_time(), 7.5);
        assert!(view.is_visible_at(2.5));
        assert!(view.is_visible_at(7.499));
        assert!(!view.is_visible_at(7.5), "half-open interval");
        assert!(!view.is_visible_at(2.499));
    }

    #[test]
    fn make_shape_clip_sanitizes_bad_start_times() {
        for bad in [-3.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(make_shape_clip(ShapeKind::Star, bad).start_time, 0.0, "{bad}");
        }
        // `new` applies the same rule to a hand-picked duration.
        assert_eq!(
            ShapeClipView::new(ShapeKind::Line, 1.0, f64::NAN).duration,
            DEFAULT_DURATION_SEC
        );
        assert_eq!(
            ShapeClipView::new(ShapeKind::Line, 1.0, 0.0).duration,
            DEFAULT_DURATION_SEC
        );
        assert_eq!(ShapeClipView::new(ShapeKind::Line, 1.0, 2.0).duration, 2.0);
    }

    #[test]
    fn view_serde_round_trips_with_wire_kind() {
        let view = make_shape_clip(ShapeKind::Star, 1.5);
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains("\"kind\":\"star\""), "{json}");
        let back: ShapeClipView = serde_json::from_str(&json).unwrap();
        assert_eq!(back, view);
    }

    // --- model conversion ----------------------------------------------------

    #[test]
    fn to_model_maps_all_fields() {
        let view = make_shape_clip(ShapeKind::Circle, 1.0);
        let model = view.to_model("shape-1", "track-gfx");

        assert_eq!(model.id, "shape-1");
        assert_eq!(model.track_id, "track-gfx");
        assert_eq!(model.start_time, 1.0);
        assert_eq!(model.duration, DEFAULT_DURATION_SEC);
        assert_eq!(model.clip_type, "shape");
        assert_eq!(model.shape_type, "circle");
        assert!(model.keyframes.is_empty());
        assert_eq!(model.effects, None);
        assert_eq!(model.points, None);
        assert_eq!(model.path_data, None);
        assert_eq!(model.closed, None);
        assert_eq!(model.extent, None);
        assert!(model.extra.is_empty());

        // Core DEFAULT_SHAPE_STYLE.
        assert_eq!(model.style["fill"]["type"], serde_json::json!("solid"));
        assert_eq!(
            model.style["fill"]["color"],
            serde_json::json!(DEFAULT_FILL_COLOR)
        );
        assert_eq!(model.style["fill"]["opacity"], serde_json::json!(1));
        assert_eq!(
            model.style["stroke"]["color"],
            serde_json::json!(DEFAULT_STROKE_COLOR)
        );
        assert_eq!(model.style["stroke"]["width"].as_f64(), Some(DEFAULT_STROKE_WIDTH));
        assert_eq!(model.style["stroke"]["opacity"], serde_json::json!(1));

        // Core DEFAULT_GRAPHIC_TRANSFORM.
        assert_eq!(model.transform.position, model::Point { x: 0.5, y: 0.5 });
        assert_eq!(model.transform.scale, model::Point { x: 1.0, y: 1.0 });
        assert_eq!(model.transform.anchor, model::Point { x: 0.5, y: 0.5 });
        assert_eq!(model.transform.rotation, 0.0);
        assert_eq!(model.transform.opacity, 1.0);
        assert_eq!(model.transform.rotate_3d, None);

        // Serialised with the project-file key spellings.
        let json = serde_json::to_string(&model).unwrap();
        assert!(json.contains("\"type\":\"shape\""), "{json}");
        assert!(json.contains("\"shapeType\":\"circle\""), "{json}");
        assert!(json.contains("\"trackId\":\"track-gfx\""), "{json}");
        assert!(json.contains("\"startTime\":1.0"), "{json}");
    }

    #[test]
    fn to_model_mesh_kinds_carry_wire_type_and_rotate3d_tilt() {
        for kind in MESH_KINDS {
            let model = make_shape_clip(kind, 0.0).to_model("m1", "track-gfx");
            assert_eq!(model.shape_type, kind.as_str(), "{kind:?}");
            assert_eq!(
                model.transform.rotate_3d,
                Some(model::Point3 {
                    x: -18.0,
                    y: 28.0,
                    z: 0.0
                }),
                "{kind:?}"
            );
            assert_eq!(model.points, None, "{kind:?}");
            assert_eq!(model.closed, None, "{kind:?}");
        }
    }

    #[test]
    fn to_model_polygon_and_path_get_default_geometry() {
        let polygon = make_shape_clip(ShapeKind::Polygon, 0.0).to_model("p1", "track-gfx");
        assert_eq!(polygon.shape_type, "polygon");
        let points = polygon.points.as_ref().expect("polygon points");
        assert_eq!(points.as_array().expect("points array").len(), 6);
        assert_eq!(points[0]["x"].as_f64(), Some(1.0));
        assert_eq!(points[0]["y"].as_f64(), Some(0.5));
        assert_eq!(polygon.closed, Some(true));
        assert_eq!(polygon.path_data, None);

        let path = make_shape_clip(ShapeKind::Path, 0.0).to_model("p2", "track-gfx");
        assert_eq!(path.shape_type, "path");
        let points = path.points.as_ref().expect("path points");
        assert_eq!(points.as_array().expect("points array").len(), 2);
        assert_eq!(points[0]["x"].as_f64(), Some(0.15));
        assert_eq!(points[0]["y"].as_f64(), Some(0.85));
        assert_eq!(path.closed, None, "path starts open");
        assert_eq!(path.path_data, None);
    }

    #[test]
    fn to_model_sanitizes_without_mutating_the_view() {
        // Raw, unsanitised values (straight field writes): conversion
        // sanitises on its copy and leaves the input untouched.
        let raw = ShapeClipView {
            kind: ShapeKind::Star,
            start_time: -2.0,
            duration: f64::NAN,
        };
        let model = raw.to_model("s1", "track-gfx");
        assert_eq!(model.start_time, 0.0);
        assert_eq!(model.duration, DEFAULT_DURATION_SEC);
        assert_eq!(model.shape_type, "star");
        assert_eq!(raw.start_time, -2.0);
        assert!(raw.duration.is_nan(), "pure: input untouched");
    }

    // --- panel action --------------------------------------------------------

    #[test]
    fn action_accessors() {
        let none = ShapesAction::None;
        assert!(none.is_none());
        assert_eq!(none.kind(), None);
        assert_eq!(ShapesAction::default(), none);

        let add = ShapesAction::Add(ShapeKind::Arrow);
        assert!(!add.is_none());
        assert_eq!(add.kind(), Some(ShapeKind::Arrow));

        // The workflow the panel feeds: Add(kind) at the playhead.
        let view = make_shape_clip(add.kind().expect("kind"), 3.0);
        assert_eq!(view.to_model("shape-9", "track-gfx").shape_type, "arrow");
    }

    // --- preview overlay -----------------------------------------------------

    fn overlay_clip(kind: ShapeKind, rect_frac: [f32; 4]) -> ShapeOverlayClip {
        ShapeOverlayClip {
            id: "s1".to_string(),
            start_sec: 2.0,
            duration_sec: 3.0,
            kind,
            rect_frac,
            fill_rgba: [1.0, 0.0, 0.0, 1.0],
            stroke_rgba: [0.0, 0.0, 1.0, 1.0],
            stroke_width_px: 2.0,
        }
    }

    fn picture() -> Rect {
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 400.0))
    }

    #[test]
    fn overlay_clip_defaults_match_core_shape_style() {
        let clip = ShapeOverlayClip::default();
        assert_eq!(clip.kind, ShapeKind::Rect);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(clip.rect_frac, [0.25, 0.25, 0.5, 0.5]);
        // Core DEFAULT_SHAPE_STYLE: #3b82f6 fill, #1d4ed8 stroke/2.
        assert_eq!(
            clip.fill_rgba,
            [59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0, 1.0]
        );
        assert_eq!(
            clip.stroke_rgba,
            [29.0 / 255.0, 78.0 / 255.0, 216.0 / 255.0, 1.0]
        );
        assert_eq!(clip.stroke_width_px, DEFAULT_STROKE_WIDTH as f32);
        // Partial JSON loads with the same defaults.
        let loaded: ShapeOverlayClip = serde_json::from_str("{}").unwrap();
        assert_eq!(loaded, clip);
        // Stroke-width sanitizer: positive finite verbatim, else default.
        assert_eq!(sanitize_stroke_width_px(3.5), 3.5);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                sanitize_stroke_width_px(bad),
                DEFAULT_STROKE_WIDTH as f32,
                "{bad}"
            );
        }
    }

    #[test]
    fn overlay_clip_new_sanitizes_times() {
        let clip = ShapeOverlayClip::new(
            "x",
            -3.0,
            f64::NAN,
            ShapeKind::Star,
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            0.0,
        );
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(clip.end_sec(), DEFAULT_DURATION_SEC);
        assert_eq!(clip.end_time(), clip.end_sec());
    }

    #[test]
    fn shape_rect_maps_normalized_frac_into_picture() {
        let clip = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(
            shape_rect(picture(), &clip),
            Rect::from_min_max(Pos2::new(300.0, 150.0), Pos2::new(700.0, 350.0))
        );
        let full = overlay_clip(ShapeKind::Ellipse, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(shape_rect(picture(), &full), picture());
    }

    #[test]
    fn shape_rect_clamps_inside_picture() {
        // Partially off the left/bottom edges: cut at the edge.
        let clip = overlay_clip(ShapeKind::Rect, [-0.25, 0.75, 0.5, 0.5]);
        let rect = shape_rect(picture(), &clip);
        assert_eq!(
            rect,
            Rect::from_min_max(Pos2::new(100.0, 350.0), Pos2::new(300.0, 450.0))
        );
        assert!(picture().contains_rect(rect));

        // Partially off the right edge.
        let clip = overlay_clip(ShapeKind::Rect, [0.75, 0.0, 0.5, 0.5]);
        let rect = shape_rect(picture(), &clip);
        assert_eq!(
            rect,
            Rect::from_min_max(Pos2::new(700.0, 50.0), Pos2::new(900.0, 250.0))
        );
        assert!(picture().contains_rect(rect));

        // Fully off-picture (either side) vanishes to the empty rect.
        for frac in [[2.0, 0.0, 0.5, 0.5], [0.25, -1.0, 0.5, 0.5], [-1.0, 0.0, 0.5, 0.5]] {
            let rect = shape_rect(picture(), &overlay_clip(ShapeKind::Rect, frac));
            assert_eq!(rect, Rect::ZERO, "frac {frac:?}");
            assert!(!rect.is_positive(), "frac {frac:?}");
        }
    }

    #[test]
    fn shape_rect_degenerate_inputs_are_empty() {
        for frac in [
            [f32::NAN, 0.0, 0.5, 0.5],
            [0.0, f32::INFINITY, 0.5, 0.5],
            [0.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 0.5, -1.0],
            [0.0, 0.0, f32::NAN, 0.5],
        ] {
            let rect = shape_rect(picture(), &overlay_clip(ShapeKind::Rect, frac));
            assert_eq!(rect, Rect::ZERO, "frac {frac:?}");
            assert!(!rect.is_positive() && rect.is_finite(), "frac {frac:?}");
        }
        let clip = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        for bad_picture in [
            Rect::NAN,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::ZERO),
            Rect::from_min_max(Pos2::new(900.0, 450.0), Pos2::new(100.0, 50.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(f32::INFINITY, 450.0)),
        ] {
            let rect = shape_rect(bad_picture, &clip);
            assert_eq!(rect, Rect::ZERO, "picture {bad_picture:?}");
            assert!(!rect.is_positive() && rect.is_finite(), "picture {bad_picture:?}");
        }
    }

    #[test]
    fn overlay_visibility_is_half_open_like_text_clips() {
        let clip = overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(clip.end_sec(), 5.0);
        assert!(clip.is_visible_at(2.0), "visible at start");
        assert!(clip.is_visible_at(4.999));
        assert!(!clip.is_visible_at(5.0), "gone at end (half-open)");
        assert!(!clip.is_visible_at(1.999));
        assert!(!clip.is_visible_at(f64::NAN));

        // Raw negative start clamps to 0, as in text_clip.
        let mut raw = clip.clone();
        raw.start_sec = -2.0;
        raw.duration_sec = 5.0;
        assert!(raw.is_visible_at(0.0));
        assert!(raw.is_visible_at(4.999));
        assert!(!raw.is_visible_at(5.0));

        // Non-positive / non-finite durations and starts never show.
        let mut bad = clip.clone();
        bad.duration_sec = 0.0;
        assert!(!bad.is_visible_at(2.5));
        bad.duration_sec = 3.0;
        bad.start_sec = f64::NAN;
        assert!(!bad.is_visible_at(2.5));

        // Slice filter keeps slice order and only visible clips.
        let mut future = clip.clone();
        future.id = "future".to_string();
        future.start_sec = 10.0;
        let mut past = clip.clone();
        past.id = "past".to_string();
        past.start_sec = 0.0;
        past.duration_sec = 1.0;
        let clips = vec![past, clip.clone(), future];
        let visible = visible_shape_clips(&clips, 2.5);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "s1");
        assert!(visible_shape_clips(&clips, f64::NAN).is_empty());
    }

    #[test]
    fn star_points_first_point_up_and_alternating_radii() {
        let center = Pos2::new(100.0, 100.0);
        let points = star_points(center, 50.0, 25.0, 0.0);
        // First point straight up.
        assert!((points[0].x - 100.0).abs() < 0.01, "{:?}", points[0]);
        assert!((points[0].y - 50.0).abs() < 0.01, "{:?}", points[0]);
        // Second point: inner radius at -54 degrees.
        assert!((points[1].x - 114.6946).abs() < 0.01, "{:?}", points[1]);
        assert!((points[1].y - 79.7746).abs() < 0.01, "{:?}", points[1]);
        // Alternating radii all the way round.
        for (index, point) in points.iter().enumerate() {
            let expected = if index % 2 == 0 { 50.0 } else { 25.0 };
            let distance = (*point - center).length();
            assert!(
                (distance - expected).abs() < 0.01,
                "point {index}: distance {distance}, expected {expected}"
            );
        }
        // Rotating by +90 degrees puts the first point to the right.
        let rotated = star_points(center, 50.0, 25.0, std::f32::consts::FRAC_PI_2);
        assert!((rotated[0].x - 150.0).abs() < 0.01, "{:?}", rotated[0]);
        assert!((rotated[0].y - 100.0).abs() < 0.01, "{:?}", rotated[0]);
    }

    #[test]
    fn star_points_degenerate_inputs_are_finite_and_on_center() {
        // Non-finite center/radii/rotation: zero center, zero radii.
        for point in star_points(
            Pos2::new(f32::NAN, f32::INFINITY),
            f32::NAN,
            -1.0,
            f32::NAN,
        ) {
            assert!(point.is_finite());
            assert_eq!(point, Pos2::ZERO);
        }
        // Finite center with bad radii: every point sits on it.
        let center = Pos2::new(30.0, 40.0);
        for point in star_points(center, -5.0, f32::INFINITY, 0.0) {
            assert_eq!(point, center);
        }
    }

    #[test]
    fn overlay_paint_smoke_all_kinds_and_degenerate_inputs() {
        let clips: Vec<ShapeOverlayClip> = SHAPE_KINDS
            .iter()
            .enumerate()
            .map(|(index, kind)| {
                ShapeOverlayClip::new(
                    format!("s{index}"),
                    2.0,
                    3.0,
                    *kind,
                    [0.1, 0.1, 0.5, 0.5],
                    [1.0, 0.0, 0.0, 1.0],
                    [0.0, 0.0, 1.0, 1.0],
                    2.0,
                )
            })
            .collect();
        // Visible clips with degenerate style/rect data: no panic.
        let mut degenerate = clips[0].clone();
        degenerate.id = "degenerate".to_string();
        degenerate.rect_frac = [f32::NAN, 0.0, 0.5, 0.5];
        degenerate.fill_rgba = [f32::NAN, 2.0, -1.0, 1.0];
        degenerate.stroke_width_px = f32::NAN;
        let mut invisible = clips[0].clone();
        invisible.id = "invisible".to_string();
        invisible.start_sec = 10.0;
        let mixed = vec![degenerate, invisible];

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_overlay(ui.painter(), picture(), &clips, 2.5);
                render_shape_overlay(ui.painter(), picture(), &mixed, 2.5);
                render_shape_overlay(ui.painter(), picture(), &clips, f64::NAN);
                render_shape_overlay(ui.painter(), picture(), &[], 2.5);
                render_shape_overlay(ui.painter(), Rect::NAN, &clips, 2.5);
                render_shape_overlay(ui.painter(), Rect::ZERO, &clips, 2.5);
            });
        });
    }
}
