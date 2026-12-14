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
//! Persistence bridge: [`overlay_clip_to_model`] /
//! [`model_to_overlay_clip`] map [`ShapeOverlayClip`] to/from the
//! project-file [`model::ShapeClip`] (`Project.shape_clips`). This
//! defines the transform-to-`rect_frac` mapping left as a TODO by the
//! app integrator: `transform.position` is the rect centre,
//! `transform.scale` is the rect size (picture fractions), and
//! `transform.anchor` is the point of the box sitting on the
//! position. Unknown model `shape_type`s preview as
//! [`ShapeKind::Rect`] (the T723 app fallback;
//! [`model_to_overlay_clip_strict`] returns `None` instead).
//! Everything the overlay cannot represent (points, keyframes,
//! effects, `extent`, rotation, ...) is dropped on import or
//! regenerated on export — see the mapper docs. The project-level
//! helpers [`add_shape_to_project`],
//! [`remove_shape_from_project`] and
//! [`sync_shape_clips_from_overlays`] apply that bridge to
//! `Project.shape_clips` directly; the graphics `track_id` is
//! chosen app-side (the overlay carries none) and stamped onto
//! every clip written — see those fns for the replace-all /
//! unknown-kind caveats. [`shapes_snapshot_from_project`] reads the
//! whole vec back as overlays, and [`apply_shapes_to_project`]
//! (the preferred write-back) upserts each overlay in place by id
//! or appends it — never deleting model clips — preserving the
//! model-only fields of a matched clip.
//!
//! Builtin shape presets (T1761): [`SHAPE_PRESETS`] holds one preset
//! per [`ShapeKind`] (snake-case ids, [`shape_preset_by_id`] lookup);
//! [`preset_clip`] builds a default [`ShapeOverlayClip`] from a
//! preset, and [`render_shape_preset_row`] renders one button per
//! preset, appending a preset clip with a fresh
//! `crate::project_io::fresh_id` id on click.
//!
//! SVG path import (T1669, migration 3.5.15 partial): [`parse_svg_path`]
//! parses the SVG `d` subset M/L/H/V/C/S/Q/T/A/Z (absolute and
//! relative, implicit repeats, arcs converted to cubics) into
//! [`ShapePointCommand`]s (all coordinates absolute), [`svg_path_bounds`]
//! returns the control-point hull of a command list, and
//! [`shape_overlay_from_svg_path`] builds a `path` [`ShapeOverlayClip`]
//! from `d`. The overlay type has no `points`/`path_data` field, so
//! that last step is documented-lossy: only kind/id/placement survive
//! (see its docs) — the original `d` is not stored there.
//!
//! SVG export (T1818): [`shape_to_svg_element`] renders a supported
//! [`ShapeOverlayClip`] (rect/circle/ellipse/triangle/line/star) as a
//! single self-closing SVG element string in canvas pixels for a
//! caller-supplied canvas size; unsupported kinds return `None`
//! (see its docs).
//!
//! Rect overlap (T1855): [`shape_rects_overlap`] /
//! [`shape_overlap_area_fraction`] test `[x, y, w, h]` rects for
//! positive-area intersection, and [`overlapping_shape_indices`]
//! lists the clips overlapping a given clip.
//!
//! Clip area (T2147): [`shape_area_fraction`] is one clip's
//! `rect_frac` box area `w * h` as a canvas fraction, and
//! [`shapes_total_area_fraction`] sums it over clips (overlaps
//! double-counted).
//!
//! Clip bounds (T1886): [`shape_clips_bounds`] unions the valid
//! clips' `[x, y, w, h]` rects into `[min_x, min_y, max_x, max_y]`
//! (distinct from the point hull [`svg_path_bounds`]), and
//! [`shape_bounds_area`] measures such a bounds box.
//!
//! Point hit-testing (T1934): [`topmost_shape_at_point`] /
//! [`shapes_at_point`] test a picture-fraction point against the
//! clips' `rect_frac` boxes (half-open, spatial only).
//!
//! At-time composition (T2003): [`shape_count_at_time`] is the
//! length of [`shape_clips_at_time`], and
//! [`shape_clips_bounds_at_time`] is [`shape_clips_bounds`] over
//! that visible slice — both delegate, so the half-open span rule
//! and the rect-validation rule each stay single-sourced.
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
use egui::{Button, Grid, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2};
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
        position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
        scale: model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 },
        rotation: 0.0,
        anchor: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
        opacity: 1.0,
        border_radius: None,
        fit_mode: None,
        rotate_3d: kind.is_mesh().then_some(model::Point3 { extra: std::collections::BTreeMap::new(),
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
/// inserting the clip (see [`make_shape_clip`]). For this catalog
/// plus the per-selected-shape z-order row over caller-owned clips
/// and selection, see [`render_shapes_panel_with_zorder`].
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
/// or colours) and from `model::ShapeClip` (the project-file mirror;
/// bridge: [`overlay_clip_to_model`] / [`model_to_overlay_clip`]).
/// Colours are RGBA `[f32; 4]` with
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

    /// Convert to a project-file [`model::ShapeClip`] on track
    /// `track_id`. Method form of [`overlay_clip_to_model`]; pure —
    /// `self` is sanitised on a copy, never mutated.
    pub fn to_model(&self, track_id: &str) -> model::ShapeClip {
        overlay_clip_to_model(self, track_id)
    }

    /// Preview clip from a project-file [`model::ShapeClip`].
    /// Method form of [`model_to_overlay_clip`]; pure.
    pub fn from_model(clip: &model::ShapeClip) -> Self {
        model_to_overlay_clip(clip)
    }
}

// ---------------------------------------------------------------------------
// Overlay-clip state ops
// ---------------------------------------------------------------------------
//
// Free functions over the caller-owned `Vec<ShapeOverlayClip>` — there
// is no panel state struct (`render_shapes_panel` is stateless and
// returns [`ShapesAction::Add`]; the caller owns the clips vec). The
// integrator handler is:
//
// ```ignore
// if let ShapesAction::Add(kind) = render_shapes_panel(ui) {
//     add_shape_clip(clips, kind, playhead_sec, DEFAULT_DURATION_SEC);
// }
// // Persisting to `Project.shape_clips`: add_shape_to_project(
// // &mut project, &clips[index], graphics_track_id) — the track id
// // is the integrator's choice (see the project-level helpers).
// ```

/// Next `"shape-N"` id for `clips`: `"shape-{max+1}"` where `max` is
/// the largest numeric suffix among ids of the exact form
/// `"shape-<usize>"` (`"shape-1"` when none match — empty list, or
/// only foreign/non-numeric ids such as `"custom"` or `"shape-abc"`).
/// This is max-plus-one parsing, not `text_clip::next_text_clip_id`'s
/// smallest-unused rule: `[shape-1, shape-9]` yields `"shape-10"`,
/// never a gap-filling `"shape-2"`. Pure.
pub fn next_shape_id(clips: &[ShapeOverlayClip]) -> String {
    let max_suffix = clips
        .iter()
        .filter_map(|clip| {
            clip.id
                .strip_prefix("shape-")
                .and_then(|suffix| suffix.parse::<usize>().ok())
        })
        .max()
        .unwrap_or(0);
    format!("shape-{}", max_suffix.saturating_add(1))
}

/// Append a new preview clip of `kind` at `at_sec` lasting
/// `duration_sec`, and return its index (always the new last element).
/// The id is [`next_shape_id`]; rect/fill/stroke/width are the
/// [`ShapeOverlayClip::default`] values (centred `[0.25, 0.25, 0.5,
/// 0.5]` rect, core default fill/stroke, width 2); times are sanitized
/// by [`ShapeOverlayClip::new`] (non-finite/negative start -> 0,
/// non-finite/non-positive duration -> [`DEFAULT_DURATION_SEC`]).
pub fn add_shape_clip(
    clips: &mut Vec<ShapeOverlayClip>,
    kind: ShapeKind,
    at_sec: f64,
    duration_sec: f64,
) -> Option<usize> {
    let defaults = ShapeOverlayClip::default();
    let clip = ShapeOverlayClip::new(
        next_shape_id(clips),
        at_sec,
        duration_sec,
        kind,
        defaults.rect_frac,
        defaults.fill_rgba,
        defaults.stroke_rgba,
        defaults.stroke_width_px,
    );
    clips.push(clip);
    Some(clips.len() - 1)
}

/// Append a clone of `clips[index]` with a fresh [`next_shape_id`] id
/// (all other fields, timing included, copied verbatim) and return
/// the new clip's index. `None` when `index` is out of range (no
/// mutation).
pub fn duplicate_shape_clip(
    clips: &mut Vec<ShapeOverlayClip>,
    index: usize,
) -> Option<usize> {
    let mut copy = clips.get(index)?.clone();
    copy.id = next_shape_id(clips);
    clips.push(copy);
    Some(clips.len() - 1)
}

/// Remove `clips[index]`, returning the removed clip (later clips
/// shift down). `None` when `index` is out of range (no mutation).
pub fn remove_shape_clip(
    clips: &mut Vec<ShapeOverlayClip>,
    index: usize,
) -> Option<ShapeOverlayClip> {
    if index >= clips.len() {
        return None;
    }
    Some(clips.remove(index))
}

// ---------------------------------------------------------------------------
// Z-order ops
// ---------------------------------------------------------------------------
//
// Front is the END of the vec: `render_shape_overlay` paints
// `visible_shape_clips(clips, ..)` sequentially, and that filter uses
// `iter()` order, so later clips paint over earlier ones. "Up" is
// therefore toward a higher index, "down" toward a lower one.
//
// Return convention for all four ops: `true` when `index` is in range
// — including the no-op cases where the clip is already at its
// destination (last for bring-to-front / move-up, first for
// send-to-back / move-down, so every valid op on a single-clip vec is
// a `true` no-op) — and `false` only when `index` is out of range,
// in which case the vec is left untouched.

/// Move `clips[index]` to the front (the end of the vec, painted last
/// by [`render_shape_overlay`]) by removing and pushing it. `true`
/// when `index` is in range — a no-op (unchanged vec) when the clip
/// is already front-most; `false`, untouched, when out of range.
pub fn bring_to_front(clips: &mut Vec<ShapeOverlayClip>, index: usize) -> bool {
    if index >= clips.len() {
        return false;
    }
    if index == clips.len() - 1 {
        return true;
    }
    let clip = clips.remove(index);
    clips.push(clip);
    true
}

/// Move `clips[index]` to the back (index 0, painted first) by
/// removing and re-inserting it. `true` when `index` is in range — a
/// no-op (unchanged vec) when the clip is already back-most; `false`,
/// untouched, when out of range.
pub fn send_to_back(clips: &mut Vec<ShapeOverlayClip>, index: usize) -> bool {
    if index >= clips.len() {
        return false;
    }
    if index == 0 {
        return true;
    }
    let clip = clips.remove(index);
    clips.insert(0, clip);
    true
}

/// Move `clips[index]` one step toward the front by swapping it with
/// `index + 1`. `true` when `index` is in range — a no-op (unchanged
/// vec) when the clip is already front-most (last); `false`,
/// untouched, when out of range.
pub fn move_shape_up(clips: &mut Vec<ShapeOverlayClip>, index: usize) -> bool {
    if index >= clips.len() {
        return false;
    }
    if index == clips.len() - 1 {
        return true;
    }
    clips.swap(index, index + 1);
    true
}

/// Move `clips[index]` one step toward the back by swapping it with
/// `index - 1`. `true` when `index` is in range — a no-op (unchanged
/// vec) when the clip is already back-most (first); `false`,
/// untouched, when out of range.
pub fn move_shape_down(clips: &mut Vec<ShapeOverlayClip>, index: usize) -> bool {
    if index >= clips.len() {
        return false;
    }
    if index == 0 {
        return true;
    }
    clips.swap(index, index - 1);
    true
}

/// One z-order button operation, as rendered by
/// [`render_shape_zorder_controls`]: `Forward`/`Back` are the
/// one-step [`move_shape_up`]/[`move_shape_down`] ops (toward the
/// front/end and back/start of the vec respectively).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZOrderOp {
    /// Move the selected clip to the front (end of the vec):
    /// [`bring_to_front`], button label `"Bring to front"`.
    BringToFront,
    /// Move the selected clip to the back (index 0):
    /// [`send_to_back`], button label `"Send to back"`.
    SendToBack,
    /// Move the selected clip one step toward the front:
    /// [`move_shape_up`], button label `"Forward"`.
    Forward,
    /// Move the selected clip one step toward the back:
    /// [`move_shape_down`], button label `"Back"`.
    Back,
}

impl ZOrderOp {
    /// Every z-order op, in button-row order.
    pub const ALL: [Self; 4] =
        [Self::BringToFront, Self::SendToBack, Self::Forward, Self::Back];

    /// Button label: `"Bring to front"`, `"Send to back"`,
    /// `"Forward"` or `"Back"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::BringToFront => "Bring to front",
            Self::SendToBack => "Send to back",
            Self::Forward => "Forward",
            Self::Back => "Back",
        }
    }
}

/// The index `clips[idx]` occupies after `op` succeeds on a vec of
/// length `len`: front is `len - 1`, back is `0`, `Forward` is
/// `idx + 1` clamped to `len - 1`, and `Back` is `idx - 1` clamped
/// to `0` (so an op already at its destination maps to `idx` itself,
/// matching the existing ops' `true` no-op convention). Pure.
///
/// `None` when `len == 0` or `idx >= len` — the cases where the
/// existing ops return `false` — so callers compute a follow-up
/// selection with this only on a `true` result and otherwise leave
/// the selection unchanged. [`render_shape_zorder_controls`] is
/// that caller; the table in the tests pins this mapping against
/// the actual destinations of the four ops.
pub fn zorder_new_index(op: ZOrderOp, len: usize, idx: usize) -> Option<usize> {
    if len == 0 || idx >= len {
        return None;
    }
    Some(match op {
        ZOrderOp::BringToFront => len - 1,
        ZOrderOp::SendToBack => 0,
        ZOrderOp::Forward => (idx + 1).min(len - 1),
        ZOrderOp::Back => idx.saturating_sub(1),
    })
}

/// Guidance for the empty shape list (T2359, mirroring
/// `media_pool::empty_pool_guidance`): names the shapes panel's real
/// insert affordance -- the catalog buttons above the list -- rather
/// than a bare heading over nothing. Pure.
fn empty_shape_list_guidance() -> &'static str {
    "No shapes yet — click a shape above to insert one at the playhead."
}

/// One [`render_shape_list`] row label: the 1-based position in slice
/// (paint) order plus the kind's button label, e.g. `"3. Circle"`.
/// Pure.
pub fn shape_list_label(clip: &ShapeOverlayClip, index: usize) -> String {
    format!("{}. {}", index.saturating_add(1), clip.kind.label())
}

/// Render the selectable list of the caller-owned `clips` (T2359):
/// one [`shape_list_label`] row per clip, in slice order (the paint
/// order [`render_shape_overlay`] uses, so the front/top layer is
/// the last row, matching the caption in
/// [`render_shape_zorder_controls`]).
///
/// Clicking a row sets `*selected = Some(index)`; with no click
/// `selected` is left exactly as passed (including `None` or an
/// out-of-range index, which simply highlight no row until a click).
/// An empty `clips` renders [`empty_shape_list_guidance`] instead of
/// rows. `selected` stays caller-owned (same convention as the
/// z-order row): this fn is the in-panel way to set it, so the
/// z-order controls rendered after it are reachable for every clip,
/// not only the most recently inserted one.
pub fn render_shape_list(
    ui: &mut Ui,
    clips: &[ShapeOverlayClip],
    selected: &mut Option<usize>,
) {
    ui.label("Timeline shapes");
    if clips.is_empty() {
        ui.add(egui::Label::new(empty_shape_list_guidance()).wrap());
        return;
    }
    for (index, clip) in clips.iter().enumerate() {
        if ui
            .selectable_label(*selected == Some(index), shape_list_label(clip, index))
            .clicked()
        {
            *selected = Some(index);
        }
    }
}

/// Render the per-selected-shape z-order buttons row
/// (`"Bring to front"`, `"Send to back"`, `"Forward"`, `"Back"`)
/// over the caller-owned `clips` and `selected` index.
///
/// The buttons are enabled only when `selected` is `Some(idx)` with
/// `idx < clips.len()` (via `ui.add_enabled`, mirroring the other
/// panels). A clicked button applies the matching existing op
/// ([`bring_to_front`]/[`send_to_back`]/[`move_shape_up`]/
/// [`move_shape_down`]) to the selected clip, and — only when that
/// op returns `true` — the selection follows the moved shape to
/// [`zorder_new_index`]`(op, clips.len(), idx)`; on `false` (or no
/// valid selection / no click) `selected` is left unchanged.
///
/// `selected` stays caller-owned; [`render_shape_list`] (called by
/// [`render_shapes_panel_with_zorder`] before this row) is the
/// in-panel way to set it from the clip rows. The caption states the
/// paint order the ops act on: [`render_shape_overlay`] paints the
/// visible clips in slice order, later clips over earlier ones, so
/// the front is the last entry (the top layer).
pub fn render_shape_zorder_controls(
    ui: &mut Ui,
    clips: &mut Vec<ShapeOverlayClip>,
    selected: &mut Option<usize>,
) {
    // Snapshot the valid selection before the row: the buttons are
    // enabled only for `Some(idx)` with `idx` in range.
    let selected_idx = (*selected).filter(|idx| *idx < clips.len());

    ui.label("Front = last in list (top layer, painted on top)");
    let mut clicked: Option<ZOrderOp> = None;
    ui.horizontal_wrapped(|ui| {
        for op in ZOrderOp::ALL {
            if ui
                .add_enabled(selected_idx.is_some(), Button::new(op.label()))
                .clicked()
                && clicked.is_none()
            {
                clicked = Some(op);
            }
        }
    });

    if let (Some(op), Some(idx)) = (clicked, selected_idx) {
        let moved = match op {
            ZOrderOp::BringToFront => bring_to_front(clips, idx),
            ZOrderOp::SendToBack => send_to_back(clips, idx),
            ZOrderOp::Forward => move_shape_up(clips, idx),
            ZOrderOp::Back => move_shape_down(clips, idx),
        };
        // Selection follows the moved shape, computed only on `true`.
        if moved {
            if let Some(new_idx) = zorder_new_index(op, clips.len(), idx) {
                *selected = Some(new_idx);
            }
        }
    }
}

/// [`render_shapes_panel`] followed by [`render_shape_list`] and
/// [`render_shape_zorder_controls`]: the insert catalog, a
/// selectable list of the clips already inserted, and the
/// per-selected-shape z-order row. Returns the catalog's
/// [`ShapesAction`] unchanged; `selected` is mutated in place by
/// the list (and follows the moved shape in the z-order row);
/// `clips` are mutated in place only by the z-order row. The
/// stateless [`render_shapes_panel`] signature is unchanged for
/// existing callers.
pub fn render_shapes_panel_with_zorder(
    ui: &mut Ui,
    clips: &mut Vec<ShapeOverlayClip>,
    selected: &mut Option<usize>,
) -> ShapesAction {
    let action = render_shapes_panel(ui);
    ui.add_space(8.0);
    ui.separator();
    render_shape_list(ui, clips, selected);
    ui.add_space(4.0);
    render_shape_zorder_controls(ui, clips, selected);
    action
}

// ---------------------------------------------------------------------------
// Builtin shape presets (T1761)
// ---------------------------------------------------------------------------

/// One builtin shape preset: a stable snake-case `id`, the button
/// `label` (the kind's [`ShapeKind::label`]), and the [`ShapeKind`]
/// a clip built from this preset inserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShapePreset {
    /// Stable lookup id, snake_case (e.g. `"mesh_cube"` — not the
    /// kebab-case wire spelling `"mesh-cube"`; see
    /// [`shape_preset_by_id`]).
    pub id: &'static str,
    /// Button label, e.g. `"Rectangle"` or `"Cube"`.
    pub label: &'static str,
    /// The shape kind this preset inserts.
    pub kind: ShapeKind,
}

/// Every builtin shape preset, in [`SHAPE_KINDS`] (core
/// `SHAPE_TYPES`) order — exactly one preset per [`ShapeKind`]
/// variant, with unique snake-case ids.
pub const SHAPE_PRESETS: &[ShapePreset] = &[
    ShapePreset {
        id: "rectangle",
        label: "Rectangle",
        kind: ShapeKind::Rect,
    },
    ShapePreset {
        id: "circle",
        label: "Circle",
        kind: ShapeKind::Circle,
    },
    ShapePreset {
        id: "ellipse",
        label: "Ellipse",
        kind: ShapeKind::Ellipse,
    },
    ShapePreset {
        id: "triangle",
        label: "Triangle",
        kind: ShapeKind::Triangle,
    },
    ShapePreset {
        id: "arrow",
        label: "Arrow",
        kind: ShapeKind::Arrow,
    },
    ShapePreset {
        id: "line",
        label: "Line",
        kind: ShapeKind::Line,
    },
    ShapePreset {
        id: "polygon",
        label: "Polygon",
        kind: ShapeKind::Polygon,
    },
    ShapePreset {
        id: "path",
        label: "Path",
        kind: ShapeKind::Path,
    },
    ShapePreset {
        id: "star",
        label: "Star",
        kind: ShapeKind::Star,
    },
    ShapePreset {
        id: "mesh_cube",
        label: "Cube",
        kind: ShapeKind::MeshCube,
    },
    ShapePreset {
        id: "mesh_sphere",
        label: "Sphere",
        kind: ShapeKind::MeshSphere,
    },
    ShapePreset {
        id: "mesh_torus",
        label: "Torus",
        kind: ShapeKind::MeshTorus,
    },
    ShapePreset {
        id: "mesh_cone",
        label: "Cone",
        kind: ShapeKind::MeshCone,
    },
    ShapePreset {
        id: "mesh_cylinder",
        label: "Cylinder",
        kind: ShapeKind::MeshCylinder,
    },
    ShapePreset {
        id: "mesh_icosahedron",
        label: "Icosahedron",
        kind: ShapeKind::MeshIcosahedron,
    },
];

/// Look up a builtin preset by id.
///
/// The lookup trims surrounding whitespace and is ASCII
/// case-insensitive, so `"star"`, `" Star "` and `"STAR"` all find
/// the star preset. `-` and `_` are interchangeable (the needle is
/// normalised to snake_case), so the mesh wire spellings
/// (`"mesh-cube"`, from [`ShapeKind::as_str`]) find their presets
/// too. Unknown ids — including speculative spellings such as
/// `"rect"` — are `None`.
pub fn shape_preset_by_id(id: &str) -> Option<&'static ShapePreset> {
    let needle: String = id
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch == '-' { '_' } else { ch })
        .collect();
    SHAPE_PRESETS.iter().find(|preset| {
        preset.id == needle.as_str()
            || preset
                .kind
                .as_str()
                .chars()
                .map(|ch| if ch == '-' { '_' } else { ch })
                .collect::<String>()
                == needle.as_str()
    })
}

/// Build a preview clip from `preset` under the caller-supplied
/// clip `id`, with the default placement/timing/style: start
/// `0.0`, [`DEFAULT_DURATION_SEC`] duration, the centred
/// [`ShapeOverlayClip::default`] rect (`[0.25, 0.25, 0.5, 0.5]`),
/// and the core default fill/stroke (see [`ShapeOverlayClip::new`],
/// which sanitizes the times). The `id` is stored verbatim — mint
/// one with [`next_shape_id`] or `crate::project_io::fresh_id`.
pub fn preset_clip(preset: &ShapePreset, id: String) -> ShapeOverlayClip {
    let defaults = ShapeOverlayClip::default();
    ShapeOverlayClip::new(
        id,
        0.0,
        DEFAULT_DURATION_SEC,
        preset.kind,
        defaults.rect_frac,
        defaults.fill_rgba,
        defaults.stroke_rgba,
        defaults.stroke_width_px,
    )
}

/// Render one button per builtin preset ([`SHAPE_PRESETS`]) in a
/// wrapped horizontal row over the caller-owned `clips`. Clicking a
/// preset's button appends [`preset_clip`] for that preset with a
/// fresh `crate::project_io::fresh_id` id
/// (`"preset-<preset id>-<pid>-<nanos>-<counter>"`, via the shared
/// crate mint helper); rendering without a click appends nothing.
/// The appended clip is the new last element (front-most, like
/// [`add_shape_clip`]).
pub fn render_shape_preset_row(ui: &mut Ui, clips: &mut Vec<ShapeOverlayClip>) {
    ui.horizontal_wrapped(|ui| {
        for preset in SHAPE_PRESETS {
            if ui.button(preset.label).clicked() {
                let fresh = crate::project_io::fresh_id(&format!("preset-{}", preset.id));
                clips.push(preset_clip(preset, fresh));
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Persistence bridge: ShapeOverlayClip <-> model::ShapeClip
// ---------------------------------------------------------------------------

/// `value` when finite, else `fallback` (sanitizer for imported
/// model numbers, which can carry `NaN`/infinities from crafted or
/// legacy project data).
fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Alpha channel as a model opacity: finite values clamped to
/// `0..=1`, non-finite becomes opaque (`1.0`).
fn sanitize_alpha(alpha: f32) -> f64 {
    if alpha.is_finite() {
        alpha.clamp(0.0, 1.0) as f64
    } else {
        1.0
    }
}

/// Sanitized `[x, y, w, h]` rect for the bridge (both directions):
/// any non-finite component falls back to the corresponding
/// [`ShapeOverlayClip::default`] component, and a non-finite or
/// non-positive width/height likewise. Finite negative origins and
/// finite oversize values are kept — [`shape_rect`] clamps them at
/// paint time.
fn sanitize_rect_frac(rect: [f32; 4]) -> [f32; 4] {
    let default = default_overlay_rect_frac();
    let origin = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
    let size = |value: f32, fallback: f32| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            fallback
        }
    };
    [
        origin(rect[0], default[0]),
        origin(rect[1], default[1]),
        size(rect[2], default[2]),
        size(rect[3], default[3]),
    ]
}

/// One RGB channel as a byte: finite values clamped to `0..=1` and
/// scaled by 255 (rounded); non-finite becomes 0 — the same rule as
/// `text_clip::color32_from_rgba`'s private channel helper.
fn channel_to_u8(value: f32) -> u8 {
    let value = if value.is_finite() { value } else { 0.0 };
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// RGB channels as a core `#rrggbb` hex colour (alpha travels
/// separately as the style `opacity`). Quantised to 8 bits per
/// channel — the model's colour representation.
fn rgba_to_hex_color(rgba: [f32; 4]) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        channel_to_u8(rgba[0]),
        channel_to_u8(rgba[1]),
        channel_to_u8(rgba[2])
    )
}

/// Parse `#rrggbb` / `rrggbb` into linear RGBA `[f32; 4]` with
/// alpha 1 — the same six-digit-only rule as the app integrator's
/// copy (`app.rs::parse_hex_color`). Three-digit, eight-digit,
/// named and `rgb()` colours are `None` (callers keep defaults),
/// as is any non-ASCII text: `len()` is a byte count, so a
/// 6-byte string like `"€€"` has no char boundaries at 2/4 and
/// the `[0..2]`-style slices below would panic without the
/// `is_ascii` guard (mirrors `collab::color32_from_hex`).
fn parse_hex_color(text: &str) -> Option<[f32; 4]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |pair: &str| u8::from_str_radix(pair, 16).ok().map(|v| v as f32 / 255.0);
    Some([
        channel(&hex[0..2])?,
        channel(&hex[2..4])?,
        channel(&hex[4..6])?,
        1.0,
    ])
}

/// The `fill`/`stroke` section of a model style as RGBA, when it
/// carries the solid shape this bridge writes: a string `color`
/// parseable by [`parse_hex_color`]. A finite `opacity` replaces
/// the alpha (clamped `0..=1`); gradient fills, missing/non-string
/// colours and unparseable strings are `None`. Pure.
fn style_section_rgba(style: &Value, section: &str) -> Option<[f32; 4]> {
    let section = style.get(section)?;
    let mut rgba = parse_hex_color(section.get("color")?.as_str()?)?;
    if let Some(opacity) = section.get("opacity").and_then(Value::as_f64) {
        rgba[3] = finite_or(opacity, 1.0).clamp(0.0, 1.0) as f32;
    }
    Some(rgba)
}

/// Core `ShapeStyle` value for an overlay clip: solid fill and
/// stroke from its RGBA colours (hex + clamped `opacity`) and its
/// stroke width ([`sanitize_stroke_width_px`]). Same shape as
/// [`default_shape_style`], with the clip's own values. Pure.
fn overlay_style_value(clip: &ShapeOverlayClip) -> Value {
    serde_json::json!({
        "fill": {
            "type": "solid",
            "color": rgba_to_hex_color(clip.fill_rgba),
            "opacity": sanitize_alpha(clip.fill_rgba[3]),
        },
        "stroke": {
            "color": rgba_to_hex_color(clip.stroke_rgba),
            "width": f64::from(sanitize_stroke_width_px(clip.stroke_width_px)),
            "opacity": sanitize_alpha(clip.stroke_rgba[3]),
        },
    })
}

/// Picture-normalized `[x, y, w, h]` from a model transform, under
/// the bridge semantics: `scale` is the box size (picture
/// fractions), `position` is where the box's `anchor` point sits,
/// so `x = position.x - scale.x * anchor.x` (same for y). Every
/// input is sanitized on import: a non-finite/non-positive scale
/// component becomes the default rect component (`0.5`), a
/// non-finite position/anchor component becomes `0.5`, and the
/// result passes through [`sanitize_rect_frac`]. Pure.
fn rect_frac_from_transform(transform: &model::Transform) -> [f32; 4] {
    let default = default_overlay_rect_frac();
    let width = if transform.scale.x.is_finite() && transform.scale.x > 0.0 {
        transform.scale.x
    } else {
        default[2] as f64
    };
    let height = if transform.scale.y.is_finite() && transform.scale.y > 0.0 {
        transform.scale.y
    } else {
        default[3] as f64
    };
    let x = finite_or(transform.position.x, 0.5) - width * finite_or(transform.anchor.x, 0.5);
    let y = finite_or(transform.position.y, 0.5) - height * finite_or(transform.anchor.y, 0.5);
    sanitize_rect_frac([
        x as f32,
        y as f32,
        width as f32,
        height as f32,
    ])
}

/// Convert a preview [`ShapeOverlayClip`] to a project-file
/// [`model::ShapeClip`] (`Project.shape_clips` entry) on track
/// `track_id`. Pure: the clip is sanitized on a copy, never
/// mutated. This is the write half of the persistence bridge; see
/// [`model_to_overlay_clip`] for the (lossy) read half.
///
/// Mapping:
/// - `id` from the clip, `track_id` from the argument,
///   `clip_type = "shape"`, `shape_type = kind.as_str()` (the model
///   kind is an open `String` union, not an enum — all fifteen
///   [`ShapeKind`] wire strings map 1:1, nothing is unsupported).
/// - Times via [`ShapeClipView::new`]'s sanitizers (start clamped
///   `>= 0`, non-finite -> 0; duration non-finite/non-positive ->
///   [`DEFAULT_DURATION_SEC`]).
/// - `style` from the clip's fill/stroke RGBA and stroke width
///   (see [`overlay_style_value`]); colours are quantised to
///   `#rrggbb` + `opacity`, so arbitrary `f32` channels round-trip
///   only to the nearest 1/255 step.
/// - `transform`: the rect (sanitized by [`sanitize_rect_frac`]) as
///   centre `position = (x + w/2, y + h/2)`, size
///   `scale = (w, h)`, `anchor = (0.5, 0.5)`; rotation 0, opacity 1,
///   and the `mesh-*` `rotate3d` tilt all follow
///   [`ShapeClipView::to_model`]'s defaults, reached by delegating
///   to it — so `polygon`/`path` also regain their default point
///   lists (and `closed`) exactly as a panel insert would.
/// - Everything else is empty/`None`: `keyframes`, `effects`,
///   `blend_mode`/`blend_opacity`, `emphasis_animation`,
///   `metadata`, `path_data`, `extent`, `extra`. The overlay has no
///   counterpart for any of them.
pub fn overlay_clip_to_model(clip: &ShapeOverlayClip, track_id: &str) -> model::ShapeClip {
    let mut model =
        ShapeClipView::new(clip.kind, clip.start_sec, clip.duration_sec)
            .to_model(&clip.id, track_id);
    model.style = overlay_style_value(clip);
    let rect = sanitize_rect_frac(clip.rect_frac);
    model.transform.position = model::Point { extra: std::collections::BTreeMap::new(),
        x: f64::from(rect[0]) + f64::from(rect[2]) / 2.0,
        y: f64::from(rect[1]) + f64::from(rect[3]) / 2.0,
    };
    model.transform.scale = model::Point { extra: std::collections::BTreeMap::new(),
        x: f64::from(rect[2]),
        y: f64::from(rect[3]),
    };
    model.transform.anchor = model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 };
    model
}

/// Convert a project-file [`model::ShapeClip`] back to the preview
/// [`ShapeOverlayClip`] the painter sees. Pure; everything is
/// sanitized on import (see below).
///
/// Mapping:
/// - `id` copied; `track_id` has no overlay counterpart and is
///   dropped. `clip_type` is not consulted (the `shape_clips` list
///   is already typed).
/// - Kind: `ShapeKind::from_wire_str(&clip.shape_type)`, with an
///   unknown wire string falling back to [`ShapeKind::Rect`] — the
///   T723 preview convention (an unrecognised future shape still
///   paints, as a rect placeholder like the `mesh-*` kinds), *not*
///   the strict `None` of [`ShapeKind::from_wire_str`] itself. Use
///   [`model_to_overlay_clip_strict`] when the clip may be re-saved
///   and an unknown kind must not be rewritten to `"rectangle"`.
/// - Times via [`ShapeOverlayClip::new`]'s sanitizers (start
///   clamped `>= 0`, non-finite -> 0; duration
///   non-finite/non-positive -> [`DEFAULT_DURATION_SEC`]) — raw
///   model times never reach the overlay.
/// - Rect from the transform under the bridge semantics of
///   [`rect_frac_from_transform`]. Note what that means for legacy
///   data: a clip written by [`ShapeClipView::to_model`] (default
///   `scale = (1, 1)`, `extent = None`, written before this bridge
///   defined the mapping) imports as a full-frame rect
///   `[0, 0, 1, 1]`. That conversion is intentionally not changed;
///   only clips written through this bridge round-trip their rect.
/// - Colours/width from the opaque `style` value when it carries
///   the solid shape: `fill.color` / `stroke.color` as `#rrggbb`
///   hex (with `opacity` as alpha) and `stroke.width` through
///   [`sanitize_stroke_width_px`]. Gradient fills, missing or
///   unparseable colours and missing/invalid widths keep the
///   overlay defaults (core default fill/stroke, width 2).
/// - Dropped (no overlay counterpart): `transform` rotation,
///   opacity, `rotate3d`, border radius, fit mode, perspective,
///   crop and `extra`; `extent`; `points` / `path_data` / `closed`;
///   `keyframes`, `effects`, blend fields, `emphasis_animation`,
///   `metadata`, `extra`.
pub fn model_to_overlay_clip(clip: &model::ShapeClip) -> ShapeOverlayClip {
    let kind = ShapeKind::from_wire_str(&clip.shape_type).unwrap_or(ShapeKind::Rect);
    let fill_rgba = style_section_rgba(&clip.style, "fill").unwrap_or_else(default_overlay_fill_rgba);
    let stroke_rgba =
        style_section_rgba(&clip.style, "stroke").unwrap_or_else(default_overlay_stroke_rgba);
    let stroke_width_px = clip
        .style
        .get("stroke")
        .and_then(|stroke| stroke.get("width"))
        .and_then(Value::as_f64)
        .map(|width| sanitize_stroke_width_px(width as f32))
        .unwrap_or_else(|| DEFAULT_STROKE_WIDTH as f32);
    ShapeOverlayClip::new(
        clip.id.clone(),
        clip.start_time,
        clip.duration,
        kind,
        rect_frac_from_transform(&clip.transform),
        fill_rgba,
        stroke_rgba,
        stroke_width_px,
    )
}

/// Strict form of [`model_to_overlay_clip`]: `None` when
/// `shape_type` is not one of the fifteen core wire strings
/// ([`ShapeKind::from_wire_str`] is `None` — unknown kinds are
/// never coerced here). Use on any path that writes the model back,
/// so an unknown future kind is preserved/skipped instead of being
/// re-saved as `"rectangle"`. Pure.
pub fn model_to_overlay_clip_strict(clip: &model::ShapeClip) -> Option<ShapeOverlayClip> {
    let _known = ShapeKind::from_wire_str(&clip.shape_type)?;
    Some(model_to_overlay_clip(clip))
}

/// Preview clips for a slice of persistence-model shape clips, in
/// slice order (unknown kinds fall back to `Rect`, as in
/// [`model_to_overlay_clip`]). Pure.
pub fn overlay_clips_from_model(clips: &[model::ShapeClip]) -> Vec<ShapeOverlayClip> {
    clips.iter().map(model_to_overlay_clip).collect()
}

// ---------------------------------------------------------------------------
// Project-level shape clips: Project.shape_clips helpers (T987)
// ---------------------------------------------------------------------------
//
// The bridge above is pure per-clip; the helpers below are the
// integrator steps that own the `Project.shape_clips` vec itself
// (T779 step 2). The one input the overlay never carries is a
// track id (T873): every clip written here gets the caller's
// `track_id` verbatim — picking the graphics track is app-side.

/// Append `overlay` to `project.shape_clips` (initialising the vec
/// when it is `None`) as `overlay_clip_to_model(overlay, track_id)`,
/// and return the index the new clip was inserted at (always the
/// new last element). No id uniqueness check: the caller owns ids
/// (e.g. [`next_shape_id`]), and a duplicate id simply appends a
/// second clip — [`remove_shape_from_project`] then removes the
/// first match.
pub fn add_shape_to_project(
    project: &mut model::Project,
    overlay: &ShapeOverlayClip,
    track_id: &str,
) -> usize {
    let model = overlay_clip_to_model(overlay, track_id);
    let clips = project.shape_clips.get_or_insert_default();
    clips.push(model);
    clips.len() - 1
}

/// Remove the first `project.shape_clips` entry whose id is
/// `overlay_id` (later clips shift down) and return `true`.
/// `false` — with no mutation — when `shape_clips` is `None` or no
/// clip carries that id. Removing the last clip leaves
/// `Some(vec![])`, not `None`.
pub fn remove_shape_from_project(project: &mut model::Project, overlay_id: &str) -> bool {
    let Some(clips) = project.shape_clips.as_mut() else {
        return false;
    };
    let Some(index) = clips.iter().position(|clip| clip.id == overlay_id) else {
        return false;
    };
    clips.remove(index);
    true
}

/// Replace `project.shape_clips` wholesale with `overlays` mapped
/// through [`overlay_clip_to_model`] on track `track_id` (in slice
/// order). An empty `overlays` slice therefore clears the vec to
/// `Some(vec![])`; a `None` vec becomes `Some(...)` of the mapped
/// clips.
///
/// Caveats — read before syncing back over a loaded project:
/// - This is replace-all, not a merge: any model clip not present
///   in `overlays` is dropped, along with everything the overlay
///   cannot represent (see [`model_to_overlay_clip`]: `points`,
///   keyframes, effects, `extent`, rotation, ...). Sync exactly
///   the list you want persisted.
/// - Unknown kinds: this fn only writes overlay -> model, and
///   every overlay kind is a known [`ShapeKind`], so it never
///   invents or coerces a `shape_type` itself. The lossiness sits
///   one step earlier, in how the caller built `overlays` from the
///   model: the non-strict [`model_to_overlay_clip`] coerces an
///   unknown future `shape_type` to [`ShapeKind::Rect`], and
///   syncing that list back would rewrite the clip as
///   `"rectangle"`. Gate that step with
///   [`model_to_overlay_clip_strict`] (`filter_map`) when unknown
///   clips must not be rewritten — but note those clips are then
///   absent from `overlays` and are deleted by the replace-all
///   above, not preserved. There is no preserving sync: keeping an
///   unknown clip means keeping it out of this sync entirely.
pub fn sync_shape_clips_from_overlays(
    project: &mut model::Project,
    overlays: &[ShapeOverlayClip],
    track_id: &str,
) {
    let synced: Vec<model::ShapeClip> = overlays
        .iter()
        .map(|overlay| overlay_clip_to_model(overlay, track_id))
        .collect();
    project.shape_clips = Some(synced);
}

/// Snapshot `project.shape_clips` as preview overlays, in vec
/// order — the read half of a project-level round-trip, via
/// [`overlay_clips_from_model`]. A `None` vec (and `Some(vec![])`)
/// snapshots to an empty `Vec`. Pure: `project` is only read.
///
/// Caveats inherited from [`model_to_overlay_clip`]: an unknown
/// future `shape_type` previews as [`ShapeKind::Rect`] (its wire
/// string does not survive a snapshot -> [`apply_shapes_to_project`]
/// write-back — see that fn), and a legacy clip with the panel
/// defaults `scale = (1, 1)`, `position = anchor = (0.5, 0.5)`
/// imports as the full-frame rect `[0, 0, 1, 1]` (documented,
/// intentional — pinned by
/// `legacy_unit_scale_imports_as_full_frame` in the tests).
/// `track_id` has no overlay counterpart and is dropped.
pub fn shapes_snapshot_from_project(project: &model::Project) -> Vec<ShapeOverlayClip> {
    overlay_clips_from_model(project.shape_clips.as_deref().unwrap_or(&[]))
}

/// Write `overlays` into `project.shape_clips` immediately, one
/// overlay at a time in slice order, and return how many were
/// written (updated + appended; `overlays.len()` when non-empty).
/// This is the write-back preferred over the replace-all
/// [`sync_shape_clips_from_overlays`] (whose lossiness caveats
/// apply there in full): it never deletes a model clip.
///
/// Per overlay:
/// - **Matched** — a non-empty `overlay.id` equal to the first
///   existing clip's `id`: that clip is updated *in place* (vec
///   position preserved) from `overlay_clip_to_model(overlay,
///   track_id)` — i.e. id, times, `shape_type`, style, and the
///   bridge `transform` position/scale/anchor (rect centre/size/
///   `0.5` anchor), with `track_id` stamped from the argument —
///   while the model-only fields the overlay cannot represent
///   are carried over from the matched clip: `extra`,
///   `keyframes`, `effects`, `blend_mode`, `blend_opacity`,
///   `emphasis_animation`, `metadata`, `extent`, and the
///   transform's `rotation`, `opacity`, `border_radius`,
///   `fit_mode`, `perspective`, `transform_style`, `crop` and
///   `extra`. Kind-specific geometry (`points`, `closed`,
///   `path_data`, and an existing `rotate_3d`) is likewise
///   carried over only when the `shape_type` is unchanged; a
///   kind change takes the fresh defaults `overlay_clip_to_model`
///   regenerates for the new kind instead. Remaining lossiness
///   even for a match: a non-solid (e.g. gradient) style is
///   replaced by the overlay's solid fill/stroke, and converted
///   times/colours/rect go through the bridge sanitisers.
/// - **New** — no match (including an empty overlay id, which
///   never matches): appended at the end via
///   [`add_shape_to_project`] (`overlay_clip_to_model` verbatim,
///   so `extra` starts empty and `polygon`/`path`/`mesh-*`
///   defaults are generated as on a panel insert).
///
/// Add-only semantics: model clips whose ids are absent from
/// `overlays` are left untouched, in place — including unknown
/// future kinds that were never snapshotted. In particular an
/// empty `overlays` slice is a **no-op**: it returns `0`, deletes
/// nothing, and does not turn `None` into `Some(vec![])` (the
/// opposite of [`sync_shape_clips_from_overlays`], where empty
/// clears). Deletion stays the caller's job, via
/// [`remove_shape_from_project`]. Duplicate ids within one call:
/// the later overlay matches the clip the earlier one just wrote
/// and updates it in place (still counted as written).
///
/// Unknown kinds: feeding back an overlay that
/// [`shapes_snapshot_from_project`] coerced from an unknown
/// `shape_type` to [`ShapeKind::Rect`] rewrites that clip as
/// `"rectangle"` (and, the kind having changed, regenerates its
/// geometry) — gate the snapshot step with
/// [`model_to_overlay_clip_strict`] where unknown clips must not
/// be rewritten, or simply do not include them in `overlays`
/// (unmatched clips survive untouched, unlike under replace-all).
pub fn apply_shapes_to_project(
    project: &mut model::Project,
    overlays: &[ShapeOverlayClip],
    track_id: &str,
) -> usize {
    let mut written = 0;
    for overlay in overlays {
        let matched_index = if overlay.id.is_empty() {
            None
        } else {
            project
                .shape_clips
                .as_ref()
                .and_then(|clips| clips.iter().position(|clip| clip.id == overlay.id))
        };
        match matched_index {
            Some(index) => {
                let existing = project
                    .shape_clips
                    .as_ref()
                    .expect("matched index implies shape_clips is Some")[index]
                    .clone();
                let mut fresh = overlay_clip_to_model(overlay, track_id);
                // Model-only fields: carry over from the matched
                // clip; overlay-representable fields stay fresh.
                fresh.keyframes = existing.keyframes;
                fresh.effects = existing.effects;
                fresh.blend_mode = existing.blend_mode;
                fresh.blend_opacity = existing.blend_opacity;
                fresh.emphasis_animation = existing.emphasis_animation;
                fresh.metadata = existing.metadata;
                fresh.extent = existing.extent;
                fresh.extra = existing.extra;
                fresh.transform.rotation = existing.transform.rotation;
                fresh.transform.opacity = existing.transform.opacity;
                fresh.transform.border_radius = existing.transform.border_radius;
                fresh.transform.fit_mode = existing.transform.fit_mode;
                fresh.transform.perspective = existing.transform.perspective;
                fresh.transform.transform_style = existing.transform.transform_style;
                fresh.transform.crop = existing.transform.crop;
                fresh.transform.extra = existing.transform.extra;
                if fresh.shape_type == existing.shape_type {
                    fresh.points = existing.points;
                    fresh.path_data = existing.path_data;
                    fresh.closed = existing.closed;
                    if existing.transform.rotate_3d.is_some() {
                        fresh.transform.rotate_3d = existing.transform.rotate_3d;
                    }
                }
                project
                    .shape_clips
                    .as_mut()
                    .expect("matched index implies shape_clips is Some")[index] = fresh;
            }
            None => {
                add_shape_to_project(project, overlay, track_id);
            }
        }
        written += 1;
    }
    written
}

/// First clip in `clips` whose stored [`ShapeOverlayClip::id`]
/// equals `id` (T2127), or `None` if there is no such clip. Pure.
///
/// The query `id` is trimmed of surrounding whitespace first; a blank
/// query (empty or whitespace-only after trimming) yields `None`
/// without matching — not even a clip whose stored `id` is blank.
/// Comparison against the stored `id` is otherwise exact
/// (case-sensitive, stored value verbatim). Duplicate ids are not
/// rejected: the first match in slice order wins, as documented here
/// and in [`shape_clip_index_by_id`], which this delegates to so the
/// two helpers cannot disagree.
pub fn shape_clip_by_id<'a>(
    clips: &'a [ShapeOverlayClip],
    id: &str,
) -> Option<&'a ShapeOverlayClip> {
    let index = shape_clip_index_by_id(clips, id)?;
    Some(&clips[index])
}

/// Index of the first clip in `clips` whose stored
/// [`ShapeOverlayClip::id`] equals `id` (T2127), or `None` if there is
/// no such clip. Pure.
///
/// Same rule as [`shape_clip_by_id`]: the query `id` is trimmed, a
/// blank query yields `None`, comparison against the stored `id` is
/// otherwise exact (case-sensitive, stored value verbatim), and the
/// first match in slice order wins when ids are duplicated.
pub fn shape_clip_index_by_id(clips: &[ShapeOverlayClip], id: &str) -> Option<usize> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    clips.iter().position(|clip| clip.id == id)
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

/// The clips visible at `time_sec`, in slice order (paint order).
///
/// At-time spelling of [`visible_shape_clips`]: delegates to it so
/// the span test is exactly `ShapeOverlayClip::is_visible_at`'s —
/// half-open `start <= t < start + duration` (visible at the start,
/// gone at the exact end), as used by the painter
/// (`render_shape_overlay`). A non-finite `time_sec` yields an
/// empty vec (each clip's `is_visible_at` rejects it). Pure.
pub fn shape_clips_at_time<'a>(
    clips: &'a [ShapeOverlayClip],
    time_sec: f64,
) -> Vec<&'a ShapeOverlayClip> {
    visible_shape_clips(clips, time_sec)
}

/// Number of clips visible at `time_sec`: the length of
/// [`shape_clips_at_time`]. Pure.
///
/// Counting is timing visibility only, so a visible clip counts
/// even when its `rect_frac` is degenerate/non-finite (contrast
/// [`shape_clips_bounds_at_time`], whose bounds union skips such
/// rects). An empty slice, or a non-finite `time_sec` (which makes
/// [`shape_clips_at_time`] empty), yields `0`.
pub fn shape_count_at_time(clips: &[ShapeOverlayClip], time_sec: f64) -> usize {
    shape_clips_at_time(clips, time_sec).len()
}

/// The topmost clip visible at `time_sec`, or `None`.
///
/// "Topmost" follows the vec z-order used by the painter and the
/// T1306 z-order ops: `render_shape_overlay` paints
/// [`visible_shape_clips`] sequentially in slice order, so later
/// clips paint over earlier ones and the front is the last entry
/// (see [`bring_to_front`]). This therefore returns the last
/// visible clip in vec order — the visible one with the highest
/// index — reusing `ShapeOverlayClip::is_visible_at`'s exact
/// half-open span test. A non-finite `time_sec` yields `None`.
/// Pure.
pub fn topmost_shape_at_time<'a>(
    clips: &'a [ShapeOverlayClip],
    time_sec: f64,
) -> Option<&'a ShapeOverlayClip> {
    clips
        .iter()
        .rev()
        .find(|clip| clip.is_visible_at(time_sec))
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

/// A `[x, y, w, h]` rect as `f64`s, or `None` when any component is
/// non-finite or a dimension is non-positive. Converting to `f64`
/// first keeps `x + w` from overflowing for huge (but finite) `f32`
/// components.
fn validated_rect_frac(rect: &[f32; 4]) -> Option<(f64, f64, f64, f64)> {
    let [x, y, w, h] = *rect;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }
    Some((f64::from(x), f64::from(y), f64::from(w), f64::from(h)))
}

/// Positive intersection `(width, height, area_of_a)` of two
/// `[x, y, w, h]` rects, or `None` when either rect is invalid (see
/// [`validated_rect_frac`]) or the rects are disjoint / only touch
/// (zero overlap on either axis).
fn shape_rect_overlap_dims(a: &[f32; 4], b: &[f32; 4]) -> Option<(f64, f64, f64)> {
    let (ax, ay, aw, ah) = validated_rect_frac(a)?;
    let (bx, by, bw, bh) = validated_rect_frac(b)?;
    let width = (ax + aw).min(bx + bw) - ax.max(bx);
    let height = (ay + ah).min(by + bh) - ay.max(by);
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((width, height, aw * ah))
}

/// Whether two `[x, y, w, h]` rects (the [`ShapeOverlayClip::rect_frac`]
/// layout) intersect with positive area. Pure and symmetric.
///
/// Only a positive-area intersection counts: rects that merely share
/// an edge or a corner (touching) do not overlap, and neither do
/// disjoint rects. Any non-finite component, or a non-positive
/// width/height, in either rect yields `false`. Coordinates are used
/// as-is — no clamping to `0..=1` or to a picture — so rects partly
/// or wholly outside the unit square still test geometrically.
pub fn shape_rects_overlap(a: &[f32; 4], b: &[f32; 4]) -> bool {
    shape_rect_overlap_dims(a, b).is_some()
}

/// Intersection area of two `[x, y, w, h]` rects as a fraction of
/// `a`'s area: `intersection / area_a`, in `0..=1`. Pure.
///
/// Asymmetric: a fully inside `b` gives `1.0` whatever `b`'s size,
/// while `b` fully inside `a` gives `area_b / area_a` (identical
/// rects give `1.0`). Disjoint or merely touching rects, an invalid
/// `b` (non-finite component or non-positive dimension), and a
/// degenerate/non-finite `a` (no area to divide by) all give `0.0`.
pub fn shape_overlap_area_fraction(a: &[f32; 4], b: &[f32; 4]) -> f64 {
    shape_rect_overlap_dims(a, b).map_or(0.0, |(width, height, area_a)| {
        (width * height / area_a).clamp(0.0, 1.0)
    })
}

/// Indices, in slice order, of the clips whose `rect_frac`
/// positively overlaps `clips[index]`'s (per [`shape_rects_overlap`]).
/// Pure and spatial only: time visibility and kind are ignored, and
/// `index` itself is never included.
///
/// An out-of-bounds `index` yields an empty vec, as does a degenerate
/// target rect; degenerate neighbours never appear in the result.
pub fn overlapping_shape_indices(clips: &[ShapeOverlayClip], index: usize) -> Vec<usize> {
    let Some(target) = clips.get(index) else {
        return Vec::new();
    };
    clips
        .iter()
        .enumerate()
        .filter(|(other, clip)| {
            *other != index && shape_rects_overlap(&target.rect_frac, &clip.rect_frac)
        })
        .map(|(other, _)| other)
        .collect()
}

/// Area of one clip's `rect_frac` box as a fraction of the canvas:
/// `w * h` of its `[x, y, w, h]` rect, computed in `f64` after
/// validation by `validated_rect_frac`. Pure and spatial only: time
/// visibility and kind are ignored (the bounding box counts, not
/// per-kind painted geometry — e.g. a `circle`'s corners included),
/// and coordinates are used as-is with no clamping to `0..=1` or to
/// a picture, like [`shape_rects_overlap`].
///
/// `rect_frac` is normalized `0..1` of the picture, so for a rect
/// inside the unit square `w * h` is the fraction of the full-frame
/// canvas (the picture rect) the box covers — this assumes the
/// full-frame canvas that normalization implies; a rect extending
/// outside `0..1` therefore reports a fraction that can exceed
/// `1.0` geometrically, unclamped. Degenerate rects yield `0.0`:
/// any non-finite component, or a non-positive width/height (per
/// `validated_rect_frac`). Distinct from
/// [`shape_overlap_area_fraction`] (T1855), which is the
/// intersection of two rects as a fraction of the first one's area.
pub fn shape_area_fraction(clip: &ShapeOverlayClip) -> f64 {
    validated_rect_frac(&clip.rect_frac).map_or(0.0, |(_, _, w, h)| w * h)
}

/// Sum of [`shape_area_fraction`] over `clips`. Pure and spatial
/// only: time visibility and kind are ignored, exactly as in
/// [`shape_area_fraction`].
///
/// Overlapping clips are double-counted: this is a plain sum of
/// the individual box areas, NOT the area of their union, so the
/// total can exceed `1.0` (e.g. two full-frame clips give `2.0`,
/// and two identical quarter-frame clips give `0.5`, not `0.25`).
/// Degenerate/non-finite rects contribute `0.0` each (per
/// [`shape_area_fraction`]) without failing the sum, and an empty
/// slice yields `0.0`. As in [`shape_area_fraction`], each area is
/// a canvas fraction only under the full-frame-canvas assumption
/// that the normalized `0..1` `rect_frac` implies.
pub fn shapes_total_area_fraction(clips: &[ShapeOverlayClip]) -> f64 {
    clips.iter().map(shape_area_fraction).sum()
}

/// Union bounds `[min_x, min_y, max_x, max_y]` of the clips'
/// [`ShapeOverlayClip::rect_frac`] boxes, or `None` when there is
/// nothing valid to bound. Pure and spatial only: time visibility
/// and kind are ignored, and coordinates are used as-is — no
/// clamping to `0..=1` or to a picture (like
/// [`shape_rects_overlap`]), so rects partly or wholly outside the
/// unit square still widen the union.
///
/// Each rect contributes the box `[x, y, x + w, y + h]` after
/// validation by `validated_rect_frac`: a clip with any non-finite
/// `rect_frac` component or a non-positive width/height is skipped
/// (not fatal) when at least one other clip is valid. `None` is
/// returned for an empty slice and when every clip is degenerate /
/// invalid by that rule. Edges are computed in `f64`, so a huge but
/// finite `x + w`/`y + h` saturates onto the `f32` range instead of
/// overflowing to a non-finite result.
pub fn shape_clips_bounds(clips: &[ShapeOverlayClip]) -> Option<[f32; 4]> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for clip in clips {
        let Some((x, y, w, h)) = validated_rect_frac(&clip.rect_frac) else {
            continue;
        };
        let (rect_min_x, rect_min_y, rect_max_x, rect_max_y) = (x, y, x + w, y + h);
        bounds = Some(match bounds {
            None => (rect_min_x, rect_min_y, rect_max_x, rect_max_y),
            Some((min_x, min_y, max_x, max_y)) => (
                min_x.min(rect_min_x),
                min_y.min(rect_min_y),
                max_x.max(rect_max_x),
                max_y.max(rect_max_y),
            ),
        });
    }
    bounds.map(|(min_x, min_y, max_x, max_y)| {
        [
            min_x.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
            min_y.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
            max_x.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
            max_y.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
        ]
    })
}

/// Area of a `[min_x, min_y, max_x, max_y]` bounds box (as returned
/// by [`shape_clips_bounds`]): `(max_x - min_x) * (max_y - min_y)`,
/// computed in `f64`. Pure.
///
/// Returns `0.0` when any component is non-finite, or when the box
/// is degenerate or inverted on either axis (`max <= min`, so a
/// zero-width or zero-height box has no area). A finite area beyond
/// the `f32` range saturates at `f32::MAX` instead of overflowing.
pub fn shape_bounds_area(bounds: [f32; 4]) -> f32 {
    let [min_x, min_y, max_x, max_y] = bounds;
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return 0.0;
    }
    let width = (f64::from(max_x) - f64::from(min_x)).max(0.0);
    let height = (f64::from(max_y) - f64::from(min_y)).max(0.0);
    (width * height).clamp(0.0, f64::from(f32::MAX)) as f32
}

/// Union bounds `[min_x, min_y, max_x, max_y]` of the clips visible
/// at `time_sec`, or `None` when there is nothing valid to bound.
/// Pure. Composition (T2003): visibility delegates to
/// [`shape_clips_at_time`] (and through it to
/// [`visible_shape_clips`] / `ShapeOverlayClip::is_visible_at`'s
/// half-open span test), and the union/rect-validation delegates
/// to [`shape_clips_bounds`] — no span logic is duplicated here.
/// Because that bounds fn takes `&[ShapeOverlayClip]` while the
/// at-time fn returns references, the visible refs are cloned
/// into a short-lived vec for the call.
///
/// `None` when no clip is visible (empty slice, a non-finite
/// `time_sec`, or every clip outside its span) and when every
/// visible clip's rect is degenerate/non-finite by
/// [`shape_clips_bounds`]' rule. Coordinates are used as-is, via
/// that fn — no clamping to `0..=1`.
pub fn shape_clips_bounds_at_time(
    clips: &[ShapeOverlayClip],
    time_sec: f64,
) -> Option<[f32; 4]> {
    let visible: Vec<ShapeOverlayClip> = shape_clips_at_time(clips, time_sec)
        .into_iter()
        .cloned()
        .collect();
    shape_clips_bounds(&visible)
}

// ---------------------------------------------------------------------------
// Point hit-testing (T1934)
// ---------------------------------------------------------------------------

/// Whether the finite point `(px, py)` (picture fractions) lies in
/// the `[x, y, w, h]` rect's half-open box `x <= px < x + w`,
/// `y <= py < y + h`. The left/top edges are inclusive and the
/// right/bottom edges exclusive — the same convention as the
/// positive-area test in [`shape_rects_overlap`] (T1855), where
/// rects touching at `x + w` share no area — so a point on a shared
/// edge belongs to the rect starting there, not the one ending
/// there. Degenerate rects (see [`validated_rect_frac`]: any
/// non-finite component, or a non-positive width/height) contain
/// nothing. Callers pass a point already checked finite; a
/// non-finite `px`/`py` also contains nothing here.
fn shape_rect_contains_point(rect: &[f32; 4], px: f64, py: f64) -> bool {
    if !px.is_finite() || !py.is_finite() {
        return false;
    }
    let Some((rx, ry, rw, rh)) = validated_rect_frac(rect) else {
        return false;
    };
    px >= rx && px < rx + rw && py >= ry && py < ry + rh
}

/// Index of the topmost clip whose `rect_frac` box contains the
/// picture-fraction point `(x, y)`, or `None` when no clip does.
/// Pure and spatial only: time visibility and kind are ignored (a
/// `circle`'s bounding box counts, corner points included — this is
/// box hit-testing, not per-kind geometry), and coordinates are used
/// as-is with no clamping to `0..=1`, like [`shape_rects_overlap`].
///
/// Containment is half-open per axis: `rx <= x < rx + w` and
/// `ry <= y < ry + h` (left/top inclusive, right/bottom exclusive;
/// see `shape_rect_contains_point`), computed in `f64` after
/// `validated_rect_frac` validation. A non-finite `x` or `y`
/// yields `None`; degenerate/non-finite rects are skipped (not
/// fatal), as are clips whose box simply misses the point.
///
/// "Topmost" follows the vec z-order of [`topmost_shape_at_time`]
/// (T1785): the painter paints slice order, so the front is the last
/// entry and the scan runs in reverse — the result is the containing
/// clip with the highest index.
pub fn topmost_shape_at_point(clips: &[ShapeOverlayClip], x: f32, y: f32) -> Option<usize> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (px, py) = (f64::from(x), f64::from(y));
    clips
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, clip)| {
            shape_rect_contains_point(&clip.rect_frac, px, py).then_some(index)
        })
}

/// Indices, front-to-back, of every clip whose `rect_frac` box
/// contains the picture-fraction point `(x, y)`. Pure and spatial
/// only: time visibility and kind are ignored (bounding-box
/// containment for every [`ShapeKind`], not per-kind geometry), and
/// coordinates are used as-is with no clamping to `0..=1`.
///
/// Containment is half-open per axis (`rx <= x < rx + w`,
/// `ry <= y < ry + h`; left/top inclusive, right/bottom exclusive),
/// computed in `f64` after `validated_rect_frac` validation. A
/// non-finite `x` or `y` yields an empty vec; degenerate/non-finite
/// rects never appear in the result.
///
/// Front-to-back order: the front of the z-order is the last entry
/// of the slice (see [`topmost_shape_at_time`]), so indices are
/// returned in descending order — `shapes_at_point(...).first()` is
/// exactly [`topmost_shape_at_point`]'s result.
pub fn shapes_at_point(clips: &[ShapeOverlayClip], x: f32, y: f32) -> Vec<usize> {
    if !x.is_finite() || !y.is_finite() {
        return Vec::new();
    }
    let (px, py) = (f64::from(x), f64::from(y));
    clips
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, clip)| shape_rect_contains_point(&clip.rect_frac, px, py))
        .map(|(index, _)| index)
        .collect()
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

// ---------------------------------------------------------------------------
// SVG export (T1818): shape_to_svg_element
// ---------------------------------------------------------------------------

/// Format `value` for an SVG attribute: two decimal places
/// (`{:.2}`), trailing zeros and a trailing decimal point trimmed
/// (`"200.00"` -> `"200"`, `"0.50"` -> `"0.5"`), with `"-0"` (from a
/// small negative value rounding to zero at 2dp) normalised to
/// `"0"`. There is no pre-existing number formatter in this module
/// to reuse, so this is the exporter's one formatting rule — every
/// numeric attribute emitted by [`shape_to_svg_element`] goes
/// through it. Callers are responsible for finiteness (every value
/// reaching here is finite-checked by the exporter).
fn svg_number(value: f64) -> String {
    let formatted = format!("{value:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Style attributes shared by every exported element, in a fixed
/// order and each with a leading space: `fill` (only when
/// `include_fill`), `stroke`, `stroke-width`, then `fill-opacity`
/// (fill kinds only) and `stroke-opacity` — the opacity attributes
/// only when the corresponding sanitized alpha (`sanitize_alpha`:
/// clamped `0..=1`, non-finite -> `1`) is `< 1.0`, so fully opaque
/// clips export without them. Colours are the clip's
/// `fill_rgba`/`stroke_rgba` RGB channels quantised to `#rrggbb`
/// by [`rgba_to_hex_color`] (alpha travels in the opacity
/// attributes, as in the persistence bridge); the width is
/// `sanitize_stroke_width_px(clip.stroke_width_px)` (finite
/// positive verbatim, else [`DEFAULT_STROKE_WIDTH`]). A `line` is
/// stroke-only (see [`shape_to_svg_element`]), so it passes
/// `include_fill = false` and gets no `fill`/`fill-opacity`.
fn svg_style_attrs(clip: &ShapeOverlayClip, include_fill: bool) -> String {
    let mut attrs = String::new();
    if include_fill {
        attrs.push_str(&format!(
            " fill=\"{}\"",
            rgba_to_hex_color(clip.fill_rgba)
        ));
    }
    attrs.push_str(&format!(
        " stroke=\"{}\"",
        rgba_to_hex_color(clip.stroke_rgba)
    ));
    attrs.push_str(&format!(
        " stroke-width=\"{}\"",
        svg_number(f64::from(sanitize_stroke_width_px(
            clip.stroke_width_px
        )))
    ));
    if include_fill {
        let fill_alpha = sanitize_alpha(clip.fill_rgba[3]);
        if fill_alpha < 1.0 {
            attrs.push_str(&format!(" fill-opacity=\"{}\"", svg_number(fill_alpha)));
        }
    }
    let stroke_alpha = sanitize_alpha(clip.stroke_rgba[3]);
    if stroke_alpha < 1.0 {
        attrs.push_str(&format!(
            " stroke-opacity=\"{}\"",
            svg_number(stroke_alpha)
        ));
    }
    attrs
}

/// Render `clip` as one self-closed SVG element string in canvas
/// pixels, for a canvas of `canvas_w` x `canvas_h` (the caller
/// embeds the result in an `<svg>` with that viewport; no `xmlns`
/// or `id` is emitted). Pure.
///
/// Placement: `clip.rect_frac` is `[x, y, w, h]` in picture
/// fractions, mapped to the pixel box `X = x * canvas_w`,
/// `Y = y * canvas_h`, `W = w * canvas_w`, `H = h * canvas_h`
/// (exactly that mapping, with no clamping to the canvas — unlike
/// [`shape_rect`], which clamps into a picture rect at paint time;
/// here an off-canvas part of the box stays off-canvas and the SVG
/// viewport clips it).
///
/// Returns `None` when:
/// - either canvas dimension is non-finite or `<= 0`;
/// - any `rect_frac` component is non-finite, or its width/height
///   is `<= 0` (the degenerate cases [`shape_rect`] vanishes);
/// - the pixel box (or its right/bottom/centre) overflows to a
///   non-finite value for huge-but-finite canvas dimensions; or
/// - the kind is unsupported (below).
///
/// Kinds (geometry mirrors [`render_shape_overlay`]'s preview
/// shapes, style per [`svg_style_attrs`]):
/// - `Rect` -> `<rect x y width height .../>` over the pixel box.
/// - `Ellipse` -> `<ellipse cx cy rx ry .../>` with centre
///   `(X + W/2, Y + H/2)` and radii `(W/2, H/2)`. `Circle` uses the
///   same element with `rx == ry == min(W, H)/2` (the preview's
///   inscribed-circle radius), so a circle stays round in a
///   non-square box instead of stretching into an ellipse.
/// - `Triangle` -> `<polygon points="..."/>` with the preview's
///   three vertices: top-centre `(cx, Y)`, bottom-right
///   `(X + W, Y + H)`, bottom-left `(X, Y + H)`.
/// - `Line` -> `<line x1 y1 x2 y2 .../>`, the preview's horizontal
///   midline `(X, cy)` to `(X + W, cy)`, stroke-only: the clip's
///   fill colour/alpha are ignored (a line has no interior to
///   fill) and no `fill` attribute is emitted.
/// - `Star` -> `<polygon points="..."/>` with the 5-point star of
///   [`star_points`] at rotation 0, computed in `f64` directly in
///   the pixel box: centre `(cx, cy)`, outer radius
///   `min(W, H)/2`, inner radius `outer/2`, and point `i`
///   (`0..10`) at angle `-PI/2 + i * PI/5` (so point 0 is straight
///   up) with the outer radius on even `i` and the inner radius on
///   odd `i`, at `(cx + cos(angle) * r_i, cy + sin(angle) * r_i)`
///   — the same pure math as `star_points`, with the outer points
///   on the inscribed circle, so every point lies within the box.
///
/// Unsupported kinds return `None` rather than a fabricated
/// shape: `Polygon` and `Path` (the overlay carries no
/// `points`/`path_data` — that geometry lives on
/// `model::ShapeClip` and is dropped by
/// [`model_to_overlay_clip`], see [`shape_overlay_from_svg_path`]'s
/// documented lossiness — so neither the model's point list nor
/// its path data can be reproduced faithfully here, and emitting
/// the preview's default hexagon/diagonal would invent geometry),
/// `Arrow` (no marker/arrowhead is emitted by this exporter), and
/// the six `mesh-*` kinds (no 2D primitive exists for them; the
/// preview's rect placeholder is not exported as if it were the
/// 3D shape).
///
/// All numbers go through [`svg_number`] (`{:.2}`, trimmed).
pub fn shape_to_svg_element(
    clip: &ShapeOverlayClip,
    canvas_w: f64,
    canvas_h: f64,
) -> Option<String> {
    if !canvas_w.is_finite() || !canvas_h.is_finite() || canvas_w <= 0.0 || canvas_h <= 0.0 {
        return None;
    }
    let [frac_x, frac_y, frac_w, frac_h] = clip.rect_frac;
    if !frac_x.is_finite()
        || !frac_y.is_finite()
        || !frac_w.is_finite()
        || !frac_h.is_finite()
        || frac_w <= 0.0
        || frac_h <= 0.0
    {
        return None;
    }
    let x = f64::from(frac_x) * canvas_w;
    let y = f64::from(frac_y) * canvas_h;
    let width = f64::from(frac_w) * canvas_w;
    let height = f64::from(frac_h) * canvas_h;
    let right = x + width;
    let bottom = y + height;
    let cx = x + width / 2.0;
    let cy = y + height / 2.0;
    if !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || !cx.is_finite()
        || !cy.is_finite()
    {
        return None;
    }

    match clip.kind {
        ShapeKind::Rect => Some(format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{} />",
            svg_number(x),
            svg_number(y),
            svg_number(width),
            svg_number(height),
            svg_style_attrs(clip, true),
        )),
        ShapeKind::Ellipse | ShapeKind::Circle => {
            let (rx, ry) = if clip.kind == ShapeKind::Circle {
                let radius = width.min(height) / 2.0;
                (radius, radius)
            } else {
                (width / 2.0, height / 2.0)
            };
            Some(format!(
                "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\"{} />",
                svg_number(cx),
                svg_number(cy),
                svg_number(rx),
                svg_number(ry),
                svg_style_attrs(clip, true),
            ))
        }
        ShapeKind::Line => Some(format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{} />",
            svg_number(x),
            svg_number(cy),
            svg_number(right),
            svg_number(cy),
            svg_style_attrs(clip, false),
        )),
        ShapeKind::Triangle => {
            let points = format!(
                "{},{} {},{} {},{}",
                svg_number(cx),
                svg_number(y),
                svg_number(right),
                svg_number(bottom),
                svg_number(x),
                svg_number(bottom),
            );
            Some(format!(
                "<polygon points=\"{}\"{} />",
                points,
                svg_style_attrs(clip, true),
            ))
        }
        ShapeKind::Star => {
            // Pure math (see the fn docs): centre of the box,
            // outer radius half the smaller side, inner radius
            // half of that, angles from straight up stepping PI/5.
            let r_outer = width.min(height) / 2.0;
            let r_inner = r_outer * 0.5;
            let mut points = String::new();
            for index in 0..10usize {
                let radius = if index % 2 == 0 { r_outer } else { r_inner };
                let angle =
                    -std::f64::consts::FRAC_PI_2 + index as f64 * (std::f64::consts::PI / 5.0);
                let point_x = cx + angle.cos() * radius;
                let point_y = cy + angle.sin() * radius;
                if index > 0 {
                    points.push(' ');
                }
                points.push_str(&format!(
                    "{},{}",
                    svg_number(point_x),
                    svg_number(point_y)
                ));
            }
            Some(format!(
                "<polygon points=\"{}\"{} />",
                points,
                svg_style_attrs(clip, true),
            ))
        }
        // No path-data fidelity on the overlay (see the fn docs):
        // `polygon`/`path` geometry lives on the model clip, the
        // arrow's head is not emitted, and `mesh-*` kinds have no
        // 2D primitive.
        ShapeKind::Polygon
        | ShapeKind::Path
        | ShapeKind::Arrow
        | ShapeKind::MeshCube
        | ShapeKind::MeshSphere
        | ShapeKind::MeshTorus
        | ShapeKind::MeshCone
        | ShapeKind::MeshCylinder
        | ShapeKind::MeshIcosahedron => None,
    }
}

// ---------------------------------------------------------------------------
// SVG path import (T1669): parse_svg_path / svg_path_bounds /
// shape_overlay_from_svg_path
// ---------------------------------------------------------------------------
//
// Pure subset of the SVG path grammar (`d` attribute): commands
// M/m L/l H/h V/v C/c S/s Q/q T/t A/a Z/z, absolute and relative.
// Every emitted coordinate is absolute (relative commands are
// resolved against the current point). Arcs are converted to cubic
// segments by the standard endpoint-to-centre conversion (see
// `svg_arc_to_curve_segments`), so the output vocabulary stays
// MoveTo/LineTo/QuadTo/CurveTo/Close. No rendering happens here.

/// One segment of a parsed SVG path, with all coordinates absolute
/// (relative source commands are resolved by [`parse_svg_path`]).
///
/// Field order for curves: `QuadTo(control_x, control_y, end_x,
/// end_y)` and `CurveTo(control1_x, control1_y, control2_x,
/// control2_y, end_x, end_y)`. `S`/`T` smooth commands are already
/// resolved to `CurveTo`/`QuadTo` (reflected control point filled
/// in), and `A` arcs are already converted to one or more `CurveTo`
/// segments (or a `LineTo` for a zero radius; see
/// [`parse_svg_path`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShapePointCommand {
    /// Start a new subpath at `(x, y)`.
    MoveTo(f32, f32),
    /// Straight segment to `(x, y)`.
    LineTo(f32, f32),
    /// Quadratic Bézier: control `(f32, f32)`, then end `(f32, f32)`.
    QuadTo(f32, f32, f32, f32),
    /// Cubic Bézier: control 1, control 2, then end (all `f32` pairs).
    CurveTo(f32, f32, f32, f32, f32, f32),
    /// Close the current subpath (line back to its `MoveTo` point).
    Close,
}

/// Byte-cursor tokenizer/parser state for [`parse_svg_path`]. Offsets
/// in errors are byte offsets into the input string.
struct SvgPathParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// A comma separator is only legal immediately after a number or
    /// an arc flag (SVG `comma-wsp` sits between parameters) — this
    /// rejects leading commas and commas after a command letter.
    can_comma: bool,
}

impl SvgPathParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_wsp(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0C')) {
            self.pos += 1;
        }
    }

    /// Skip whitespace and at most one comma. Errors on a leading
    /// comma (before any number), a doubled comma, or a comma with
    /// nothing after it (trailing comma at end of input).
    fn skip_separators(&mut self) -> Result<(), String> {
        self.skip_wsp();
        if self.peek() == Some(b',') {
            let comma_offset = self.pos;
            if !self.can_comma {
                return Err(format!("unexpected ',' at offset {comma_offset}"));
            }
            self.pos += 1;
            self.skip_wsp();
            match self.peek() {
                None => return Err(format!("trailing ',' at offset {comma_offset}")),
                Some(b',') => {
                    return Err(format!("unexpected ',' at offset {}", self.pos));
                }
                Some(_) => {}
            }
            self.can_comma = false;
        }
        Ok(())
    }

    /// Parse one SVG number: optional sign, digits with an optional
    /// decimal point (or a leading `.` followed by digits), and an
    /// optional exponent (`e`/`E`, optional sign, digits). Packed
    /// forms the grammar allows fall out of stopping at the first
    /// character that cannot continue *this* number: `10-20`,
    /// `.5.5` and `1e2-5` each lex as two numbers. Non-finite
    /// results (overflow such as `1e999`) are errors.
    fn parse_number(&mut self) -> Result<f32, String> {
        self.skip_separators()?;
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut digits = 0usize;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
            digits += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return Err(format!("expected number at offset {start}"));
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = 0usize;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
                exp_digits += 1;
            }
            if exp_digits == 0 {
                return Err(format!(
                    "invalid number (exponent has no digits) at offset {start}"
                ));
            }
        }
        let text = &self.input[start..self.pos];
        let value: f64 = text
            .parse()
            .map_err(|_| format!("invalid number '{text}' at offset {start}"))?;
        let value = value as f32;
        if !value.is_finite() {
            return Err(format!(
                "number out of range '{text}' at offset {start}"
            ));
        }
        self.can_comma = true;
        Ok(value)
    }

    /// Parse one arc flag: exactly one `0` or `1` character, so packed
    /// forms such as `… 0 0110 10` (rotation 0, flags 0+1, x=10) lex
    /// correctly instead of reading `0110` as one number.
    fn parse_flag(&mut self) -> Result<bool, String> {
        self.skip_separators()?;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                self.can_comma = true;
                Ok(false)
            }
            Some(b'1') => {
                self.pos += 1;
                self.can_comma = true;
                Ok(true)
            }
            _ => Err(format!(
                "expected arc flag (0 or 1) at offset {}",
                self.pos
            )),
        }
    }
}

/// Whether every coordinate of `command` is finite (parser-emitted
/// commands always are; this guards overflow from relative sums/curve
/// reflection/arc scaling composed of individually finite inputs).
fn svg_command_is_finite(command: &ShapePointCommand) -> bool {
    match *command {
        ShapePointCommand::MoveTo(x, y) | ShapePointCommand::LineTo(x, y) => {
            x.is_finite() && y.is_finite()
        }
        ShapePointCommand::QuadTo(a, b, c, d) => {
            a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite()
        }
        ShapePointCommand::CurveTo(a, b, c, d, e, f) => {
            a.is_finite()
                && b.is_finite()
                && c.is_finite()
                && d.is_finite()
                && e.is_finite()
                && f.is_finite()
        }
        ShapePointCommand::Close => true,
    }
}

/// Signed angle from vector `u` to vector `v` (SVG F.6.5 form):
/// `acos` of the normalised dot product, negated when the cross
/// product `u x v` is negative.
fn svg_vector_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    let lengths = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
    let angle = (dot / lengths).clamp(-1.0, 1.0).acos();
    if cross < 0.0 {
        -angle
    } else {
        angle
    }
}

/// Convert one elliptical arc (endpoint parameterisation) to cubic
/// Bézier segments — the standard SVG endpoint→centre conversion
/// (SVG 1.1 F.6.5), then one cubic per at-most-90° slice using
/// `alpha = sin(delta) * (sqrt(4 + 3*tan(delta/2)^2) - 1) / 3`.
///
/// Degenerate cases follow the spec: identical endpoints emit
/// nothing, and a zero radius on either axis emits a single straight
/// `LineTo` to the endpoint. Radii are taken absolute and scaled up
/// when too small to reach both endpoints. The final segment's end
/// point is the arc endpoint verbatim, so endpoints stay exact.
fn svg_arc_to_curve_segments(
    start: (f64, f64),
    end: (f64, f64),
    mut rx: f64,
    mut ry: f64,
    rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
) -> Vec<ShapePointCommand> {
    if start == end {
        return Vec::new();
    }
    if rx == 0.0 || ry == 0.0 {
        return vec![ShapePointCommand::LineTo(end.0 as f32, end.1 as f32)];
    }
    rx = rx.abs();
    ry = ry.abs();
    let phi = rotation_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    // Step 1: (x1', y1') in the rotated ellipse frame.
    let dx = (start.0 - end.0) / 2.0;
    let dy = (start.1 - end.1) / 2.0;
    let x1p = cos_phi * dx + sin_phi * dy;
    let y1p = -sin_phi * dx + cos_phi * dy;

    // Step 2: scale radii up when they cannot reach both endpoints.
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }

    // Step 3: centre (cx', cy') in the rotated frame. The sign picks
    // the centre: positive when large-arc != sweep, negative when
    // they are equal.
    let (rx2, ry2) = (rx * rx, ry * ry);
    let numerator = rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p;
    let denominator = rx2 * y1p * y1p + ry2 * x1p * x1p;
    let co = (numerator.max(0.0) / denominator).sqrt();
    let sign = if large_arc != sweep { 1.0 } else { -1.0 };
    let cxp = sign * co * (rx * y1p / ry);
    let cyp = sign * co * (-ry * x1p / rx);

    // Step 4: centre in the original frame, start angle, sweep angle.
    let cx = cos_phi * cxp - sin_phi * cyp + (start.0 + end.0) / 2.0;
    let cy = sin_phi * cxp + cos_phi * cyp + (start.1 + end.1) / 2.0;
    let theta1 = svg_vector_angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dtheta = svg_vector_angle(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    } else if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    }

    // One cubic per at-most-90° slice; each control point sits
    // `alpha` along the ellipse tangent (derivative wrt theta).
    let segments = ((dtheta.abs() / std::f64::consts::FRAC_PI_2).ceil() as usize).max(1);
    let delta = dtheta / segments as f64;
    let alpha = delta.sin() * ((4.0 + 3.0 * (delta / 2.0).tan().powi(2)).sqrt() - 1.0) / 3.0;
    let ellipse_point = |theta: f64| {
        let (sin_t, cos_t) = theta.sin_cos();
        let (ex, ey) = (rx * cos_t, ry * sin_t);
        (cx + cos_phi * ex - sin_phi * ey, cy + sin_phi * ex + cos_phi * ey)
    };
    let ellipse_tangent = |theta: f64| {
        let (sin_t, cos_t) = theta.sin_cos();
        let (dx, dy) = (-rx * sin_t, ry * cos_t);
        (cos_phi * dx - sin_phi * dy, sin_phi * dx + cos_phi * dy)
    };
    let mut out = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta_a = theta1 + delta * index as f64;
        let theta_b = theta_a + delta;
        let point_a = ellipse_point(theta_a);
        let point_b = if index + 1 == segments {
            end
        } else {
            ellipse_point(theta_b)
        };
        let tangent_a = ellipse_tangent(theta_a);
        let tangent_b = ellipse_tangent(theta_b);
        out.push(ShapePointCommand::CurveTo(
            (point_a.0 + alpha * tangent_a.0) as f32,
            (point_a.1 + alpha * tangent_a.1) as f32,
            (point_b.0 - alpha * tangent_b.0) as f32,
            (point_b.1 - alpha * tangent_b.1) as f32,
            point_b.0 as f32,
            point_b.1 as f32,
        ));
    }
    out
}

/// Parse an SVG path data string (`d`) into absolute
/// [`ShapePointCommand`]s. Pure.
///
/// Supported subset: `M/m L/l H/h V/v C/c S/s Q/q T/t A/a Z/z`.
/// `S`/`T` reflections are resolved (reflect the previous segment's
/// second/cubic or quadratic control point about the current point;
/// the current point itself when the previous command was not of the
/// matching kind), and `A` arcs are converted to `CurveTo` segments
/// (see `svg_arc_to_curve_segments`) — there is no arc variant in
/// the output. All coordinates in the output are absolute.
///
/// Lexing: whitespace and/or a single comma separates numbers; signs
/// and decimal points also separate packed numbers (`10-20`,
/// `.5.5`), exponents are supported (`1e2`, `2E-1`), command letters
/// need no separator (`M0 0L10 10Z`), parameter groups repeat
/// implicitly (after `M`/`m` the implicit command is `L`/`l`), and
/// arc flags are single `0`/`1` characters so they may pack against
/// neighbouring numbers. The first command must be a moveto.
///
/// Errors are `String`s naming the problem and the byte offset where
/// it was detected (or where the offending number starts): empty
/// input, a non-moveto first command, an unknown command letter, a
/// missing/invalid/non-finite number, a doubled or trailing comma,
/// a bad arc flag, or a coordinate that overflowed to non-finite
/// while resolving relative/reflected/arc values. A number directly
/// after `Z`/`z` (no new command) is an error, as in the grammar.
pub fn parse_svg_path(d: &str) -> Result<Vec<ShapePointCommand>, String> {
    let mut parser = SvgPathParser {
        input: d,
        bytes: d.as_bytes(),
        pos: 0,
        can_comma: false,
    };
    let mut commands: Vec<ShapePointCommand> = Vec::new();
    let mut current = (0.0f32, 0.0f32);
    let mut subpath_start = (0.0f32, 0.0f32);
    let mut seen_moveto = false;
    // Previous segment's control point for S/T reflection, in
    // absolute coordinates. Cleared by any command that is not the
    // matching curve kind (including A, whose emitted CurveTo
    // segments do not count: the *source* command was an arc).
    let mut prev_cubic_control2: Option<(f32, f32)> = None;
    let mut prev_quad_control: Option<(f32, f32)> = None;
    let mut active_command: Option<u8> = None;

    // Resolve a possibly-relative (x, y) argument pair against the
    // current point (a plain fn, not a closure, so `current` stays
    // assignable between segments).
    fn resolve(current: (f32, f32), relative: bool, x: f32, y: f32) -> (f32, f32) {
        if relative {
            (current.0 + x, current.1 + y)
        } else {
            (x, y)
        }
    }

    loop {
        parser.skip_separators()?;
        let Some(byte) = parser.peek() else {
            break;
        };
        let (command_byte, explicit_command) = if byte.is_ascii_alphabetic() {
            let offset = parser.pos;
            parser.pos += 1;
            parser.can_comma = false;
            if !matches!(
                byte,
                b'M' | b'm'
                    | b'L'
                    | b'l'
                    | b'H'
                    | b'h'
                    | b'V'
                    | b'v'
                    | b'C'
                    | b'c'
                    | b'S'
                    | b's'
                    | b'Q'
                    | b'q'
                    | b'T'
                    | b't'
                    | b'A'
                    | b'a'
                    | b'Z'
                    | b'z'
            ) {
                return Err(format!(
                    "unsupported SVG path command '{}' at offset {offset}",
                    byte as char
                ));
            }
            if !seen_moveto && !matches!(byte, b'M' | b'm') {
                return Err(format!(
                    "expected moveto 'M'/'m' at offset {offset}, found '{}'",
                    byte as char
                ));
            }
            active_command = Some(byte);
            (byte, true)
        } else if matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.') {
            let Some(active) = active_command else {
                return Err(format!(
                    "expected moveto 'M'/'m' at offset {}",
                    parser.pos
                ));
            };
            if matches!(active, b'Z' | b'z') {
                return Err(format!(
                    "expected a command after 'Z'/'z' at offset {}",
                    parser.pos
                ));
            }
            (active, false)
        } else {
            let shown = if byte.is_ascii_graphic() {
                format!("'{}'", byte as char)
            } else {
                format!("byte {:#04x}", byte)
            };
            return Err(format!(
                "unexpected character {shown} at offset {}",
                parser.pos
            ));
        };

        let relative = command_byte.is_ascii_lowercase();
        let mut pending: Vec<ShapePointCommand> = Vec::new();
        match command_byte {
            b'M' | b'm' => {
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let point = resolve(current, relative, x, y);
                if explicit_command {
                    subpath_start = point;
                    seen_moveto = true;
                    pending.push(ShapePointCommand::MoveTo(point.0, point.1));
                } else {
                    // Implicit repeats of moveto are lineto (SVG).
                    pending.push(ShapePointCommand::LineTo(point.0, point.1));
                }
                current = point;
                prev_cubic_control2 = None;
                prev_quad_control = None;
            }
            b'L' | b'l' => {
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let point = resolve(current, relative, x, y);
                pending.push(ShapePointCommand::LineTo(point.0, point.1));
                current = point;
                prev_cubic_control2 = None;
                prev_quad_control = None;
            }
            b'H' | b'h' => {
                let x = parser.parse_number()?;
                let point = if relative {
                    (current.0 + x, current.1)
                } else {
                    (x, current.1)
                };
                pending.push(ShapePointCommand::LineTo(point.0, point.1));
                current = point;
                prev_cubic_control2 = None;
                prev_quad_control = None;
            }
            b'V' | b'v' => {
                let y = parser.parse_number()?;
                let point = if relative {
                    (current.0, current.1 + y)
                } else {
                    (current.0, y)
                };
                pending.push(ShapePointCommand::LineTo(point.0, point.1));
                current = point;
                prev_cubic_control2 = None;
                prev_quad_control = None;
            }
            b'C' | b'c' => {
                let x1 = parser.parse_number()?;
                let y1 = parser.parse_number()?;
                let x2 = parser.parse_number()?;
                let y2 = parser.parse_number()?;
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let control1 = resolve(current, relative, x1, y1);
                let control2 = resolve(current, relative, x2, y2);
                let point = resolve(current, relative, x, y);
                pending.push(ShapePointCommand::CurveTo(
                    control1.0,
                    control1.1,
                    control2.0,
                    control2.1,
                    point.0,
                    point.1,
                ));
                prev_cubic_control2 = Some(control2);
                prev_quad_control = None;
                current = point;
            }
            b'S' | b's' => {
                let x2 = parser.parse_number()?;
                let y2 = parser.parse_number()?;
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let control1 = match prev_cubic_control2 {
                    Some((px, py)) => (2.0 * current.0 - px, 2.0 * current.1 - py),
                    None => current,
                };
                let control2 = resolve(current, relative, x2, y2);
                let point = resolve(current, relative, x, y);
                pending.push(ShapePointCommand::CurveTo(
                    control1.0,
                    control1.1,
                    control2.0,
                    control2.1,
                    point.0,
                    point.1,
                ));
                prev_cubic_control2 = Some(control2);
                prev_quad_control = None;
                current = point;
            }
            b'Q' | b'q' => {
                let x1 = parser.parse_number()?;
                let y1 = parser.parse_number()?;
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let control = resolve(current, relative, x1, y1);
                let point = resolve(current, relative, x, y);
                pending.push(ShapePointCommand::QuadTo(
                    control.0,
                    control.1,
                    point.0,
                    point.1,
                ));
                prev_quad_control = Some(control);
                prev_cubic_control2 = None;
                current = point;
            }
            b'T' | b't' => {
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let control = match prev_quad_control {
                    Some((px, py)) => (2.0 * current.0 - px, 2.0 * current.1 - py),
                    None => current,
                };
                let point = resolve(current, relative, x, y);
                pending.push(ShapePointCommand::QuadTo(
                    control.0,
                    control.1,
                    point.0,
                    point.1,
                ));
                prev_quad_control = Some(control);
                prev_cubic_control2 = None;
                current = point;
            }
            b'A' | b'a' => {
                let rx = parser.parse_number()?;
                let ry = parser.parse_number()?;
                let rotation = parser.parse_number()?;
                let large_arc = parser.parse_flag()?;
                let sweep = parser.parse_flag()?;
                let x = parser.parse_number()?;
                let y = parser.parse_number()?;
                let point = resolve(current, relative, x, y);
                pending = svg_arc_to_curve_segments(
                    (f64::from(current.0), f64::from(current.1)),
                    (f64::from(point.0), f64::from(point.1)),
                    f64::from(rx),
                    f64::from(ry),
                    f64::from(rotation),
                    large_arc,
                    sweep,
                );
                prev_cubic_control2 = None;
                prev_quad_control = None;
                current = point;
            }
            b'Z' | b'z' => {
                pending.push(ShapePointCommand::Close);
                current = subpath_start;
                prev_cubic_control2 = None;
                prev_quad_control = None;
            }
            _ => unreachable!("command letter validated above"),
        }

        for command in pending {
            if !svg_command_is_finite(&command) {
                return Err(format!(
                    "coordinate out of range at offset {}",
                    parser.pos
                ));
            }
            commands.push(command);
        }
    }

    if commands.is_empty() {
        return Err(
            "empty SVG path at offset 0: expected moveto 'M'/'m'".to_string(),
        );
    }
    Ok(commands)
}

/// Bounds `(min_x, min_y, max_x, max_y)` of a parsed SVG path as the
/// axis-aligned hull of *every* coordinate pair in `commands` —
/// endpoints and Bézier control points alike. This is a
/// conservative hull: a curve can bulge outside its endpoints but
/// never outside the hull of its control points, so the result
/// contains the rendered path (possibly with slack). `Close`
/// contributes no point (its subpath start was already a `MoveTo`).
///
/// `None` when no finite point exists: an empty slice, only
/// `Close`s, or every coordinate non-finite. Points with a
/// non-finite component (only constructible by hand — the parser
/// rejects them) are skipped. Pure.
pub fn svg_path_bounds(
    commands: &[ShapePointCommand],
) -> Option<(f32, f32, f32, f32)> {
    let mut bounds: Option<(f32, f32, f32, f32)> = None;
    let mut include = |x: f32, y: f32| {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((min_x, min_y, max_x, max_y)) => (
                min_x.min(x),
                min_y.min(y),
                max_x.max(x),
                max_y.max(y),
            ),
        });
    };
    for command in commands {
        match *command {
            ShapePointCommand::MoveTo(x, y) | ShapePointCommand::LineTo(x, y) => {
                include(x, y)
            }
            ShapePointCommand::QuadTo(cx, cy, x, y) => {
                include(cx, cy);
                include(x, y);
            }
            ShapePointCommand::CurveTo(c1x, c1y, c2x, c2y, x, y) => {
                include(c1x, c1y);
                include(c2x, c2y);
                include(x, y);
            }
            ShapePointCommand::Close => {}
        }
    }
    bounds
}

/// Build a `path`-kind preview [`ShapeOverlayClip`] from SVG path
/// data `d` under clip id `id`, at the default placement (start 0,
/// [`DEFAULT_DURATION_SEC`], core default fill/stroke — override the
/// fields afterwards if needed). Pure; see [`parse_svg_path`] for
/// the accepted subset and error strings (propagated verbatim),
/// plus an `Err` when the parsed path contains no point at all.
///
/// Placement (`rect_frac`, picture fractions): when the parsed
/// control-point hull ([`svg_path_bounds`]) already lies inside the
/// unit square — normalised path coordinates, as core `path` clips
/// carry — the rect is that hull (degenerate zero sizes fall back
/// per-component through the bridge sanitiser). Otherwise the hull
/// is in raw SVG user units with no viewBox to map them against, so
/// the overlay keeps its default centred half-frame rect.
///
/// Documented lossiness: [`ShapeOverlayClip`] has no `points` or
/// `path_data` field (those live on `model::ShapeClip`), so the
/// geometry itself is *not* carried by the returned clip — curves,
/// subpaths and closure are validated and dropped, and converting
/// the overlay back with [`overlay_clip_to_model`] regenerates the
/// default two-point `path` geometry rather than the SVG shape.
/// Callers that need fidelity must keep the original `d` and write
/// it to `model::ShapeClip.path_data` themselves; this helper is
/// the validated import/placement step, not a geometry store.
pub fn shape_overlay_from_svg_path(
    d: &str,
    id: &str,
) -> Result<ShapeOverlayClip, String> {
    let commands = parse_svg_path(d)?;
    let (min_x, min_y, max_x, max_y) = svg_path_bounds(&commands)
        .ok_or_else(|| "SVG path has no points: expected moveto 'M'/'m'".to_string())?;
    let rect_frac = if min_x >= 0.0 && min_y >= 0.0 && max_x <= 1.0 && max_y <= 1.0 {
        sanitize_rect_frac([min_x, min_y, max_x - min_x, max_y - min_y])
    } else {
        default_overlay_rect_frac()
    };
    let defaults = ShapeOverlayClip::default();
    Ok(ShapeOverlayClip::new(
        id,
        0.0,
        DEFAULT_DURATION_SEC,
        ShapeKind::Path,
        rect_frac,
        defaults.fill_rgba,
        defaults.stroke_rgba,
        defaults.stroke_width_px,
    ))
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
        assert_eq!(model.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
        assert_eq!(model.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 });
        assert_eq!(model.transform.anchor, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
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
                Some(model::Point3 { extra: std::collections::BTreeMap::new(),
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

    // --- rect overlap (T1855) -------------------------------------------------

    #[test]
    fn shape_rects_overlap_table() {
        // (a, b, expected): positive-area intersection only.
        let cases: [([f32; 4], [f32; 4], bool); 12] = [
            // Identical rects.
            ([0.0, 0.0, 0.5, 0.5], [0.0, 0.0, 0.5, 0.5], true),
            // Partial overlap on both axes.
            ([0.0, 0.0, 0.5, 0.5], [0.25, 0.25, 0.5, 0.5], true),
            // Containment: small inside big, and the symmetric order.
            ([0.0, 0.0, 1.0, 1.0], [0.25, 0.25, 0.5, 0.5], true),
            ([0.25, 0.25, 0.5, 0.5], [0.0, 0.0, 1.0, 1.0], true),
            // Touching edges (right, bottom) and a touching corner.
            ([0.0, 0.0, 0.5, 0.5], [0.5, 0.0, 0.5, 0.5], false),
            ([0.0, 0.0, 0.5, 0.5], [0.0, 0.5, 0.5, 0.5], false),
            ([0.0, 0.0, 0.5, 0.5], [0.5, 0.5, 0.5, 0.5], false),
            // Disjoint on x, on y, and overlapping only on x.
            ([0.0, 0.0, 0.5, 0.5], [0.75, 0.0, 0.5, 0.5], false),
            ([0.0, 0.0, 0.5, 0.5], [0.0, 0.75, 0.5, 0.5], false),
            ([0.0, 0.0, 0.5, 0.5], [0.25, 0.75, 0.5, 0.5], false),
            // Coordinates are used as-is (no 0..=1 clamping).
            ([-0.5, -0.5, 0.5, 0.5], [-0.25, -0.25, 0.5, 0.5], true),
            ([2.0, 2.0, 0.5, 0.5], [2.25, 2.25, 0.5, 0.5], true),
        ];
        for (a, b, expected) in cases {
            assert_eq!(shape_rects_overlap(&a, &b), expected, "{a:?} vs {b:?}");
            assert_eq!(
                shape_rects_overlap(&b, &a),
                expected,
                "symmetric: {b:?} vs {a:?}"
            );
            assert_eq!(
                shape_overlap_area_fraction(&a, &b) > 0.0,
                expected,
                "fraction agrees with overlap: {a:?} vs {b:?}"
            );
        }

        // Any degenerate/non-finite rect never overlaps, in either seat.
        let valid = [0.0, 0.0, 0.5, 0.5];
        for degenerate in [
            [0.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 0.5, 0.0],
            [0.0, 0.0, -0.5, 0.5],
            [0.0, 0.0, 0.5, -1.0],
            [f32::NAN, 0.0, 0.5, 0.5],
            [0.0, f32::INFINITY, 0.5, 0.5],
            [0.0, 0.0, f32::NAN, 0.5],
            [0.0, 0.0, 0.5, f32::NEG_INFINITY],
        ] {
            assert!(
                !shape_rects_overlap(&degenerate, &valid),
                "degenerate a: {degenerate:?}"
            );
            assert!(
                !shape_rects_overlap(&valid, &degenerate),
                "degenerate b: {degenerate:?}"
            );
        }
    }

    #[test]
    fn shape_overlap_area_fraction_table() {
        // (a, b, expected intersection-area / area_a); dyadic values
        // keep the f64 results exact.
        let cases: [([f32; 4], [f32; 4], f64); 10] = [
            // Identical rects cover all of a.
            ([0.0, 0.0, 0.5, 0.5], [0.0, 0.0, 0.5, 0.5], 1.0),
            // Partial: half of a's width shared -> 0.5 of its area.
            ([0.0, 0.0, 0.5, 0.5], [0.25, 0.0, 0.5, 0.5], 0.5),
            // Partial on both axes: a quarter of the unit square.
            ([0.0, 0.0, 1.0, 1.0], [0.5, 0.5, 1.0, 1.0], 0.25),
            // Asymmetric containment: small b in big a -> area ratio;
            // a inside big b -> all of a.
            ([0.0, 0.0, 1.0, 1.0], [0.25, 0.25, 0.5, 0.5], 0.25),
            ([0.25, 0.25, 0.5, 0.5], [0.0, 0.0, 1.0, 1.0], 1.0),
            // Disjoint and merely touching share no area.
            ([0.0, 0.0, 0.5, 0.5], [0.75, 0.0, 0.5, 0.5], 0.0),
            ([0.0, 0.0, 0.5, 0.5], [0.5, 0.25, 0.5, 0.5], 0.0),
            // Degenerate a has no area to divide by; degenerate or
            // non-finite b intersects nothing.
            ([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0], 0.0),
            ([0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 0.0], 0.0),
            ([f32::NAN, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0], 0.0),
        ];
        for (a, b, expected) in cases {
            let got = shape_overlap_area_fraction(&a, &b);
            assert!(
                (got - expected).abs() < 1e-12,
                "{a:?} vs {b:?}: got {got}, expected {expected}"
            );
        }
        // Non-finite / non-positive b against a valid a is also 0.
        let valid = [0.0, 0.0, 1.0, 1.0];
        for bad_b in [
            [0.0, 0.0, -1.0, 1.0],
            [0.0, f32::NAN, 1.0, 1.0],
            [0.0, 0.0, 1.0, f32::INFINITY],
        ] {
            assert_eq!(
                shape_overlap_area_fraction(&valid, &bad_b),
                0.0,
                "bad b: {bad_b:?}"
            );
        }
    }

    #[test]
    fn overlapping_shape_indices_table() {
        let rects: [[f32; 4]; 7] = [
            [0.0, 0.0, 0.5, 0.5],       // 0: target
            [0.25, 0.25, 0.5, 0.5],     // 1: partial overlap with 0
            [0.5, 0.0, 0.5, 0.5],       // 2: touches 0's right edge only
            [0.1, 0.1, 0.1, 0.1],       // 3: contained in 0
            [2.0, 2.0, 0.5, 0.5],       // 4: disjoint from 0
            [0.0, 0.0, 0.0, 0.5],       // 5: degenerate (zero width)
            [f32::NAN, 0.0, 0.5, 0.5],  // 6: non-finite
        ];
        let clips: Vec<ShapeOverlayClip> = rects
            .iter()
            .map(|rect| overlay_clip(ShapeKind::Rect, *rect))
            .collect();

        // Slice order, self excluded, touching/degenerate excluded.
        assert_eq!(overlapping_shape_indices(&clips, 0), vec![1, 3]);
        // From clip 2: touches 0 (excluded) but overlaps 1.
        assert_eq!(overlapping_shape_indices(&clips, 2), vec![1]);
        // Degenerate targets overlap nothing.
        assert_eq!(overlapping_shape_indices(&clips, 5), Vec::<usize>::new());
        assert_eq!(overlapping_shape_indices(&clips, 6), Vec::<usize>::new());
        // Out-of-bounds index, and any index into an empty slice.
        assert_eq!(overlapping_shape_indices(&clips, 99), Vec::<usize>::new());
        assert_eq!(
            overlapping_shape_indices(&[], 0),
            Vec::<usize>::new(),
            "empty slice"
        );
    }

    // --- clip area (T2147) -------------------------------------------------------

    #[test]
    fn shape_area_fraction_table() {
        // (rect, expected w * h); dyadic values keep the f64 exact.
        let cases: [([f32; 4], f64); 7] = [
            ([0.0, 0.0, 1.0, 1.0], 1.0),
            ([0.25, 0.25, 0.5, 0.5], 0.25),
            ([0.0, 0.0, 0.5, 0.25], 0.125),
            // Position is irrelevant: only w and h count.
            ([0.5, 0.75, 0.25, 0.5], 0.125),
            // Outside the unit square: used as-is, unclamped.
            ([2.0, 2.0, 0.5, 0.5], 0.25),
            ([0.0, 0.0, 2.0, 1.0], 2.0),
            ([0.0, 0.0, 0.25, 0.25], 0.0625),
        ];
        for (rect, expected) in cases {
            let clip = overlay_clip(ShapeKind::Rect, rect);
            let got = shape_area_fraction(&clip);
            assert!(
                (got - expected).abs() < 1e-12,
                "{rect:?}: got {got}, expected {expected}"
            );
        }
        // Kind is ignored (bounding box, not painted geometry).
        let rect = [0.25, 0.25, 0.5, 0.5];
        assert_eq!(
            shape_area_fraction(&overlay_clip(ShapeKind::Circle, rect)),
            shape_area_fraction(&overlay_clip(ShapeKind::Rect, rect))
        );
        // Degenerate/non-finite rects (validated_rect_frac rule) -> 0.
        for degenerate in [
            [0.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 0.5, 0.0],
            [0.0, 0.0, -0.5, 0.5],
            [0.0, 0.0, 0.5, -1.0],
            [f32::NAN, 0.0, 0.5, 0.5],
            [0.0, f32::INFINITY, 0.5, 0.5],
            [0.0, 0.0, f32::NAN, 0.5],
            [0.0, 0.0, 0.5, f32::NEG_INFINITY],
        ] {
            assert_eq!(
                shape_area_fraction(&overlay_clip(ShapeKind::Rect, degenerate)),
                0.0,
                "degenerate: {degenerate:?}"
            );
        }
    }

    #[test]
    fn shapes_total_area_fraction_sums_and_double_counts_overlaps() {
        // Empty slice sums to 0.
        assert_eq!(shapes_total_area_fraction(&[]), 0.0);
        // Single clip is its own area.
        let single = [overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5])];
        assert_eq!(shapes_total_area_fraction(&single), 0.25);
        // Disjoint clips simply add up.
        let disjoint = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.5, 0.0, 0.5, 0.5]),
        ];
        assert_eq!(shapes_total_area_fraction(&disjoint), 0.5);
        // Overlapping (identical) clips are double-counted, not
        // unioned: two 0.25 boxes over the same pixels total 0.5.
        let identical = [
            overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]),
            overlay_clip(ShapeKind::Ellipse, [0.25, 0.25, 0.5, 0.5]),
        ];
        assert_eq!(shapes_total_area_fraction(&identical), 0.5);
        // The total can exceed 1.0.
        let full_frame = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]),
        ];
        assert_eq!(shapes_total_area_fraction(&full_frame), 2.0);
        // Degenerate/non-finite clips contribute 0 without failing
        // the sum; valid neighbours still count.
        let mixed = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.0, 0.5]),
            overlay_clip(ShapeKind::Rect, [f32::NAN, 0.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]),
        ];
        assert_eq!(shapes_total_area_fraction(&mixed), 0.5);
    }

    // --- lookup by id (T2127) --------------------------------------------------

    #[test]
    fn shape_clip_by_id_and_index_find_first_trimmed_match() {
        // `overlay_clip` seeds id "s1" (start 2.0); the later clips
        // mutate id/start so duplicates are distinguishable by value
        // and by index.
        let first = overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]);
        assert_eq!(first.id, "s1");
        let mut dup_first = overlay_clip(ShapeKind::Ellipse, [0.25, 0.25, 0.5, 0.5]);
        dup_first.id = "b".to_string();
        dup_first.start_sec = 10.0;
        let mut dup_second = dup_first.clone();
        dup_second.start_sec = 20.0;
        let mut last = overlay_clip(ShapeKind::Star, [0.5, 0.0, 0.25, 0.5]);
        last.id = "c".to_string();
        last.start_sec = 30.0;
        let clips = vec![first, dup_first, dup_second, last];

        assert_eq!(shape_clip_index_by_id(&clips, "s1"), Some(0));
        assert_eq!(shape_clip_by_id(&clips, "s1"), Some(&clips[0]));
        // The query is trimmed before comparison.
        assert_eq!(shape_clip_index_by_id(&clips, " b "), Some(1));
        assert_eq!(shape_clip_by_id(&clips, "\tc\n"), Some(&clips[3]));
        assert_eq!(shape_clip_index_by_id(&clips, "\tc\n"), Some(3));
        // Duplicates resolve to the first entry in slice order (the
        // 10s "b", not the 20s one), by reference and by value.
        let found = shape_clip_by_id(&clips, "b").expect("b present");
        assert!(std::ptr::eq(found, &clips[1]), "first duplicate wins");
        assert_eq!(found.start_sec, 10.0);
        assert_eq!(shape_clip_index_by_id(&clips, "b"), Some(1));
    }

    #[test]
    fn shape_clip_by_id_and_index_blank_and_missing_are_none() {
        // Blank-id clips are present to prove a blank query matches
        // nothing — not even them.
        let mut blank = overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]);
        blank.id = String::new();
        let mut spaces = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        spaces.id = "   ".to_string();
        // Unmutated `overlay_clip`: id "s1".
        let real = overlay_clip(ShapeKind::Rect, [0.5, 0.0, 0.25, 0.5]);
        let clips = vec![blank, spaces, real];
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(shape_clip_by_id(&clips, blank), None, "query {blank:?}");
            assert_eq!(
                shape_clip_index_by_id(&clips, blank),
                None,
                "query {blank:?}"
            );
        }
        // A missing id, a case mismatch (comparison is exact after
        // trimming), and an empty slice are all `None`.
        assert_eq!(shape_clip_by_id(&clips, "missing"), None);
        assert_eq!(shape_clip_index_by_id(&clips, "missing"), None);
        assert_eq!(shape_clip_by_id(&clips, "S1"), None, "case-sensitive");
        assert_eq!(shape_clip_index_by_id(&clips, "S1"), None, "case-sensitive");
        assert_eq!(shape_clip_by_id(&[], "s1"), None);
        assert_eq!(shape_clip_index_by_id(&[], "s1"), None);
        // ...while a non-blank query still finds the real clip past
        // the blank-id entries.
        assert_eq!(shape_clip_index_by_id(&clips, "s1"), Some(2));
        assert_eq!(shape_clip_by_id(&clips, " s1 "), Some(&clips[2]));
        // Stored ids are compared verbatim: only the query is
        // trimmed, so a stored id carrying its own surrounding
        // whitespace matches neither spelling.
        let mut padded = overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]);
        padded.id = " s1 ".to_string();
        let padded_clips = [padded];
        assert_eq!(shape_clip_by_id(&padded_clips, "s1"), None, "stored verbatim");
        assert_eq!(
            shape_clip_index_by_id(&padded_clips, " s1 "),
            None,
            "only the query is trimmed"
        );
    }

    // --- clip bounds (T1886) ---------------------------------------------------

    #[test]
    fn shape_clips_bounds_single_and_union() {
        // Single clip: its `[x, y, w, h]` becomes `[x, y, x+w, y+h]`.
        let single = [overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5])];
        assert_eq!(
            shape_clips_bounds(&single),
            Some([0.25, 0.25, 0.75, 0.75])
        );
        assert_eq!(
            shape_bounds_area(shape_clips_bounds(&single).expect("bounds")),
            0.25
        );

        // Disjoint rects: the union spans the gaps between them, and
        // the extremes come from different clips on different axes.
        let disjoint = [
            overlay_clip(ShapeKind::Rect, [0.5, 0.0, 0.25, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.75, 0.25, 0.25]),
            overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.25, 0.25]),
        ];
        assert_eq!(
            shape_clips_bounds(&disjoint),
            Some([0.0, 0.0, 0.75, 1.0])
        );
        assert_eq!(
            shape_bounds_area(shape_clips_bounds(&disjoint).expect("bounds")),
            0.75
        );
    }

    #[test]
    fn shape_clips_bounds_skips_degenerate_and_empty_is_none() {
        // Degenerate / non-finite rects are skipped, however far out
        // their coordinates sit; only the one valid rect bounds.
        let mixed = [
            overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [2.0, 2.0, 0.0, 0.5]),
            overlay_clip(ShapeKind::Rect, [-1.0, -1.0, 0.5, -0.5]),
            overlay_clip(ShapeKind::Rect, [f32::NAN, 0.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, f32::INFINITY, 0.5, 0.5]),
        ];
        assert_eq!(
            shape_clips_bounds(&mixed),
            Some([0.25, 0.25, 0.75, 0.75])
        );

        // Empty slice, and a slice whose every rect is degenerate /
        // non-finite, both have nothing to bound.
        assert_eq!(shape_clips_bounds(&[]), None, "empty slice");
        let all_degenerate = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.0, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, -0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.0, f32::NAN, 0.5, 0.5]),
        ];
        assert_eq!(shape_clips_bounds(&all_degenerate), None);
    }

    #[test]
    fn shape_bounds_area_table() {
        // (bounds, expected); dyadic values keep the f32 results exact.
        let cases: [([f32; 4], f32); 8] = [
            ([0.0, 0.0, 0.5, 0.25], 0.125),
            ([0.25, 0.25, 0.75, 0.75], 0.25),
            ([0.0, 0.0, 1.0, 1.0], 1.0),
            // Negative coordinates are fine; only the span matters.
            ([-0.5, -0.5, 0.5, 0.5], 1.0),
            // Degenerate: zero width / zero height.
            ([0.25, 0.25, 0.25, 0.75], 0.0),
            ([0.0, 0.5, 1.0, 0.5], 0.0),
            // Inverted on either axis.
            ([0.75, 0.0, 0.25, 1.0], 0.0),
            ([0.0, 1.0, 1.0, 0.0], 0.0),
        ];
        for (bounds, expected) in cases {
            assert_eq!(shape_bounds_area(bounds), expected, "{bounds:?}");
        }
        // Any non-finite component yields no area.
        for bad in [
            [f32::NAN, 0.0, 1.0, 1.0],
            [0.0, f32::NEG_INFINITY, 1.0, 1.0],
            [0.0, 0.0, f32::INFINITY, 1.0],
            [0.0, 0.0, 1.0, f32::NAN],
        ] {
            assert_eq!(shape_bounds_area(bad), 0.0, "{bad:?}");
        }
    }

    // --- point hit-testing (T1934) ---------------------------------------------

    #[test]
    fn shape_at_point_half_open_boundaries_and_nonfinite_point() {
        // Box [0.25, 0.25) .. [0.75, 0.75): left/top inclusive,
        // right/bottom exclusive, on both axes independently.
        let clips = [overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5])];
        for (x, y) in [
            (0.25, 0.25),
            (0.25, 0.5),
            (0.5, 0.25),
            (0.5, 0.5),
            (0.625, 0.625),
        ] {
            assert_eq!(topmost_shape_at_point(&clips, x, y), Some(0), "{x}, {y}");
            assert_eq!(shapes_at_point(&clips, x, y), vec![0], "{x}, {y}");
        }
        for (x, y) in [
            (0.75, 0.25),
            (0.25, 0.75),
            (0.75, 0.75),
            (0.75, 0.5),
            (0.5, 0.75),
            (0.125, 0.5),
            (0.5, 0.125),
            (0.0, 0.0),
        ] {
            assert_eq!(topmost_shape_at_point(&clips, x, y), None, "{x}, {y}");
            assert_eq!(shapes_at_point(&clips, x, y), Vec::<usize>::new(), "{x}, {y}");
        }

        // A shared edge belongs to the rect starting there: x=0.5 is
        // clip 0's exclusive right edge but clip 1's inclusive left.
        let adjacent = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [0.5, 0.0, 0.5, 0.5]),
        ];
        assert_eq!(shapes_at_point(&adjacent, 0.5, 0.25), vec![1]);
        assert_eq!(topmost_shape_at_point(&adjacent, 0.5, 0.25), Some(1));

        // Coordinates are used as-is: boxes outside the unit square
        // still hit (no clamping), at their exact edges too.
        let outside = [
            overlay_clip(ShapeKind::Rect, [-1.0, -1.0, 0.5, 0.5]),
            overlay_clip(ShapeKind::Rect, [2.0, 2.0, 0.5, 0.5]),
        ];
        assert_eq!(shapes_at_point(&outside, -0.75, -0.75), vec![0]);
        assert_eq!(shapes_at_point(&outside, -1.0, -1.0), vec![0]);
        assert_eq!(shapes_at_point(&outside, -0.5, -0.75), Vec::<usize>::new());
        assert_eq!(shapes_at_point(&outside, 2.25, 2.25), vec![1]);

        // A non-finite point on either axis hits nothing, however
        // large the box.
        let big = [overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0])];
        for (x, y) in [
            (f32::NAN, 0.5),
            (0.5, f32::NAN),
            (f32::INFINITY, 0.5),
            (0.5, f32::INFINITY),
            (f32::NEG_INFINITY, 0.5),
            (0.5, f32::NEG_INFINITY),
        ] {
            assert_eq!(topmost_shape_at_point(&big, x, y), None, "{x}, {y}");
            assert_eq!(shapes_at_point(&big, x, y), Vec::<usize>::new(), "{x}, {y}");
        }
        assert_eq!(topmost_shape_at_point(&[], 0.5, 0.5), None, "empty slice");
        assert_eq!(shapes_at_point(&[], 0.5, 0.5), Vec::<usize>::new());
    }

    #[test]
    fn shape_at_point_front_to_back_order_and_topmost() {
        let mut clips = vec![
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]), // 0: back, contains all below
            overlay_clip(ShapeKind::Rect, [0.75, 0.75, 0.25, 0.25]), // 1: misses (0.25, 0.25)
            overlay_clip(ShapeKind::Circle, [0.0, 0.0, 0.5, 0.5]), // 2: contains (0.25, 0.25)
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.0, 1.0]), // 3: degenerate, front of 2
            overlay_clip(ShapeKind::MeshCube, [0.125, 0.125, 0.5, 0.5]), // 4: front, contains it
        ];
        // Spatial only: even a clip far outside any plausible
        // playhead window still hit-tests (there is no time input).
        clips[4].start_sec = 999.0;
        clips[4].duration_sec = 1.0;

        // Front-to-back: descending index, misses/degenerates omitted.
        assert_eq!(shapes_at_point(&clips, 0.25, 0.25), vec![4, 2, 0]);
        assert_eq!(topmost_shape_at_point(&clips, 0.25, 0.25), Some(4));
        assert_eq!(
            shapes_at_point(&clips, 0.25, 0.25).first().copied(),
            topmost_shape_at_point(&clips, 0.25, 0.25),
            "topmost is the first of shapes_at_point"
        );
        // Only clip 1 (front-most of these) and the back clip contain it.
        assert_eq!(shapes_at_point(&clips, 0.875, 0.875), vec![1, 0]);
        assert_eq!(topmost_shape_at_point(&clips, 0.875, 0.875), Some(1));
        // Nothing contains a point past every right/bottom edge.
        assert_eq!(topmost_shape_at_point(&clips, 1.0, 0.5), None);
        assert_eq!(shapes_at_point(&clips, 2.0, 2.0), Vec::<usize>::new());
    }

    #[test]
    fn shape_at_point_kind_agnostic_and_skips_degenerate_rects() {
        // Every kind hit-tests by its box alone: the same rect in
        // every ShapeKind at a bbox-corner point (outside a circle's
        // or star's painted geometry) is a hit for all fifteen.
        let box_rect = [0.0, 0.0, 0.5, 0.5];
        let clips: Vec<ShapeOverlayClip> = SHAPE_KINDS
            .iter()
            .map(|kind| overlay_clip(*kind, box_rect))
            .collect();
        let expected: Vec<usize> = (0..SHAPE_KINDS.len()).rev().collect();
        assert_eq!(shapes_at_point(&clips, 0.0625, 0.0625), expected);
        assert_eq!(
            topmost_shape_at_point(&clips, 0.0625, 0.0625),
            Some(SHAPE_KINDS.len() - 1)
        );

        // Degenerate/non-finite rects are skipped, not fatal: the
        // one valid clip behind them still wins from the front scan.
        let mixed = [
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]), // 0: the only valid rect
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 0.0, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 0.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, -1.0, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, -1.0]),
            overlay_clip(ShapeKind::Rect, [f32::NAN, 0.0, 1.0, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, f32::INFINITY, 1.0, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, f32::NAN, 1.0]),
            overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, f32::NEG_INFINITY]),
        ];
        assert_eq!(shapes_at_point(&mixed, 0.25, 0.25), vec![0]);
        assert_eq!(topmost_shape_at_point(&mixed, 0.25, 0.25), Some(0));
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
    fn shape_clips_at_time_boundaries_topmost_and_sanitize() {
        // `back` spans [2, 5), `front` spans [3, 6) (half-open, as in
        // `overlay_visibility_is_half_open_like_text_clips`).
        let mut back = overlay_clip(ShapeKind::Rect, [0.0, 0.0, 1.0, 1.0]);
        back.id = "back".to_string();
        let mut front = back.clone();
        front.id = "front".to_string();
        front.start_sec = 3.0;
        let clips = vec![back, front];

        let ids_at = |time_sec: f64| -> Vec<String> {
            shape_clips_at_time(&clips, time_sec)
                .iter()
                .map(|clip| clip.id.clone())
                .collect()
        };
        let owned = |ids: &[&str]| -> Vec<String> {
            ids.iter().map(|id| id.to_string()).collect()
        };

        // Start inclusive, exact end exclusive (painter semantics),
        // slice order preserved.
        assert_eq!(ids_at(1.999), owned(&[]), "before start");
        assert_eq!(ids_at(2.0), owned(&["back"]), "visible at start");
        assert_eq!(ids_at(2.5), owned(&["back"]));
        assert_eq!(ids_at(3.0), owned(&["back", "front"]), "overlap, in order");
        assert_eq!(ids_at(5.0), owned(&["front"]), "back gone at exact end");
        assert_eq!(ids_at(4.999), owned(&["back", "front"]));
        assert_eq!(ids_at(6.0), owned(&[]), "front gone at exact end");

        // Same span test as `visible_shape_clips`.
        let via_visible: Vec<String> = visible_shape_clips(&clips, 3.0)
            .iter()
            .map(|clip| clip.id.clone())
            .collect();
        assert_eq!(ids_at(3.0), via_visible);

        // Topmost = last visible in vec order (front of the z-order);
        // a not-yet-visible later clip is skipped.
        assert_eq!(topmost_shape_at_time(&clips, 2.5).map(|c| c.id.as_str()), Some("back"));
        assert_eq!(
            topmost_shape_at_time(&clips, 3.0).map(|c| c.id.as_str()),
            Some("front"),
            "last in vec order wins on overlap"
        );
        assert_eq!(topmost_shape_at_time(&clips, 5.0).map(|c| c.id.as_str()), Some("front"));
        assert_eq!(topmost_shape_at_time(&clips, 6.0), None);
        assert_eq!(topmost_shape_at_time(&clips, 1.999), None);

        // Empty input and non-finite times sanitize to empty / None.
        let empty: &[ShapeOverlayClip] = &[];
        assert!(shape_clips_at_time(empty, 2.0).is_empty());
        assert_eq!(topmost_shape_at_time(empty, 2.0), None);
        for bad_time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(shape_clips_at_time(&clips, bad_time).is_empty(), "{bad_time}");
            assert_eq!(topmost_shape_at_time(&clips, bad_time), None, "{bad_time}");
        }
    }

    #[test]
    fn shape_count_and_bounds_at_time_overlap_windows() {
        // `back` spans [2, 5) with box [0.5, 0.0]..[0.75, 0.5];
        // `front` spans [3, 6) with box [0.0, 0.75]..[0.25, 1.0];
        // `degenerate` spans [4, 5) but has a zero-width rect far
        // away; `future` spans [10, 11) outside the unit square.
        let mut back = overlay_clip(ShapeKind::Rect, [0.5, 0.0, 0.25, 0.5]);
        back.id = "back".to_string();
        let mut front = overlay_clip(ShapeKind::Rect, [0.0, 0.75, 0.25, 0.25]);
        front.id = "front".to_string();
        front.start_sec = 3.0;
        let mut degenerate = overlay_clip(ShapeKind::Rect, [2.0, 2.0, 0.0, 0.5]);
        degenerate.id = "degenerate".to_string();
        degenerate.start_sec = 4.0;
        degenerate.duration_sec = 1.0;
        let mut future = overlay_clip(ShapeKind::Rect, [-1.0, -1.0, 0.5, 0.5]);
        future.id = "future".to_string();
        future.start_sec = 10.0;
        future.duration_sec = 1.0;
        let clips = vec![back, front, degenerate, future];

        // (time, count, bounds): start inclusive, exact end
        // exclusive. In the [3, 5) overlap the bounds are the union
        // of `back` and `front` alone (extremes from both clips);
        // in [4, 5) `degenerate` raises the count but is skipped by
        // the bounds union, so it cannot widen them to x/y = 2.
        let cases: [(f64, usize, Option<[f32; 4]>); 7] = [
            (1.999, 0, None),
            (2.0, 1, Some([0.5, 0.0, 0.75, 0.5])),
            (3.0, 2, Some([0.0, 0.0, 0.75, 1.0])),
            (4.0, 3, Some([0.0, 0.0, 0.75, 1.0])),
            (4.999, 3, Some([0.0, 0.0, 0.75, 1.0])),
            (5.0, 1, Some([0.0, 0.75, 0.25, 1.0])),
            (6.0, 0, None),
        ];
        for (time_sec, expected_count, expected_bounds) in cases {
            assert_eq!(
                shape_count_at_time(&clips, time_sec),
                expected_count,
                "count at {time_sec}"
            );
            assert_eq!(
                shape_count_at_time(&clips, time_sec),
                shape_clips_at_time(&clips, time_sec).len(),
                "count is the visible length at {time_sec}"
            );
            assert_eq!(
                shape_clips_bounds_at_time(&clips, time_sec),
                expected_bounds,
                "bounds at {time_sec}"
            );
        }

        // Empty slice and non-finite times: nothing visible.
        let empty: &[ShapeOverlayClip] = &[];
        assert_eq!(shape_count_at_time(empty, 2.0), 0, "empty slice");
        assert_eq!(shape_clips_bounds_at_time(empty, 2.0), None, "empty slice");
        for bad_time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(shape_count_at_time(&clips, bad_time), 0, "{bad_time}");
            assert_eq!(
                shape_clips_bounds_at_time(&clips, bad_time),
                None,
                "{bad_time}"
            );
        }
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

    // --- persistence bridge (overlay <-> model::ShapeClip) -----------------

    #[test]
    fn overlay_model_bridge_round_trips_every_kind() {
        for kind in SHAPE_KINDS {
            let overlay = ShapeOverlayClip::new(
                "shape-1",
                2.0,
                3.0,
                kind,
                [0.25, 0.25, 0.5, 0.5],
                [59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0, 1.0],
                [29.0 / 255.0, 78.0 / 255.0, 216.0 / 255.0, 1.0],
                2.0,
            );
            let model = overlay_clip_to_model(&overlay, "track-gfx");
            assert_eq!(model.id, "shape-1", "{kind:?}");
            assert_eq!(model.track_id, "track-gfx", "{kind:?}");
            assert_eq!(model.clip_type, "shape", "{kind:?}");
            assert_eq!(model.shape_type, kind.as_str(), "{kind:?}");
            assert_eq!(model.start_time, 2.0, "{kind:?}");
            assert_eq!(model.duration, 3.0, "{kind:?}");
            assert_eq!(
                model.style["fill"]["color"],
                serde_json::json!("#3b82f6"),
                "{kind:?}"
            );
            assert_eq!(
                model.style["stroke"]["color"],
                serde_json::json!("#1d4ed8"),
                "{kind:?}"
            );
            assert_eq!(model.style["stroke"]["width"].as_f64(), Some(2.0), "{kind:?}");
            // Bridge transform semantics: centre + size + anchor.
            assert_eq!(model.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 }, "{kind:?}");
            assert_eq!(model.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 }, "{kind:?}");
            assert_eq!(model.transform.anchor, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 }, "{kind:?}");
            assert_eq!(model.extent, None, "{kind:?}");

            // Delegated creation defaults survive the bridge write.
            match kind {
                ShapeKind::Polygon => {
                    assert_eq!(model.closed, Some(true), "{kind:?}");
                    assert_eq!(
                        model.points.as_ref().expect("polygon points").as_array().expect("points array").len(),
                        6,
                        "{kind:?}"
                    );
                }
                ShapeKind::Path => {
                    assert_eq!(
                        model.points.as_ref().expect("path points").as_array().expect("points array").len(),
                        2,
                        "{kind:?}"
                    );
                }
                _ if kind.is_mesh() => {
                    assert_eq!(
                        model.transform.rotate_3d,
                        Some(model::Point3 { extra: std::collections::BTreeMap::new(), x: -18.0, y: 28.0, z: 0.0 }),
                        "{kind:?}"
                    );
                }
                _ => {}
            }

            // Full round-trip: model -> overlay is the overlay again.
            // (Byte-quantised colours and binary-fraction rect are
            // exact by construction.)
            assert_eq!(model_to_overlay_clip(&model), overlay, "{kind:?}");
            assert_eq!(model_to_overlay_clip_strict(&model), Some(overlay.clone()), "{kind:?}");
            // Method forms agree with the free functions.
            assert_eq!(ShapeOverlayClip::from_model(&model), overlay, "{kind:?}");
            assert_eq!(overlay.to_model("track-gfx"), model, "{kind:?}");
        }
    }

    #[test]
    fn overlay_model_bridge_preserves_custom_rect_alpha_and_width() {
        let overlay = ShapeOverlayClip::new(
            "custom",
            1.0,
            4.0,
            ShapeKind::Star,
            [0.125, 0.375, 0.25, 0.5],
            [1.0, 0.0, 0.0, 0.5],
            [0.0, 1.0, 0.0, 0.25],
            3.5,
        );
        let model = overlay_clip_to_model(&overlay, "track-gfx");
        // Centre (0.125 + 0.25/2, 0.375 + 0.5/2), size (0.25, 0.5).
        assert_eq!(model.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.25, y: 0.625 });
        assert_eq!(model.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 0.25, y: 0.5 });
        assert_eq!(model.style["fill"]["color"], serde_json::json!("#ff0000"));
        assert_eq!(model.style["fill"]["opacity"].as_f64(), Some(0.5));
        assert_eq!(model.style["stroke"]["color"], serde_json::json!("#00ff00"));
        assert_eq!(model.style["stroke"]["opacity"].as_f64(), Some(0.25));
        assert_eq!(model.style["stroke"]["width"].as_f64(), Some(3.5));
        assert_eq!(model_to_overlay_clip(&model), overlay);

        // A finite negative origin is stored as-is (paint clamps it).
        let mut offscreen = overlay.clone();
        offscreen.rect_frac = [-0.25, 0.75, 0.5, 0.5];
        let model = overlay_clip_to_model(&offscreen, "track-gfx");
        assert_eq!(model.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.0, y: 1.0 });
        assert_eq!(model_to_overlay_clip(&model).rect_frac, offscreen.rect_frac);
    }

    #[test]
    fn model_to_overlay_unknown_kind_falls_back_to_rect() {
        // The model kind is an open String union: spellings the
        // closed ShapeKind list rejects (from_wire_str -> None)
        // preview as Rect (T723 app convention), never dropped.
        for wire in ["rect", "speech-bubble", "Rectangle", ""] {
            let mut model = make_shape_clip(ShapeKind::Circle, 1.0).to_model("u1", "track-gfx");
            model.shape_type = wire.to_string();
            let overlay = model_to_overlay_clip(&model);
            assert_eq!(overlay.kind, ShapeKind::Rect, "{wire:?}");
            assert_eq!(overlay.id, "u1", "{wire:?}");
            assert_eq!(overlay.start_sec, 1.0, "{wire:?}");
            // Strict form refuses to coerce the unknown kind.
            assert_eq!(model_to_overlay_clip_strict(&model), None, "{wire:?}");
        }
    }

    #[test]
    fn model_to_overlay_sanitizes_on_import() {
        let mut model = make_shape_clip(ShapeKind::Triangle, 0.0).to_model("bad", "track-gfx");
        model.start_time = -2.0;
        model.duration = f64::NAN;
        model.transform.position = model::Point { extra: std::collections::BTreeMap::new(), x: f64::NAN, y: f64::INFINITY };
        model.transform.scale = model::Point { extra: std::collections::BTreeMap::new(), x: 0.0, y: -1.0 };
        model.transform.anchor = model::Point { extra: std::collections::BTreeMap::new(), x: f64::NAN, y: f64::INFINITY };
        model.style = serde_json::json!({
            "fill": {"type": "gradient", "color": "#gggggg"},
            "stroke": {"color": "not-a-color", "width": 0},
        });
        let overlay = model_to_overlay_clip(&model);
        assert_eq!(overlay.start_sec, 0.0);
        assert_eq!(overlay.duration_sec, DEFAULT_DURATION_SEC);
        // Fallbacks: centre (0.5, 0.5), size (0.5, 0.5), anchor (0.5, 0.5).
        assert_eq!(overlay.rect_frac, [0.25, 0.25, 0.5, 0.5]);
        // Unparseable/gradient colours and width 0 keep overlay defaults.
        assert_eq!(overlay.fill_rgba, default_overlay_fill_rgba());
        assert_eq!(overlay.stroke_rgba, default_overlay_stroke_rgba());
        assert_eq!(overlay.stroke_width_px, DEFAULT_STROKE_WIDTH as f32);
        assert_eq!(overlay.kind, ShapeKind::Triangle);
    }

    #[test]
    fn model_to_overlay_reads_style_hex_opacity_width_and_anchor() {
        let mut model = make_shape_clip(ShapeKind::Star, 0.0).to_model("s", "track-gfx");
        model.style = serde_json::json!({
            "fill": {"type": "solid", "color": "#ff8000", "opacity": 0.5},
            "stroke": {"color": "00ff00", "width": 4, "opacity": 0.25},
        });
        model.transform.position = model::Point { extra: std::collections::BTreeMap::new(), x: 0.25, y: 0.75 };
        model.transform.scale = model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.25 };
        model.transform.anchor = model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 };
        let overlay = model_to_overlay_clip(&model);
        assert_eq!(overlay.rect_frac, [0.0, 0.625, 0.5, 0.25]);
        assert_eq!(overlay.fill_rgba, [1.0, 128.0 / 255.0, 0.0, 0.5]);
        assert_eq!(overlay.stroke_rgba, [0.0, 1.0, 0.0, 0.25]);
        assert_eq!(overlay.stroke_width_px, 4.0);

        // Non-centred anchor: the box origin is position - anchor * size.
        model.transform.anchor = model::Point { extra: std::collections::BTreeMap::new(), x: 0.0, y: 0.0 };
        assert_eq!(model_to_overlay_clip(&model).rect_frac, [0.25, 0.75, 0.5, 0.25]);
    }

    #[test]
    fn parse_hex_color_rejects_six_byte_non_ascii_without_panicking() {
        // T854/T818: `len()` is a byte count, so these are all
        // exactly 6 bytes after the `#` strip and passed the old
        // len-only guard — for all but `"ééé"` the char boundaries
        // do not fall at 2/4, so slicing `[0..2]` / `[2..4]` /
        // `[4..6]` panicked before the `is_ascii` guard (`"ééé"`
        // is boundary-aligned and merely failed the radix parse).
        // Reachable from a project file via
        // `style.fill.color` / `style.stroke.color`.
        for bad in ["€€", "😀ab", "a€bc", "1€ab", "#€€", "ééé"] {
            assert_eq!(bad.trim_start_matches('#').len(), 6, "{bad:?} is 6 bytes");
            assert_eq!(parse_hex_color(bad), None, "{bad:?}");
        }
        // Mixed string with a byte length other than 6 (8 bytes
        // here): already caught by the len guard.
        assert_eq!(parse_hex_color("12€456"), None);
        // Valid six-digit colours are unchanged.
        assert_eq!(
            parse_hex_color("#3b82f6"),
            Some([59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0, 1.0])
        );
        assert_eq!(
            parse_hex_color("ff8000"),
            Some([1.0, 128.0 / 255.0, 0.0, 1.0])
        );
        // Caller path: project-file style colours fall back to
        // the overlay defaults instead of panicking on import.
        let mut model = make_shape_clip(ShapeKind::Rect, 0.0).to_model("bad-hex", "track-gfx");
        model.style = serde_json::json!({
            "fill": {"type": "solid", "color": "€€"},
            "stroke": {"color": "😀ab", "width": 4},
        });
        let overlay = model_to_overlay_clip(&model);
        assert_eq!(overlay.fill_rgba, default_overlay_fill_rgba());
        assert_eq!(overlay.stroke_rgba, default_overlay_stroke_rgba());
    }

    #[test]
    fn overlay_to_model_sanitizes_times_rect_width_and_color_channels() {
        let mut raw = ShapeOverlayClip::new(
            "raw",
            f64::NAN,
            -1.0,
            ShapeKind::Line,
            [f32::NAN, 0.875, -2.0, 0.25],
            [2.0, -1.0, 0.5, f32::NAN],
            [0.0, 0.0, 0.0, 1.0],
            f32::NAN,
        );
        raw.start_sec = f64::INFINITY;
        let model = overlay_clip_to_model(&raw, "track-gfx");
        assert_eq!(model.start_time, 0.0);
        assert_eq!(model.duration, DEFAULT_DURATION_SEC);
        // Rect sanitized: x -> default 0.25, w -> default 0.5; centre
        // (0.25 + 0.5/2, 0.875 + 0.25/2), size (0.5, 0.25).
        assert_eq!(model.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 1.0 });
        assert_eq!(model.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.25 });
        // Channels clamped (2 -> ff, -1 -> 00, 0.5 -> 80); NaN alpha opaque.
        assert_eq!(model.style["fill"]["color"], serde_json::json!("#ff0080"));
        assert_eq!(model.style["fill"]["opacity"].as_f64(), Some(1.0));
        assert_eq!(model.style["stroke"]["width"].as_f64(), Some(DEFAULT_STROKE_WIDTH));
        // Pure: the input was not mutated.
        assert!(raw.start_sec.is_infinite());
    }

    #[test]
    fn overlay_clips_from_model_preserves_order_and_fallback() {
        let mut unknown = make_shape_clip(ShapeKind::Circle, 0.0).to_model("b", "track-gfx");
        unknown.shape_type = "future-kind".to_string();
        let models = vec![
            make_shape_clip(ShapeKind::Star, 1.0).to_model("a", "track-gfx"),
            unknown,
            make_shape_clip(ShapeKind::MeshTorus, 2.0).to_model("c", "track-gfx"),
        ];
        let overlays = overlay_clips_from_model(&models);
        assert_eq!(overlays.len(), 3);
        assert_eq!(overlays[0].id, "a");
        assert_eq!(overlays[0].kind, ShapeKind::Star);
        assert_eq!(overlays[1].id, "b");
        assert_eq!(overlays[1].kind, ShapeKind::Rect);
        assert_eq!(overlays[2].id, "c");
        assert_eq!(overlays[2].kind, ShapeKind::MeshTorus);
        assert!(overlay_clips_from_model(&[]).is_empty());
    }

    #[test]
    fn overlay_clip_serde_round_trips_and_rejects_unknown_kind() {
        // ShapeOverlayClip already derives serde with a default for
        // every field (T723) — the bridge adds no JSON seam of its
        // own because Project.shape_clips persists the model type.
        let clip = ShapeOverlayClip::new(
            "serde",
            1.5,
            2.5,
            ShapeKind::MeshCone,
            [0.125, 0.25, 0.5, 0.375],
            [1.0, 0.5, 0.25, 0.75],
            [0.0, 0.25, 1.0, 1.0],
            3.25,
        );
        let json = serde_json::to_string(&clip).unwrap();
        assert!(json.contains("\"kind\":\"mesh-cone\""), "{json}");
        let back: ShapeOverlayClip = serde_json::from_str(&json).unwrap();
        assert_eq!(back, clip);
        // Serde stays strict (unlike the model import fallback): an
        // unknown wire kind fails the whole value, per the derived
        // ShapeKind enum — no silent Rect coercion at this layer.
        assert!(serde_json::from_str::<ShapeOverlayClip>(r#"{"kind":"rect"}"#).is_err());
    }

    // --- overlay-clip state ops ----------------------------------------------

    fn clip_with_id(id: &str) -> ShapeOverlayClip {
        let clip = ShapeOverlayClip {
            id: id.to_string(),
            ..Default::default()
        };
        clip
    }

    #[test]
    fn next_shape_id_is_max_suffix_plus_one() {
        assert_eq!(next_shape_id(&[]), "shape-1");
        assert_eq!(next_shape_id(&[clip_with_id("shape-1")]), "shape-2");
        // Max+1, not smallest-unused: a gap at shape-2 is not filled.
        let clips = vec![clip_with_id("shape-1"), clip_with_id("shape-9")];
        assert_eq!(next_shape_id(&clips), "shape-10");
        // Non-matching ids are ignored.
        let foreign = vec![
            clip_with_id("custom"),
            clip_with_id("shape-abc"),
            clip_with_id("other-99"),
            clip_with_id("shape-"),
            clip_with_id(""),
        ];
        assert_eq!(next_shape_id(&foreign), "shape-1");
        assert_eq!(next_shape_id(&[clip_with_id("shape-0")]), "shape-1");
    }

    #[test]
    fn add_shape_clip_appends_defaults_and_returns_index() {
        let mut clips = vec![clip_with_id("shape-9")];
        let index =
            add_shape_clip(&mut clips, ShapeKind::Star, 2.5, 3.0).expect("add returns index");
        assert_eq!(index, 1);
        assert_eq!(clips.len(), 2);
        let clip = &clips[index];
        assert_eq!(clip.id, "shape-10");
        assert_eq!(clip.kind, ShapeKind::Star);
        assert_eq!(clip.start_sec, 2.5);
        assert_eq!(clip.duration_sec, 3.0);
        // Defaults from ShapeOverlayClip::default(), via ::new.
        let defaults = ShapeOverlayClip::default();
        assert_eq!(clip.rect_frac, defaults.rect_frac);
        assert_eq!(clip.rect_frac, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(clip.fill_rgba, defaults.fill_rgba);
        assert_eq!(clip.stroke_rgba, defaults.stroke_rgba);
        assert_eq!(clip.stroke_width_px, defaults.stroke_width_px);
        // Sequencing from empty.
        let mut fresh: Vec<ShapeOverlayClip> = Vec::new();
        assert_eq!(
            add_shape_clip(&mut fresh, ShapeKind::Rect, 0.0, 1.0),
            Some(0)
        );
        assert_eq!(fresh[0].id, "shape-1");
        assert_eq!(
            add_shape_clip(&mut fresh, ShapeKind::Circle, 0.0, 1.0),
            Some(1)
        );
        assert_eq!(fresh[1].id, "shape-2");
    }

    #[test]
    fn add_shape_clip_sanitizes_nan_times_via_new() {
        let mut clips = Vec::new();
        let index = add_shape_clip(&mut clips, ShapeKind::Circle, f64::NAN, f64::NAN)
            .expect("add returns index");
        assert_eq!(clips[index].start_sec, 0.0);
        assert_eq!(clips[index].duration_sec, DEFAULT_DURATION_SEC);
        // Negative start / non-positive duration sanitize the same way.
        let index =
            add_shape_clip(&mut clips, ShapeKind::Line, -4.0, 0.0).expect("add returns index");
        assert_eq!(clips[index].start_sec, 0.0);
        assert_eq!(clips[index].duration_sec, DEFAULT_DURATION_SEC);
    }

    #[test]
    fn duplicate_shape_clip_clones_content_with_fresh_id() {
        let original = ShapeOverlayClip::new(
            "shape-3",
            1.5,
            2.5,
            ShapeKind::Triangle,
            [0.125, 0.25, 0.5, 0.375],
            [1.0, 0.5, 0.25, 0.75],
            [0.0, 0.25, 1.0, 1.0],
            3.25,
        );
        let mut clips = vec![original.clone()];
        let index = duplicate_shape_clip(&mut clips, 0).expect("duplicate in range");
        assert_eq!(index, 1);
        assert_eq!(clips.len(), 2);
        let copy = &clips[index];
        assert_ne!(copy.id, original.id);
        assert_eq!(copy.id, "shape-4");
        // Everything but the id is the original, timing included.
        assert_eq!(copy.start_sec, original.start_sec);
        assert_eq!(copy.duration_sec, original.duration_sec);
        assert_eq!(copy.kind, original.kind);
        assert_eq!(copy.rect_frac, original.rect_frac);
        assert_eq!(copy.fill_rgba, original.fill_rgba);
        assert_eq!(copy.stroke_rgba, original.stroke_rgba);
        assert_eq!(copy.stroke_width_px, original.stroke_width_px);
        assert_eq!(clips[0], original, "source untouched");
        // Out of range: None, no mutation.
        assert_eq!(duplicate_shape_clip(&mut clips, 2), None);
        assert_eq!(duplicate_shape_clip(&mut clips, usize::MAX), None);
        assert_eq!(clips.len(), 2);
    }

    #[test]
    fn remove_shape_clip_returns_removed_and_rejects_oob() {
        let mut clips = vec![
            clip_with_id("shape-1"),
            clip_with_id("shape-2"),
            clip_with_id("shape-3"),
        ];
        let removed = remove_shape_clip(&mut clips, 1).expect("remove in range");
        assert_eq!(removed.id, "shape-2");
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].id, "shape-1");
        assert_eq!(clips[1].id, "shape-3", "later clips shift down");
        // OOB (== len, huge, and on an empty vec): None, no mutation.
        assert_eq!(remove_shape_clip(&mut clips, 2), None);
        assert_eq!(remove_shape_clip(&mut clips, usize::MAX), None);
        assert_eq!(clips.len(), 2);
        let mut empty: Vec<ShapeOverlayClip> = Vec::new();
        assert_eq!(remove_shape_clip(&mut empty, 0), None);
    }

    // --- z-order ops -----------------------------------------------------------

    fn shape_ids(clips: &[ShapeOverlayClip]) -> Vec<String> {
        clips.iter().map(|clip| clip.id.clone()).collect()
    }

    fn abcd_clips() -> Vec<ShapeOverlayClip> {
        vec![
            clip_with_id("a"),
            clip_with_id("b"),
            clip_with_id("c"),
            clip_with_id("d"),
        ]
    }

    #[test]
    fn bring_to_front_moves_clip_to_end_and_noops_when_already_front() {
        let mut clips = abcd_clips();
        assert!(bring_to_front(&mut clips, 0));
        assert_eq!(shape_ids(&clips), ["b", "c", "d", "a"]);

        let mut clips = abcd_clips();
        assert!(bring_to_front(&mut clips, 2));
        assert_eq!(shape_ids(&clips), ["a", "b", "d", "c"]);

        // Already front (last): true, unchanged.
        let mut clips = abcd_clips();
        assert!(bring_to_front(&mut clips, 3));
        assert_eq!(shape_ids(&clips), ["a", "b", "c", "d"]);
    }

    #[test]
    fn send_to_back_moves_clip_to_front_of_vec_and_noops_when_already_back() {
        let mut clips = abcd_clips();
        assert!(send_to_back(&mut clips, 2));
        assert_eq!(shape_ids(&clips), ["c", "a", "b", "d"]);

        let mut clips = abcd_clips();
        assert!(send_to_back(&mut clips, 3));
        assert_eq!(shape_ids(&clips), ["d", "a", "b", "c"]);

        // Already back (first): true, unchanged.
        let mut clips = abcd_clips();
        assert!(send_to_back(&mut clips, 0));
        assert_eq!(shape_ids(&clips), ["a", "b", "c", "d"]);
    }

    #[test]
    fn move_shape_up_swaps_toward_end_and_noops_at_front() {
        let mut clips = abcd_clips();
        assert!(move_shape_up(&mut clips, 1));
        assert_eq!(shape_ids(&clips), ["a", "c", "b", "d"]);

        let mut clips = abcd_clips();
        assert!(move_shape_up(&mut clips, 0));
        assert_eq!(shape_ids(&clips), ["b", "a", "c", "d"]);

        // Already front (last): true no-op, unchanged.
        let mut clips = abcd_clips();
        assert!(move_shape_up(&mut clips, 3));
        assert_eq!(shape_ids(&clips), ["a", "b", "c", "d"]);
    }

    #[test]
    fn move_shape_down_swaps_toward_start_and_noops_at_back() {
        let mut clips = abcd_clips();
        assert!(move_shape_down(&mut clips, 2));
        assert_eq!(shape_ids(&clips), ["a", "c", "b", "d"]);

        let mut clips = abcd_clips();
        assert!(move_shape_down(&mut clips, 3));
        assert_eq!(shape_ids(&clips), ["a", "b", "d", "c"]);

        // Already back (first): true no-op, unchanged.
        let mut clips = abcd_clips();
        assert!(move_shape_down(&mut clips, 0));
        assert_eq!(shape_ids(&clips), ["a", "b", "c", "d"]);
    }

    #[test]
    fn z_order_ops_reject_oob_without_mutating() {
        // `index == len` and huge indices: false, vec untouched, for
        // every op.
        for index in [4, usize::MAX] {
            let mut clips = abcd_clips();
            let before = clips.clone();
            assert!(!bring_to_front(&mut clips, index), "bring_to_front {index}");
            assert_eq!(clips, before);
            assert!(!send_to_back(&mut clips, index), "send_to_back {index}");
            assert_eq!(clips, before);
            assert!(!move_shape_up(&mut clips, index), "move_shape_up {index}");
            assert_eq!(clips, before);
            assert!(!move_shape_down(&mut clips, index), "move_shape_down {index}");
            assert_eq!(clips, before);
        }
    }

    #[test]
    fn z_order_ops_on_empty_are_all_oob() {
        for index in [0, usize::MAX] {
            let mut clips: Vec<ShapeOverlayClip> = Vec::new();
            assert!(!bring_to_front(&mut clips, index), "bring_to_front {index}");
            assert!(!send_to_back(&mut clips, index), "send_to_back {index}");
            assert!(!move_shape_up(&mut clips, index), "move_shape_up {index}");
            assert!(!move_shape_down(&mut clips, index), "move_shape_down {index}");
            assert!(clips.is_empty());
        }
    }

    #[test]
    fn z_order_ops_on_single_clip_are_true_noops() {
        // Index 0 is simultaneously front and back: every op is a
        // `true` no-op; index 1 is OOB (`false`, untouched).
        let mut clips = vec![clip_with_id("only")];
        let before = clips.clone();
        assert!(bring_to_front(&mut clips, 0));
        assert!(send_to_back(&mut clips, 0));
        assert!(move_shape_up(&mut clips, 0));
        assert!(move_shape_down(&mut clips, 0));
        assert_eq!(clips, before);
        assert!(!bring_to_front(&mut clips, 1));
        assert!(!send_to_back(&mut clips, 1));
        assert!(!move_shape_up(&mut clips, 1));
        assert!(!move_shape_down(&mut clips, 1));
        assert_eq!(clips, before);
    }

    // --- z-order panel mapping (T1306) ---------------------------------------

    #[test]
    fn zorder_op_labels_match_button_row() {
        assert_eq!(
            ZOrderOp::ALL.map(|op| op.label()),
            ["Bring to front", "Send to back", "Forward", "Back"]
        );
    }

    #[test]
    fn zorder_new_index_table_len_four_with_clamps() {
        use ZOrderOp::{Back, BringToFront, Forward, SendToBack};
        // (op, idx, expected) for len == 4: front = 3, back = 0, the
        // one-step ops clamp at both ends (the existing ops' `true`
        // no-op destinations).
        let cases = [
            (BringToFront, 0, Some(3)),
            (BringToFront, 1, Some(3)),
            (BringToFront, 2, Some(3)),
            (BringToFront, 3, Some(3)),
            (SendToBack, 0, Some(0)),
            (SendToBack, 1, Some(0)),
            (SendToBack, 2, Some(0)),
            (SendToBack, 3, Some(0)),
            (Forward, 0, Some(1)),
            (Forward, 1, Some(2)),
            (Forward, 2, Some(3)),
            (Forward, 3, Some(3)),
            (Back, 0, Some(0)),
            (Back, 1, Some(0)),
            (Back, 2, Some(1)),
            (Back, 3, Some(2)),
        ];
        for (op, idx, expected) in cases {
            assert_eq!(zorder_new_index(op, 4, idx), expected, "{op:?} idx {idx}");
        }
    }

    #[test]
    fn zorder_new_index_rejects_empty_and_oob_and_maps_single_clip() {
        for op in ZOrderOp::ALL {
            assert_eq!(zorder_new_index(op, 0, 0), None, "{op:?} empty");
            assert_eq!(zorder_new_index(op, 4, 4), None, "{op:?} idx == len");
            assert_eq!(zorder_new_index(op, 4, usize::MAX), None, "{op:?} huge");
            assert_eq!(zorder_new_index(op, 1, 0), Some(0), "{op:?} single clip");
            assert_eq!(zorder_new_index(op, 1, 1), None, "{op:?} single OOB");
        }
    }

    #[test]
    fn zorder_new_index_matches_actual_op_destination() {
        // Tie the pure mapping to the ops it follows: after the op
        // succeeds, the moved clip sits at `zorder_new_index(..)`.
        for op in ZOrderOp::ALL {
            for idx in 0..4 {
                let mut clips = abcd_clips();
                let moved_id = clips[idx].id.clone();
                let moved = match op {
                    ZOrderOp::BringToFront => bring_to_front(&mut clips, idx),
                    ZOrderOp::SendToBack => send_to_back(&mut clips, idx),
                    ZOrderOp::Forward => move_shape_up(&mut clips, idx),
                    ZOrderOp::Back => move_shape_down(&mut clips, idx),
                };
                assert!(moved, "{op:?} idx {idx}");
                assert_eq!(clips.len(), 4, "ops reorder, never resize");
                let new_idx =
                    zorder_new_index(op, clips.len(), idx).expect("valid idx maps");
                assert_eq!(clips[new_idx].id, moved_id, "{op:?} from {idx}");
            }
        }
    }

    #[test]
    fn zorder_controls_render_without_click_leave_state_unchanged() {
        // Headless smoke (same harness as `overlay_paint_smoke`):
        // with no pointer input nothing is clicked, so a valid, a
        // missing and an out-of-range selection (the latter two
        // render the row disabled) and an empty clip list all leave
        // `clips` and the selection untouched. Click behaviour is
        // covered by the `zorder_new_index` tables above, which the
        // render row calls only on a `true` op result.
        let mut clips = abcd_clips();
        let before = clips.clone();
        let ctx = egui::Context::default();

        let mut selected = Some(1);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_zorder_controls(ui, &mut clips, &mut selected);
                let _ = render_shapes_panel_with_zorder(ui, &mut clips, &mut selected);
            });
        });
        assert_eq!(selected, Some(1));
        assert_eq!(clips, before);

        let mut selected: Option<usize> = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_zorder_controls(ui, &mut clips, &mut selected);
            });
        });
        assert_eq!(selected, None);
        assert_eq!(clips, before);

        let mut selected = Some(usize::MAX);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_zorder_controls(ui, &mut clips, &mut selected);
            });
        });
        assert_eq!(selected, Some(usize::MAX));
        assert_eq!(clips, before);

        let mut empty: Vec<ShapeOverlayClip> = Vec::new();
        let mut selected = Some(0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_zorder_controls(ui, &mut empty, &mut selected);
            });
        });
        assert!(empty.is_empty());
        assert_eq!(selected, Some(0));
    }

    // --- shape list / selection (T2359) ---------------------------------------

    #[test]
    fn shape_list_label_numbers_rows_and_names_kind() {
        let mut circle = clip_with_id("c");
        circle.kind = ShapeKind::Circle;
        assert_eq!(shape_list_label(&circle, 0), "1. Circle");
        assert_eq!(shape_list_label(&circle, 2), "3. Circle");
        let rect = clip_with_id("r");
        assert_eq!(shape_list_label(&rect, 0), "1. Rectangle");
        assert_eq!(
            shape_list_label(&ShapeOverlayClip::default(), 0),
            "1. Rectangle"
        );
    }

    #[test]
    fn empty_shape_list_guidance_names_insert_affordance() {
        // Mirrors media_pool's t2231 empty-pool guidance test: the
        // empty state names the real insert affordance.
        let guidance = empty_shape_list_guidance();
        assert!(
            guidance.contains("No shapes yet"),
            "names the empty list: {guidance}"
        );
        assert!(
            guidance.contains("click a shape above"),
            "names the catalog buttons above the list: {guidance}"
        );
        assert!(
            guidance.contains("playhead"),
            "names where the shape is inserted: {guidance}"
        );
    }

    #[test]
    fn shape_list_render_without_click_leaves_selection_unchanged() {
        // Headless smoke (same harness as
        // `zorder_controls_render_without_click_leave_state_unchanged`):
        // with no pointer input a valid, missing and out-of-range
        // selection, and an empty clip list (guidance row), all
        // leave the selection untouched. The click path is the
        // row's `*selected = Some(index)` assignment on
        // `selectable_label(...).clicked()`, as in the inspector's
        // segmented buttons; headless egui has no simulated click.
        let clips = abcd_clips();
        let ctx = egui::Context::default();

        for initial in [Some(1), None, Some(usize::MAX)] {
            let mut selected = initial;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_shape_list(ui, &clips, &mut selected);
                });
            });
            assert_eq!(selected, initial, "no click, no reselection");
        }

        let empty: Vec<ShapeOverlayClip> = Vec::new();
        let mut selected = Some(0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_list(ui, &empty, &mut selected);
            });
        });
        assert_eq!(selected, Some(0), "empty-list guidance mutates nothing");
    }

    // --- project-level helpers (T987) ----------------------------------------

    /// Minimal `Project` (no `Default` impl): only the serde-required
    /// fields; `shape_clips` starts as `None`.
    fn test_project() -> model::Project {
        serde_json::from_value(serde_json::json!({
            "id": "p1",
            "name": "Shapes Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920,
                "height": 1080,
                "frameRate": 30.0,
                "sampleRate": 48000,
                "channels": 2,
            },
            "mediaLibrary": {},
            "timeline": {},
        }))
        .expect("minimal project JSON")
    }

    /// Byte-quantised colours + binary-fraction rect, so the
    /// overlay -> model -> overlay round-trip is exact (as in
    /// `overlay_model_bridge_round_trips_every_kind`).
    fn rect_overlay(id: &str) -> ShapeOverlayClip {
        ShapeOverlayClip::new(
            id,
            2.0,
            3.0,
            ShapeKind::Rect,
            [0.25, 0.25, 0.5, 0.5],
            [59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0, 1.0],
            [29.0 / 255.0, 78.0 / 255.0, 216.0 / 255.0, 1.0],
            2.0,
        )
    }

    #[test]
    fn add_shape_to_project_appends_and_round_trips_then_remove() {
        let mut project = test_project();
        assert!(project.shape_clips.is_none());

        let overlay = rect_overlay("shape-1");
        let index = add_shape_to_project(&mut project, &overlay, "track-gfx");
        assert_eq!(index, 0);
        let mut second = overlay.clone();
        second.id = "shape-2".to_string();
        assert_eq!(
            add_shape_to_project(&mut project, &second, "track-gfx"),
            1
        );

        let clips = project.shape_clips.as_ref().expect("shape_clips created");
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[index].track_id, "track-gfx");
        assert_eq!(clips[index].shape_type, "rectangle");
        // Add round-trips through the bridge back to the overlay.
        assert_eq!(model_to_overlay_clip(&clips[index]), overlay);
        assert_eq!(model_to_overlay_clip_strict(&clips[index]), Some(overlay));

        assert!(remove_shape_from_project(&mut project, "shape-1"));
        let clips = project.shape_clips.as_ref().expect("shape_clips kept");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, "shape-2", "later clips shift down");
        assert_eq!(model_to_overlay_clip(&clips[0]), second);
    }

    #[test]
    fn remove_shape_from_project_missing_id_is_false_and_noop() {
        // `shape_clips: None` -> false, stays None.
        let mut project = test_project();
        assert!(!remove_shape_from_project(&mut project, "shape-1"));
        assert!(project.shape_clips.is_none());

        // `Some(vec![])` -> false.
        project.shape_clips = Some(Vec::new());
        assert!(!remove_shape_from_project(&mut project, "shape-1"));
        assert!(project
            .shape_clips
            .as_ref()
            .expect("still Some")
            .is_empty());

        // Populated but wrong id -> false, clip untouched.
        let overlay = rect_overlay("shape-1");
        add_shape_to_project(&mut project, &overlay, "track-gfx");
        assert!(!remove_shape_from_project(&mut project, "shape-99"));
        assert!(!remove_shape_from_project(&mut project, ""));
        let clips = project.shape_clips.as_ref().expect("shape_clips present");
        assert_eq!(clips.len(), 1);
        assert_eq!(model_to_overlay_clip(&clips[0]), overlay);
    }

    #[test]
    fn sync_shape_clips_from_overlays_replaces_all_shape_clips() {
        let mut project = test_project();
        let first = rect_overlay("shape-1");
        let mut second = rect_overlay("shape-2");
        second.start_sec = 4.0;

        // From `None`: the vec is created, in slice order, on the
        // app-chosen track.
        sync_shape_clips_from_overlays(
            &mut project,
            &[first.clone(), second.clone()],
            "track-gfx",
        );
        let clips = project.shape_clips.as_ref().expect("shape_clips synced");
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].id, "shape-1");
        assert_eq!(clips[1].id, "shape-2");
        assert!(clips.iter().all(|clip| clip.track_id == "track-gfx"));
        assert_eq!(model_to_overlay_clip(&clips[0]), first);
        assert_eq!(model_to_overlay_clip(&clips[1]), second);

        // Replace-all: clips absent from the new slice are gone,
        // and the new track id is stamped on what remains.
        let replacement = rect_overlay("shape-9");
        sync_shape_clips_from_overlays(
            &mut project,
            &[replacement.clone()],
            "track-other",
        );
        let clips = project.shape_clips.as_ref().expect("shape_clips synced");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, "shape-9");
        assert_eq!(clips[0].track_id, "track-other");
        assert_eq!(model_to_overlay_clip(&clips[0]), replacement);

        // Empty slice clears to `Some(vec![])`, not `None`.
        sync_shape_clips_from_overlays(&mut project, &[], "track-gfx");
        let clips = project.shape_clips.as_ref().expect("shape_clips still Some");
        assert!(clips.is_empty());
    }

    // --- snapshot / apply (add-only upsert write-back) -----------------------

    #[test]
    fn legacy_unit_scale_imports_as_full_frame() {
        // Pins the documented legacy semantics of
        // `model_to_overlay_clip` (see its docs): a clip written by
        // `ShapeClipView::to_model` before this bridge existed
        // carries the default transform position (0.5, 0.5),
        // scale (1, 1), anchor (0.5, 0.5) and `extent = None`.
        // Under the bridge mapping `scale` is the box *size*, so
        // it imports as the full-frame rect [0, 0, 1, 1] — this is
        // intentional, not a bug to "fix" to half-size here. (The
        // centred half-size rect is only the fallback for an
        // *invalid* scale, covered by
        // `model_to_overlay_sanitizes_on_import`.) Only clips
        // written through this bridge round-trip their rect.
        for kind in [ShapeKind::Rect, ShapeKind::Circle, ShapeKind::Star, ShapeKind::MeshCube] {
            let legacy = make_shape_clip(kind, 1.0).to_model("legacy-1", "track-gfx");
            assert_eq!(legacy.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 }, "{kind:?}");
            assert_eq!(legacy.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 }, "{kind:?}");
            assert_eq!(legacy.transform.anchor, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 }, "{kind:?}");
            assert_eq!(legacy.extent, None, "{kind:?}");

            let overlays = overlay_clips_from_model(std::slice::from_ref(&legacy));
            assert_eq!(overlays.len(), 1, "{kind:?}");
            assert_eq!(overlays[0].id, "legacy-1", "{kind:?}");
            assert_eq!(overlays[0].kind, kind, "{kind:?}");
            assert_eq!(overlays[0].rect_frac, [0.0, 0.0, 1.0, 1.0], "{kind:?}");

            // The project-level snapshot path agrees.
            let mut project = test_project();
            project.shape_clips = Some(vec![legacy]);
            let snapshot = shapes_snapshot_from_project(&project);
            assert_eq!(snapshot.len(), 1, "{kind:?}");
            assert_eq!(snapshot[0].rect_frac, [0.0, 0.0, 1.0, 1.0], "{kind:?}");
        }
    }

    #[test]
    fn shapes_snapshot_from_project_none_empty_and_order() {
        let mut project = test_project();
        assert!(project.shape_clips.is_none());
        assert!(shapes_snapshot_from_project(&project).is_empty(), "None -> empty");

        project.shape_clips = Some(Vec::new());
        assert!(shapes_snapshot_from_project(&project).is_empty(), "Some([]) -> empty");

        let first = rect_overlay("shape-1");
        let mut second = rect_overlay("shape-2");
        second.kind = ShapeKind::Circle;
        second.start_sec = 4.0;
        add_shape_to_project(&mut project, &first, "track-gfx");
        add_shape_to_project(&mut project, &second, "track-gfx");

        let snapshot = shapes_snapshot_from_project(&project);
        assert_eq!(snapshot, vec![first, second], "vec order preserved");
    }

    #[test]
    fn apply_shapes_roundtrip_preserves_sentinel_extra_and_updates_in_place() {
        let mut project = test_project();
        add_shape_to_project(&mut project, &rect_overlay("shape-1"), "track-old");

        // Model-only sentinel fields the overlay cannot represent.
        {
            let clip = &mut project.shape_clips.as_mut().expect("shape_clips")[0];
            clip.extra
                .insert("sentinel".to_string(), serde_json::json!("keep-me"));
            clip.transform
                .extra
                .insert("transform-sentinel".to_string(), serde_json::json!(42));
            clip.metadata = Some(serde_json::json!({"sentinel": true}));
            clip.blend_mode = Some("multiply".to_string());
            clip.emphasis_animation = Some(serde_json::json!("sentinel-emphasis"));
            clip.extent = Some(model::Extent { extra: std::collections::BTreeMap::new(), width: 640.0, height: 360.0 });
            clip.points = Some(serde_json::json!([{"x": 0.0, "y": 0.0}]));
            clip.transform.rotation = 0.7;
            clip.transform.opacity = 0.5;
        }

        // model -> snapshot -> apply -> model: no duplicate, the
        // sentinel (and the other model-only fields) survive, and
        // the caller's track id is stamped.
        let snapshot = shapes_snapshot_from_project(&project);
        assert_eq!(snapshot, vec![rect_overlay("shape-1")]);
        assert_eq!(apply_shapes_to_project(&mut project, &snapshot, "track-gfx"), 1);
        let clips = project.shape_clips.as_ref().expect("shape_clips kept");
        assert_eq!(clips.len(), 1, "matched id updates in place, no duplicate");
        assert_eq!(clips[0].extra["sentinel"], serde_json::json!("keep-me"));
        assert_eq!(
            clips[0].transform.extra["transform-sentinel"],
            serde_json::json!(42)
        );
        assert_eq!(clips[0].metadata, Some(serde_json::json!({"sentinel": true})));
        assert_eq!(clips[0].blend_mode.as_deref(), Some("multiply"));
        assert_eq!(
            clips[0].emphasis_animation,
            Some(serde_json::json!("sentinel-emphasis"))
        );
        assert_eq!(
            clips[0].extent,
            Some(model::Extent { extra: std::collections::BTreeMap::new(), width: 640.0, height: 360.0 })
        );
        assert_eq!(clips[0].points, Some(serde_json::json!([{"x": 0.0, "y": 0.0}])));
        assert_eq!(clips[0].transform.rotation, 0.7);
        assert_eq!(clips[0].transform.opacity, 0.5);
        assert_eq!(clips[0].track_id, "track-gfx");
        assert_eq!(model_to_overlay_clip(&clips[0]), rect_overlay("shape-1"));

        // An edited overlay updates the representable fields of the
        // same clip — still without losing the sentinel.
        let mut edited = snapshot.into_iter().next().expect("one snapshot clip");
        edited.start_sec = 9.0;
        edited.rect_frac = [0.125, 0.375, 0.25, 0.5];
        assert_eq!(
            apply_shapes_to_project(&mut project, &[edited.clone()], "track-gfx"),
            1
        );
        let clips = project.shape_clips.as_ref().expect("shape_clips kept");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].extra["sentinel"], serde_json::json!("keep-me"));
        assert_eq!(clips[0].start_time, 9.0);
        assert_eq!(clips[0].transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.25, y: 0.625 });
        assert_eq!(clips[0].transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 0.25, y: 0.5 });
        assert_eq!(model_to_overlay_clip(&clips[0]), edited);
    }

    #[test]
    fn apply_shapes_appends_new_and_preserves_unmatched_clips() {
        let mut project = test_project();
        // From `None`: creates the vec, appended clip stamped.
        assert_eq!(
            apply_shapes_to_project(&mut project, &[rect_overlay("shape-1")], "track-gfx"),
            1
        );
        let clips = project.shape_clips.as_ref().expect("shape_clips created");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].track_id, "track-gfx");
        assert!(clips[0].extra.is_empty(), "new clip: regenerated defaults");

        // An unmatched model clip (unknown future kind + sentinel):
        // apply must leave it verbatim — no deletion, unlike
        // `sync_shape_clips_from_overlays` replace-all.
        let mut unknown =
            make_shape_clip(ShapeKind::Circle, 0.0).to_model("future-1", "track-orig");
        unknown.shape_type = "future-kind".to_string();
        unknown
            .extra
            .insert("sentinel".to_string(), serde_json::json!("keep-me"));
        project
            .shape_clips
            .as_mut()
            .expect("shape_clips present")
            .push(unknown.clone());

        let written = apply_shapes_to_project(
            &mut project,
            &[rect_overlay("shape-1"), rect_overlay("shape-2"), rect_overlay("shape-3")],
            "track-gfx",
        );
        assert_eq!(written, 3, "1 matched update + 2 appends");
        let clips = project.shape_clips.as_ref().expect("shape_clips present");
        let ids: Vec<&str> = clips.iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(ids, ["shape-1", "future-1", "shape-2", "shape-3"]);
        assert_eq!(clips[1], unknown, "unmatched clip untouched verbatim");
        assert!(
            clips[2].extra.is_empty() && clips[3].extra.is_empty(),
            "appended clips: regenerated defaults, no sentinel invented"
        );
        assert_eq!(clips[2].track_id, "track-gfx");
        assert_eq!(clips[3].shape_type, "rectangle");
    }

    #[test]
    fn apply_shapes_empty_is_noop_and_never_clears() {
        // `None` stays `None` (no `Some(vec![])` initialisation).
        let mut project = test_project();
        assert_eq!(apply_shapes_to_project(&mut project, &[], "track-gfx"), 0);
        assert!(project.shape_clips.is_none());

        // Populated: returns 0 and changes nothing — deletions are
        // the caller's job (`remove_shape_from_project`), unlike
        // `sync_shape_clips_from_overlays(&[])` which clears.
        add_shape_to_project(&mut project, &rect_overlay("shape-1"), "track-gfx");
        let before = project.shape_clips.clone();
        assert_eq!(apply_shapes_to_project(&mut project, &[], "track-gfx"), 0);
        assert_eq!(project.shape_clips, before);
    }

    // --- SVG path import (T1669) ---------------------------------------------

    #[test]
    fn svg_path_absolute_moveto_lineto_hv_close_golden() {
        use ShapePointCommand::*;
        assert_eq!(
            parse_svg_path("M10 10 L20 10 H30 V40 Z").unwrap(),
            vec![
                MoveTo(10.0, 10.0),
                LineTo(20.0, 10.0),
                LineTo(30.0, 10.0),
                LineTo(30.0, 40.0),
                Close,
            ]
        );
        // H/V groups repeat implicitly like every other command.
        assert_eq!(
            parse_svg_path("M0 0H10 20V30 40").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                LineTo(10.0, 0.0),
                LineTo(20.0, 0.0),
                LineTo(20.0, 30.0),
                LineTo(20.0, 40.0),
            ]
        );
        // A new subpath after Z starts cleanly at its moveto.
        assert_eq!(
            parse_svg_path("M0 0L1 0L1 1ZM5 5L6 6").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                LineTo(1.0, 0.0),
                LineTo(1.0, 1.0),
                Close,
                MoveTo(5.0, 5.0),
                LineTo(6.0, 6.0),
            ]
        );
    }

    #[test]
    fn svg_path_relative_commands_resolve_to_absolute() {
        use ShapePointCommand::*;
        // Leading relative moveto is relative to (0, 0).
        assert_eq!(
            parse_svg_path("m10 10 l5 0 h5 v5 z").unwrap(),
            vec![
                MoveTo(10.0, 10.0),
                LineTo(15.0, 10.0),
                LineTo(20.0, 10.0),
                LineTo(20.0, 15.0),
                Close,
            ]
        );
        // Relative curves: every pair offsets from the current point.
        assert_eq!(
            parse_svg_path("m1 1c1 0 1 2 3 2q1 1 2 0t4 0").unwrap(),
            vec![
                MoveTo(1.0, 1.0),
                CurveTo(2.0, 1.0, 2.0, 3.0, 4.0, 3.0),
                QuadTo(5.0, 4.0, 6.0, 3.0),
                // T reflects the Q control (5,4) about (6,3) -> (7,2).
                QuadTo(7.0, 2.0, 10.0, 3.0),
            ]
        );
    }

    #[test]
    fn svg_path_implicit_lineto_after_moveto_and_packed_numbers() {
        use ShapePointCommand::*;
        // Groups after the first moveto pair are implicit lineto.
        assert_eq!(
            parse_svg_path("M0 0 10 0 10 10").unwrap(),
            vec![MoveTo(0.0, 0.0), LineTo(10.0, 0.0), LineTo(10.0, 10.0)]
        );
        // Relative moveto: implicit groups are relative lineto.
        assert_eq!(
            parse_svg_path("m10 10 5 0 0 5").unwrap(),
            vec![MoveTo(10.0, 10.0), LineTo(15.0, 10.0), LineTo(15.0, 15.0)]
        );
        // Signs/dots separate packed numbers; exponents included.
        assert_eq!(
            parse_svg_path("M1e1-2L.5.5").unwrap(),
            vec![MoveTo(10.0, -2.0), LineTo(0.5, 0.5)]
        );
        assert_eq!(
            parse_svg_path("M10-20L2E1+3.5").unwrap(),
            vec![MoveTo(10.0, -20.0), LineTo(20.0, 3.5)]
        );
        // Comma and/or whitespace separators, letters need none.
        assert_eq!(
            parse_svg_path("M0,0 L10,10").unwrap(),
            vec![MoveTo(0.0, 0.0), LineTo(10.0, 10.0)]
        );
        assert_eq!(
            parse_svg_path("M0 , 0 , L10 , 10Z").unwrap(),
            vec![MoveTo(0.0, 0.0), LineTo(10.0, 10.0), Close]
        );
        // Implicit repeats for L itself.
        assert_eq!(
            parse_svg_path("M0 0L10 0 10 10").unwrap(),
            vec![MoveTo(0.0, 0.0), LineTo(10.0, 0.0), LineTo(10.0, 10.0)]
        );
    }

    #[test]
    fn svg_path_curves_and_smooth_reflections() {
        use ShapePointCommand::*;
        assert_eq!(
            parse_svg_path("M0 0C10 0 10 10 20 10S30 20 40 10").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                CurveTo(10.0, 0.0, 10.0, 10.0, 20.0, 10.0),
                // S ctrl1 = reflect C's ctrl2 (10,10) about (20,10).
                CurveTo(30.0, 10.0, 30.0, 20.0, 40.0, 10.0),
            ]
        );
        // S with no preceding cubic: ctrl1 is the current point.
        assert_eq!(
            parse_svg_path("M0 0S10 10 20 0").unwrap(),
            vec![MoveTo(0.0, 0.0), CurveTo(0.0, 0.0, 10.0, 10.0, 20.0, 0.0)]
        );
        // S after Q does not reflect (previous command was not cubic).
        assert_eq!(
            parse_svg_path("M0 0Q10 10 20 0S30 0 40 0").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                QuadTo(10.0, 10.0, 20.0, 0.0),
                CurveTo(20.0, 0.0, 30.0, 0.0, 40.0, 0.0),
            ]
        );
        assert_eq!(
            parse_svg_path("M0 0Q10 10 20 0T40 0").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                QuadTo(10.0, 10.0, 20.0, 0.0),
                // T control = reflect (10,10) about (20,0).
                QuadTo(30.0, -10.0, 40.0, 0.0),
            ]
        );
        // T with no preceding quad: control is the current point.
        assert_eq!(
            parse_svg_path("M0 0T10 10").unwrap(),
            vec![MoveTo(0.0, 0.0), QuadTo(0.0, 0.0, 10.0, 10.0)]
        );
        // Relative c/s: s reflects the relative c's absolute ctrl2.
        assert_eq!(
            parse_svg_path("m0 0c10 0 10 10 20 10s10 10 20 0").unwrap(),
            vec![
                MoveTo(0.0, 0.0),
                CurveTo(10.0, 0.0, 10.0, 10.0, 20.0, 10.0),
                CurveTo(30.0, 10.0, 30.0, 20.0, 40.0, 10.0),
            ]
        );
    }

    /// Assert `command` is a CurveTo within `tol` of `expected`.
    fn assert_curve_approx(
        command: &ShapePointCommand,
        expected: [f32; 6],
        tol: f32,
    ) {
        let ShapePointCommand::CurveTo(a, b, c, d, e, f) = *command else {
            panic!("expected CurveTo, got {command:?}");
        };
        for (got, want) in [a, b, c, d, e, f].iter().zip(expected.iter()) {
            assert!(
                (got - want).abs() <= tol,
                "{command:?} vs expected {expected:?}"
            );
        }
    }

    #[test]
    fn svg_path_arc_converts_to_cubic_segments() {
        use ShapePointCommand::*;
        // Semicircle r=10 from (0,0) to (20,0), sweep=1 (bulges to
        // y=-10): two 90-degree cubics. With the spec alpha for a
        // 90-degree slice, (sqrt(7)-1)/3 * 10 ~= 5.4858.
        let commands = parse_svg_path("M0 0 A10 10 0 0 1 20 0").unwrap();
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert_eq!(commands[0], MoveTo(0.0, 0.0));
        assert_curve_approx(&commands[1], [0.0, -5.4858, 4.5142, -10.0, 10.0, -10.0], 0.01);
        assert_curve_approx(&commands[2], [15.4858, -10.0, 20.0, -5.4858, 20.0, 0.0], 0.01);

        // sweep=0 bulges the other way.
        let commands = parse_svg_path("M0 0 A10 10 0 0 0 20 0").unwrap();
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert_curve_approx(&commands[1], [0.0, 5.4858, 4.5142, 10.0, 10.0, 10.0], 0.01);

        // Quarter arc: one cubic, exact endpoint.
        let commands = parse_svg_path("M0 0 A10 10 0 0 1 10 10").unwrap();
        assert_eq!(commands.len(), 2, "{commands:?}");
        assert_curve_approx(&commands[1], [5.4858, 0.0, 10.0, 4.5142, 10.0, 10.0], 0.01);

        // Packed flags: "0110" lexes as flag 0, flag 1, x=10.
        assert_eq!(
            parse_svg_path("M0 0 A10 10 0 0110 10").unwrap(),
            parse_svg_path("M0 0 A10 10 0 0 1 10 10").unwrap()
        );

        // Too-small radii scale up to reach: same semicircle as r=10.
        let commands = parse_svg_path("M0 0 A5 5 0 0 1 20 0").unwrap();
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert_curve_approx(&commands[1], [0.0, -5.4858, 4.5142, -10.0, 10.0, -10.0], 0.01);

        // Relative arc resolves its endpoint the same way.
        assert_eq!(
            parse_svg_path("m0 0a10 10 0 0 1 20 0").unwrap(),
            parse_svg_path("M0 0 A10 10 0 0 1 20 0").unwrap()
        );

        // Rotated ellipse: still cubics ending exactly at the target.
        let commands = parse_svg_path("M0 0 A20 10 45 0 1 20 0").unwrap();
        assert!(
            commands
                .iter()
                .all(|c| matches!(c, MoveTo(..) | CurveTo(..)) && svg_command_is_finite(c)),
            "{commands:?}"
        );
        match commands.last() {
            Some(CurveTo(_, _, _, _, x, y)) => assert_eq!((*x, *y), (20.0, 0.0)),
            other => panic!("expected final CurveTo at (20, 0), got {other:?}"),
        }
    }

    #[test]
    fn svg_path_arc_degenerate_cases_follow_spec() {
        use ShapePointCommand::*;
        // Zero radius on an axis: straight line to the endpoint.
        assert_eq!(
            parse_svg_path("M0 0 A0 5 0 0 1 10 10").unwrap(),
            vec![MoveTo(0.0, 0.0), LineTo(10.0, 10.0)]
        );
        // Identical endpoints: segment omitted entirely.
        assert_eq!(
            parse_svg_path("M5 5A10 10 0 0 1 5 5L10 10").unwrap(),
            vec![MoveTo(5.0, 5.0), LineTo(10.0, 10.0)]
        );
    }

    #[test]
    fn svg_path_malformed_inputs_error_with_offsets() {
        // Empty / whitespace-only.
        for empty in ["", "  \n\t "] {
            let err = parse_svg_path(empty).unwrap_err();
            assert!(err.contains("empty") && err.contains("offset 0"), "{empty:?}: {err}");
        }
        // First command must be moveto (letter and bare numbers).
        assert!(parse_svg_path("L10 10").unwrap_err().contains("moveto"));
        assert!(parse_svg_path("10 10").unwrap_err().contains("moveto"));
        // Missing coordinate(s).
        assert!(parse_svg_path("M0").is_err());
        assert!(parse_svg_path("M0 0 L10").is_err());
        assert!(parse_svg_path("M0 0 C1 2 3").is_err());
        // Unknown command letter, with its offset.
        let err = parse_svg_path("M0 0 X10 10").unwrap_err();
        assert!(err.contains("'X'") && err.contains("offset 5"), "{err}");
        // Non-numeric junk where a number belongs.
        assert!(parse_svg_path("Ma b").unwrap_err().contains("expected number"));
        assert!(parse_svg_path("M. 0").unwrap_err().contains("offset 1"));
        // Exponent without digits: offset is the number start.
        let err = parse_svg_path("M0 0 L1e 5").unwrap_err();
        assert!(err.contains("exponent") && err.contains("offset 6"), "{err}");
        // Overflow to non-finite.
        let err = parse_svg_path("M1e999 0").unwrap_err();
        assert!(err.contains("out of range") && err.contains("offset 1"), "{err}");
        // Commas: leading, doubled, trailing.
        assert!(parse_svg_path(",M0 0").unwrap_err().contains("offset 0"));
        assert!(parse_svg_path("M0,,0").unwrap_err().contains("offset 3"));
        let err = parse_svg_path("M0 0,").unwrap_err();
        assert!(err.contains("trailing") && err.contains("offset 4"), "{err}");
        // Stray punctuation.
        let err = parse_svg_path("M0 0 @").unwrap_err();
        assert!(err.contains("unexpected") && err.contains("offset 5"), "{err}");
        // Arc flag must be a single 0/1.
        let err = parse_svg_path("M0 0 A10 10 0 2 1 10 10").unwrap_err();
        assert!(err.contains("flag") && err.contains("offset 14"), "{err}");
        // Bare numbers after Z need a new command letter.
        assert!(parse_svg_path("M0 0 Z 10 10").is_err());
    }

    #[test]
    fn svg_path_bounds_is_control_point_hull() {
        use ShapePointCommand::*;
        assert_eq!(svg_path_bounds(&[]), None);
        assert_eq!(svg_path_bounds(&[Close]), None);
        assert_eq!(
            svg_path_bounds(&[MoveTo(3.0, 4.0)]),
            Some((3.0, 4.0, 3.0, 4.0))
        );
        // Control points count: (0,20), (30,5) and (25,30) extend
        // past every endpoint, and the hull includes them.
        let commands =
            parse_svg_path("M10 10 C0 20 30 5 15 15 Q25 30 5 5").unwrap();
        assert_eq!(svg_path_bounds(&commands), Some((0.0, 5.0, 30.0, 30.0)));
        // Close contributes nothing beyond the moveto already counted.
        let commands = parse_svg_path("M2 3L8 3Z").unwrap();
        assert_eq!(svg_path_bounds(&commands), Some((2.0, 3.0, 8.0, 3.0)));
        // Hand-built non-finite points are skipped (parser rejects
        // them upstream, so this only pins the pure fn's contract).
        assert_eq!(
            svg_path_bounds(&[MoveTo(f32::NAN, 0.0), LineTo(5.0, 5.0)]),
            Some((5.0, 5.0, 5.0, 5.0))
        );
        assert_eq!(svg_path_bounds(&[MoveTo(f32::INFINITY, 0.0)]), None);
    }

    #[test]
    fn shape_overlay_from_svg_path_maps_kind_id_and_placement() {
        // Normalised (0..1) hull becomes the rect verbatim.
        let clip = shape_overlay_from_svg_path("M0 0L1 1Z", "svg-1").unwrap();
        assert_eq!(clip.id, "svg-1");
        assert_eq!(clip.kind, ShapeKind::Path);
        assert_eq!(clip.rect_frac, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);
        let defaults = ShapeOverlayClip::default();
        assert_eq!(clip.fill_rgba, defaults.fill_rgba);
        assert_eq!(clip.stroke_rgba, defaults.stroke_rgba);
        assert_eq!(clip.stroke_width_px, defaults.stroke_width_px);
        // Model bridge sees a plain "path" clip (geometry is not
        // carried by the overlay — documented lossiness).
        assert_eq!(clip.to_model("track-gfx").shape_type, "path");

        // Raw SVG user units (outside 0..1): default placement.
        let clip = shape_overlay_from_svg_path("M10 10L110 60", "svg-2").unwrap();
        assert_eq!(clip.kind, ShapeKind::Path);
        assert_eq!(clip.rect_frac, [0.25, 0.25, 0.5, 0.5]);

        // Degenerate normalised hull: zero size falls back to the
        // default size components, origin kept.
        let clip = shape_overlay_from_svg_path("M0.5 0.5L0.5 0.5", "svg-3").unwrap();
        assert_eq!(clip.rect_frac, [0.5, 0.5, 0.5, 0.5]);

        // Arcs accept and validate through the same path.
        let clip = shape_overlay_from_svg_path("M0 0A10 10 0 0 1 20 0", "svg-4").unwrap();
        assert_eq!(clip.kind, ShapeKind::Path);

        // Parser errors propagate.
        assert!(shape_overlay_from_svg_path("L1 1", "x")
            .unwrap_err()
            .contains("moveto"));
        assert!(shape_overlay_from_svg_path("", "x").is_err());
    }

    // --- builtin shape presets (T1761) ---------------------------------------

    #[test]
    fn shape_presets_cover_every_kind_once_with_unique_snake_case_ids() {
        // One preset per ShapeKind variant: the count matches the
        // kinds list (both `SHAPE_KINDS` and `ShapeKind::ALL`) and
        // the pinned core count of fifteen.
        assert_eq!(SHAPE_PRESETS.len(), SHAPE_KINDS.len());
        assert_eq!(SHAPE_PRESETS.len(), ShapeKind::ALL.len());
        assert_eq!(SHAPE_PRESETS.len(), 15);

        // Same order, every kind exactly once.
        let preset_kinds: Vec<ShapeKind> =
            SHAPE_PRESETS.iter().map(|preset| preset.kind).collect();
        assert_eq!(preset_kinds, SHAPE_KINDS.to_vec());
        let unique_kinds: std::collections::HashSet<ShapeKind> =
            preset_kinds.iter().copied().collect();
        assert_eq!(unique_kinds.len(), SHAPE_KINDS.len());

        // Ids are unique and snake_case; labels are the kind labels.
        let mut ids: Vec<&str> = Vec::new();
        for preset in SHAPE_PRESETS {
            assert!(!preset.id.is_empty(), "{preset:?}");
            assert!(
                !preset.id.chars().any(|ch| ch.is_ascii_uppercase()),
                "lowercase id: {}",
                preset.id
            );
            assert!(
                preset
                    .id
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'),
                "snake_case id: {}",
                preset.id
            );
            assert_eq!(preset.label, preset.kind.label(), "{preset:?}");
            ids.push(preset.id);
        }
        let unique_ids: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique_ids.len(), ids.len(), "preset ids unique: {ids:?}");
    }

    #[test]
    fn shape_preset_by_id_roundtrips_trimmed_and_case_insensitive() {
        for preset in SHAPE_PRESETS {
            assert_eq!(shape_preset_by_id(preset.id), Some(preset), "{}", preset.id);
            // Trim + ASCII case-insensitive.
            let shouted = format!("  {}  ", preset.id.to_uppercase());
            assert_eq!(shape_preset_by_id(&shouted), Some(preset), "{shouted:?}");
            // The kebab-case wire spelling finds mesh presets too.
            let wire = preset.kind.as_str();
            assert_eq!(shape_preset_by_id(wire), Some(preset), "{wire}");
        }
        assert_eq!(
            shape_preset_by_id("mesh-cube").map(|p| p.kind),
            Some(ShapeKind::MeshCube)
        );
        assert_eq!(
            shape_preset_by_id(" MESH_CUBE ").map(|p| p.kind),
            Some(ShapeKind::MeshCube)
        );
        assert_eq!(shape_preset_by_id("star").map(|p| p.kind), Some(ShapeKind::Star));

        // Unknown / speculative spellings are None.
        for unknown in ["", "  ", "nope", "rect", "meshcube", "cube"] {
            assert_eq!(shape_preset_by_id(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn preset_clip_uses_sane_default_placement_timing_and_style() {
        let defaults = ShapeOverlayClip::default();
        for preset in SHAPE_PRESETS {
            let id = format!("preset-test-{}", preset.id);
            let clip = preset_clip(preset, id.clone());
            assert_eq!(clip.id, id, "{preset:?}");
            assert_eq!(clip.kind, preset.kind, "{preset:?}");
            // Default timing via ShapeOverlayClip::new.
            assert_eq!(clip.start_sec, 0.0, "{preset:?}");
            assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC, "{preset:?}");
            assert!(clip.is_visible_at(0.0), "{preset:?}");
            assert!(!clip.is_visible_at(clip.duration_sec), "half-open: {preset:?}");
            // Default placement: rect_frac inside the unit picture.
            assert_eq!(clip.rect_frac, [0.25, 0.25, 0.5, 0.5], "{preset:?}");
            assert_eq!(clip.rect_frac, defaults.rect_frac, "{preset:?}");
            for component in clip.rect_frac {
                assert!(
                    (0.0..=1.0).contains(&component),
                    "rect_frac in 0..=1: {preset:?} {component}"
                );
            }
            assert!(clip.rect_frac[0] + clip.rect_frac[2] <= 1.0, "{preset:?}");
            assert!(clip.rect_frac[1] + clip.rect_frac[3] <= 1.0, "{preset:?}");
            // Default core style.
            assert_eq!(clip.fill_rgba, defaults.fill_rgba, "{preset:?}");
            assert_eq!(clip.stroke_rgba, defaults.stroke_rgba, "{preset:?}");
            assert_eq!(clip.stroke_width_px, defaults.stroke_width_px, "{preset:?}");
            assert_eq!(clip.stroke_width_px, DEFAULT_STROKE_WIDTH as f32, "{preset:?}");
            // The clip survives the persistence bridge as its kind.
            let model = clip.to_model("track-gfx");
            assert_eq!(model.id, id, "{preset:?}");
            assert_eq!(model.shape_type, preset.kind.as_str(), "{preset:?}");
        }
    }

    #[test]
    fn shape_preset_row_render_smoke_and_append_path() {
        // Headless smoke (same harness as
        // `zorder_controls_render_without_click_leave_state_unchanged`):
        // rendering the row with no pointer input appends nothing and
        // leaves existing clips untouched.
        let mut clips: Vec<ShapeOverlayClip> = Vec::new();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_preset_row(ui, &mut clips);
            });
        });
        assert!(clips.is_empty(), "no click, no append");

        let existing = preset_clip(&SHAPE_PRESETS[0], "existing-1".to_string());
        let mut clips = vec![existing.clone()];
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_shape_preset_row(ui, &mut clips);
            });
        });
        assert_eq!(clips, vec![existing], "render alone mutates nothing");

        // The clicked-button append path the row performs
        // (`clips.push(preset_clip(preset, fresh_id(..)))`): headless
        // egui has no simulated click (see the z-order smoke test),
        // so pin that exact expression here — fresh `fresh_id` ids
        // are unique and the appended clips are sane preset clips.
        let star = shape_preset_by_id("star").expect("star preset");
        let first_id = crate::project_io::fresh_id(&format!("preset-{}", star.id));
        let second_id = crate::project_io::fresh_id(&format!("preset-{}", star.id));
        assert_ne!(first_id, second_id, "fresh ids differ");
        assert!(first_id.starts_with("preset-star-"), "{first_id}");
        clips.push(preset_clip(star, first_id.clone()));
        clips.push(preset_clip(star, second_id));
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[1].kind, ShapeKind::Star);
        assert_eq!(clips[1].id, first_id);
        assert_eq!(clips[2].kind, ShapeKind::Star);
        assert_ne!(clips[1].id, clips[2].id, "each append mints a fresh id");
    }

    // --- SVG export (T1818) --------------------------------------------------

    #[test]
    fn shape_to_svg_rect_exact_string() {
        // `overlay_clip`: fill #ff0000, stroke #0000ff, width 2.
        // Box: x = 0.25*800, y = 0.25*400, w = 0.5*800, h = 0.5*400.
        let clip = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(
            shape_to_svg_element(&clip, 800.0, 400.0),
            Some(
                "<rect x=\"200\" y=\"100\" width=\"400\" height=\"200\" \
                 fill=\"#ff0000\" stroke=\"#0000ff\" stroke-width=\"2\" />"
                    .to_string()
            )
        );
    }

    #[test]
    fn shape_to_svg_ellipse_center_and_radii_math() {
        // Centre (200 + 400/2, 100 + 200/2), radii (400/2, 200/2).
        let clip = overlay_clip(ShapeKind::Ellipse, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(
            shape_to_svg_element(&clip, 800.0, 400.0),
            Some(
                "<ellipse cx=\"400\" cy=\"200\" rx=\"200\" ry=\"100\" \
                 fill=\"#ff0000\" stroke=\"#0000ff\" stroke-width=\"2\" />"
                    .to_string()
            )
        );
        // Circle: rx == ry == min(W, H)/2 over the same 800x200 box.
        let circle = overlay_clip(ShapeKind::Circle, [0.0, 0.0, 1.0, 0.5]);
        assert_eq!(
            shape_to_svg_element(&circle, 800.0, 400.0),
            Some(
                "<ellipse cx=\"400\" cy=\"100\" rx=\"100\" ry=\"100\" \
                 fill=\"#ff0000\" stroke=\"#0000ff\" stroke-width=\"2\" />"
                    .to_string()
            )
        );
    }

    #[test]
    fn shape_to_svg_triangle_line_and_opacity() {
        let triangle = overlay_clip(ShapeKind::Triangle, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(
            shape_to_svg_element(&triangle, 100.0, 100.0),
            Some(
                "<polygon points=\"50,0 100,100 0,100\" \
                 fill=\"#ff0000\" stroke=\"#0000ff\" stroke-width=\"2\" />"
                    .to_string()
            )
        );
        // Line: horizontal midline, stroke-only (no fill attribute).
        let line = overlay_clip(ShapeKind::Line, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(
            shape_to_svg_element(&line, 800.0, 400.0),
            Some(
                "<line x1=\"200\" y1=\"200\" x2=\"600\" y2=\"200\" \
                 stroke=\"#0000ff\" stroke-width=\"2\" />"
                    .to_string()
            )
        );
        // Alpha < 1 emits fill/stroke opacity; opaque (above) does not.
        let mut translucent = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        translucent.fill_rgba = [1.0, 0.0, 0.0, 0.5];
        translucent.stroke_rgba = [0.0, 0.0, 1.0, 0.25];
        let svg = shape_to_svg_element(&translucent, 800.0, 400.0).expect("rect exports");
        assert!(svg.contains("fill-opacity=\"0.5\""), "{svg}");
        assert!(svg.contains("stroke-opacity=\"0.25\""), "{svg}");
        let opaque = shape_to_svg_element(
            &overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]),
            800.0,
            400.0,
        )
        .expect("rect exports");
        assert!(!opaque.contains("opacity"), "{opaque}");
    }

    #[test]
    fn shape_to_svg_star_points_count_finite_within_box() {
        // Box (100, 100, 800, 800) on a 1000x1000 canvas: centre
        // (500, 500), outer radius 400, first point straight up.
        let clip = overlay_clip(ShapeKind::Star, [0.1, 0.1, 0.8, 0.8]);
        let svg = shape_to_svg_element(&clip, 1000.0, 1000.0).expect("star exports");
        assert!(svg.starts_with("<polygon points=\""), "{svg}");
        let points = svg
            .split("points=\"")
            .nth(1)
            .expect("points attribute")
            .split('"')
            .next()
            .expect("points value");
        let tokens: Vec<&str> = points.split_whitespace().collect();
        assert_eq!(tokens.len(), 10, "5-point star: {points}");
        let mut parsed = Vec::new();
        for token in &tokens {
            let (x, y) = token.split_once(',').expect("x,y point");
            let point = (x.parse::<f64>().expect("finite x"), y.parse::<f64>().expect("finite y"));
            assert!(point.0.is_finite() && point.1.is_finite(), "{token}");
            // Within the pixel box (0.01 slack for 2dp rounding).
            assert!(
                (100.0 - 0.01..=900.0 + 0.01).contains(&point.0),
                "x in box: {token}"
            );
            assert!(
                (100.0 - 0.01..=900.0 + 0.01).contains(&point.1),
                "y in box: {token}"
            );
            parsed.push(point);
        }
        // First outer point straight up from the centre.
        assert!((parsed[0].0 - 500.0).abs() < 0.01, "{:?}", parsed[0]);
        assert!((parsed[0].1 - 100.0).abs() < 0.01, "{:?}", parsed[0]);
    }

    #[test]
    fn shape_to_svg_unsupported_kinds_are_none() {
        for kind in [
            ShapeKind::Polygon,
            ShapeKind::Path,
            ShapeKind::Arrow,
            ShapeKind::MeshCube,
            ShapeKind::MeshSphere,
            ShapeKind::MeshTorus,
            ShapeKind::MeshCone,
            ShapeKind::MeshCylinder,
            ShapeKind::MeshIcosahedron,
        ] {
            let clip = overlay_clip(kind, [0.25, 0.25, 0.5, 0.5]);
            assert_eq!(
                shape_to_svg_element(&clip, 800.0, 400.0),
                None,
                "{kind:?} has no path-data-faithful SVG element"
            );
        }
    }

    #[test]
    fn shape_to_svg_degenerate_canvas_and_rect_are_none() {
        let clip = overlay_clip(ShapeKind::Rect, [0.25, 0.25, 0.5, 0.5]);
        for (canvas_w, canvas_h) in [
            (0.0, 400.0),
            (800.0, 0.0),
            (-800.0, 400.0),
            (800.0, -400.0),
            (f64::NAN, 400.0),
            (800.0, f64::NAN),
            (f64::INFINITY, 400.0),
            (800.0, f64::INFINITY),
        ] {
            assert_eq!(
                shape_to_svg_element(&clip, canvas_w, canvas_h),
                None,
                "canvas {canvas_w}x{canvas_h}"
            );
        }
        for rect_frac in [
            [f32::NAN, 0.0, 0.5, 0.5],
            [0.0, f32::INFINITY, 0.5, 0.5],
            [0.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 0.5, -1.0],
            [0.0, 0.0, f32::NAN, 0.5],
        ] {
            let degenerate = overlay_clip(ShapeKind::Rect, rect_frac);
            assert_eq!(
                shape_to_svg_element(&degenerate, 800.0, 400.0),
                None,
                "rect_frac {rect_frac:?}"
            );
        }
    }
}
