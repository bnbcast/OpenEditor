//! Graphics window (T2758, audit T2753 slice (a)): a list
//! of the project's placed graphic instances, derived purely from
//! the typed carriers in `crate::model`; plus (T2761, audit T2753
//! slice (b), scoped) the pure rest-state lowering of a text/shape
//! instance into ordinary `model::TextClip`/`model::ShapeClip`
//! side-array clips; plus (T2803, audit T2753 slice (c), scoped)
//! the pure set-parameter write-back — coerce a new parameter
//! value (web `coerceParamValue` port), store it in the
//! instance's `values` map, and atomically re-expand — and the
//! [`instance_parameters`] listing a future inspector binds to;
//! plus (T2820, audit T2815 slice 1 (c), *pure core only*) the
//! linked-master mirror sync — [`linked_instances_of`],
//! [`sync_instance`] and [`sync_all_linked_instances`]: an edited
//! master template replaces each linked instance's embedded copy
//! (web `syncInstance`, `linked-comps.ts:274-289`) with
//! default-following values, protected-duration clamping and
//! param-keyframe pruning, and every linked instance is
//! re-expanded in the same all-or-nothing step. The Graphics
//! window master panel that drives it (draft clone editing +
//! Apply + base-revision guard) is app wiring in `app.rs`
//! (T2823, STOP-reported at T2820) — not here; this pure fn
//! touches neither the master's `revision` nor `modified_at`
//! (see [`sync_all_linked_instances`]), so the app-side Apply
//! owns the revision bump after a successful sync.
//!
//! Scope honesty: the list/render below is read-only apart from
//! the per-row Expand/Delete/Ungroup buttons (T2767/T2774;
//! [`render_graphic_instances`] only *reports* the click as a
//! [`GraphicRowAction`] — the caller applies it via
//! [`apply_expand_to_project`], [`apply_delete_to_project`] or
//! [`apply_ungroup_to_project`] and owns dirty/undo/status), and
//! expansion is deliberately narrower than web's
//! `expandGraphicInstance` (`graphic-templates/expand.ts:558-698`):
//! baked, svg/image, motion-, keyframe-, text-animation- and
//! runs-bearing instances are refused whole by name instead of
//! being approximated. `expand_instance` itself mutates nothing;
//! the direct mutators here are the explicit member-removal
//! helpers ([`remove_member_clips`], [`replace_instance_members`],
//! [`ungroup_member_clips`]) acting on a caller-supplied
//! `&mut Project`, plus [`apply_expand_to_project`] composing
//! expand+replace on one and [`apply_delete_to_project`] /
//! [`apply_ungroup_to_project`] composing member-removal/release
//! with dropping the instance record — the app layer passes the
//! live typed project after the pure step succeeds.
//! Dirty/undo/preview handling is owned by the caller; by parent
//! decision the app Expand/Delete/Ungroup paths alike record NO
//! undo snapshot (the timeline undo mirror does not cover these
//! side arrays or the instance vec — see
//! [`apply_expand_to_project`] and the app handlers). Parameter
//! editing (slice (c)) is likewise *pure* here only:
//! [`set_instance_parameter`] / [`instance_parameters`] below
//! own coercion, the `values` write and the atomic re-expansion,
//! but no inspector widgets live here — the app layer that
//! binds per-instance editors to [`instance_parameters`], calls
//! the setter, marks dirty and reseeds previews is a follow-up
//! slice (T2803 STOP-report: the Graphics window in `app.rs`).
//!
//! Web semantics this list reads (T2753 §1): a
//! [`GraphicInstance`](crate::model::GraphicInstance) is the source
//! of truth and each *visible* template layer is expanded into an
//! ordinary clip carrying
//! `metadata.graphicInstanceId == instance.id` (plus
//! `graphicLayerId`). Member presence here is therefore a count of
//! clips whose metadata names the instance — counted over the three
//! graphic side arrays (`text_clips`/`shape_clips`/`svg_clips`,
//! where web expansion puts its members) and over ordinary timeline
//! clips (`timeline.tracks[].clips`, which can carry the same marker
//! when hand-authored/copied). It is a presence count only: unlike
//! web's `stripMembers` it makes no ownership claim (no
//! `<instance>__<layer>` id-prefix check), so a stray copy with the
//! marker still counts as present. That is the honest read-only
//! reading of "member clips present in the file". (The removal
//! helpers below *do* apply web's ownership rule — see
//! [`member_clip_ids`].)

use crate::model::{
    GraphicInstance, GraphicLayer, GraphicParamKeyframe, GraphicParameter, GraphicTemplate,
    Point, Project, ShapeClip, TextClip, TextStyle, Transform,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The instance id named by a clip's verbatim `metadata` value, when
/// it carries one: `metadata["graphicInstanceId"]` as a string (web
/// `expand.ts` member metadata, `types.ts` `graphicInstanceId` key;
/// the native carriers keep `metadata: Option<Value>` on
/// `TextClip`/`ShapeClip`/`SVGClip`/`Clip`, `model.rs`). `None` for
/// absent metadata, a non-object metadata value, a missing key, or
/// a non-string value — none of those name an instance. Pure.
pub fn metadata_graphic_instance_id(metadata: Option<&Value>) -> Option<&str> {
    metadata?.get("graphicInstanceId")?.as_str()
}

/// Number of member clips present for `instance_id` (see the module
/// docs): clips in the text/shape/svg side arrays and on timeline
/// tracks whose `metadata.graphicInstanceId` equals `instance_id`
/// exactly (no trimming, no id-prefix ownership test). An unknown
/// instance id simply counts `0`. Pure.
pub fn member_count(project: &Project, instance_id: &str) -> usize {
    let named = |metadata: Option<&Value>| {
        metadata_graphic_instance_id(metadata) == Some(instance_id)
    };
    let text = project
        .text_clips
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|clip| named(clip.metadata.as_ref()))
        .count();
    let shape = project
        .shape_clips
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|clip| named(clip.metadata.as_ref()))
        .count();
    let svg = project
        .svg_clips
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|clip| named(clip.metadata.as_ref()))
        .count();
    let timeline = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .filter(|clip| named(clip.metadata.as_ref()))
        .count();
    text + shape + svg + timeline
}

/// Display name for an instance's embedded template
/// (`instance.template.name`, the only template lookup the typed
/// carrier supports — there is no `templateId` on the wire). A
/// blank/whitespace-only name reads as `"(unnamed template)"`
/// rather than an empty label; a present name is returned
/// verbatim. Pure.
pub fn template_name(instance: &GraphicInstance) -> &str {
    if instance.template.name.trim().is_empty() {
        "(unnamed template)"
    } else {
        &instance.template.name
    }
}

/// Display name for the track an instance sits on
/// (`instance.track_id` resolved against `project.timeline.tracks`
/// via [`Track::display_name`](crate::model::Track::display_name),
/// so a blank track name falls back to `Track N`). A track id with
/// no matching track reads as the id itself (the honest "unknown
/// track" label), and an empty track id reads as `"(no track)"`.
/// Pure.
pub fn track_name(project: &Project, instance: &GraphicInstance) -> String {
    if instance.track_id.trim().is_empty() {
        return "(no track)".to_string();
    }
    match project
        .timeline
        .tracks
        .iter()
        .enumerate()
        .find(|(_, track)| track.id == instance.track_id)
    {
        Some((index, track)) => track.display_name(index),
        None => instance.track_id.clone(),
    }
}

/// One read-only list row: everything the Graphics window shows for
/// a single placed instance, derived by [`graphic_instance_rows`].
/// `member_count` is a presence count (see [`member_count`]);
/// `visible_layer_count` is the denominator web expansion would
/// produce members for (one member per visible layer), while
/// `layer_count` is the template's total layer count.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicInstanceRow {
    /// `GraphicInstance.id`.
    pub id: String,
    /// `GraphicInstance.name`, verbatim.
    pub name: String,
    /// [`template_name`] of the instance (never blank).
    pub template_name: String,
    /// `instance.template.category`, verbatim (may be empty).
    pub template_category: String,
    /// `GraphicInstance.track_id`, verbatim.
    pub track_id: String,
    /// [`track_name`] resolved against the project's tracks.
    pub track_name: String,
    /// `GraphicInstance.start_time` (seconds).
    pub start_time: f64,
    /// `GraphicInstance.duration` (seconds).
    pub duration: f64,
    /// Member clips present in the file ([`member_count`]).
    pub member_count: usize,
    /// Visible template layers (web expansion's expected members).
    pub visible_layer_count: usize,
    /// Total template layers, hidden ones included.
    pub layer_count: usize,
    /// Template parameter definitions (`template.parameters.len()`).
    pub parameter_count: usize,
    /// `GraphicInstance.linked_composition_id`, when linked.
    pub linked_composition_id: Option<String>,
    /// Master name resolved from `project.linked_compositions`
    /// (`get_linked_composition`); `None` when unlinked or when the
    /// master record is missing from the file.
    pub linked_name: Option<String>,
}

impl GraphicInstanceRow {
    /// `"n/N layers"` member-presence label, where `N` is the
    /// visible-layer count (the members web expansion would
    /// create). When the template also carries hidden layers the
    /// total is appended, e.g. `"2/2 layers (3 total)"`, so hidden
    /// layers are not silently folded into the denominator. Pure.
    pub fn members_label(&self) -> String {
        if self.layer_count != self.visible_layer_count {
            format!(
                "{}/{} layers ({} total)",
                self.member_count, self.visible_layer_count, self.layer_count
            )
        } else {
            format!(
                "{}/{} layers",
                self.member_count, self.visible_layer_count
            )
        }
    }

    /// Linked-composition label: the resolved master name when the
    /// master is present, the raw id with a `(master missing)`
    /// qualifier when the link names a master the file does not
    /// carry, and `"Not linked"` when the instance is not linked.
    /// Pure.
    pub fn linked_label(&self) -> String {
        match (&self.linked_composition_id, &self.linked_name) {
            (Some(_), Some(name)) => format!("Linked: {name}"),
            (Some(id), None) => format!("Linked: {id} (master missing)"),
            (None, _) => "Not linked".to_string(),
        }
    }
}

/// Read-only rows for every stored graphic instance, in stored
/// order ([`Project::list_graphic_instances`]): an empty vec when
/// `graphic_instances` is absent or empty. The linked master name
/// is resolved read-only via
/// [`Project::get_linked_composition`]; no mirroring, expansion or
/// other write-back happens here. Pure.
pub fn graphic_instance_rows(project: &Project) -> Vec<GraphicInstanceRow> {
    project
        .list_graphic_instances()
        .iter()
        .map(|instance| {
            let layers = &instance.template.layers;
            GraphicInstanceRow {
                id: instance.id.clone(),
                name: instance.name.clone(),
                template_name: template_name(instance).to_string(),
                template_category: instance.template.category.clone(),
                track_id: instance.track_id.clone(),
                track_name: track_name(project, instance),
                start_time: instance.start_time,
                duration: instance.duration,
                member_count: member_count(project, &instance.id),
                visible_layer_count: layers.iter().filter(|layer| layer.visible).count(),
                layer_count: layers.len(),
                parameter_count: instance.template.parameters.len(),
                linked_composition_id: instance.linked_composition_id.clone(),
                linked_name: instance
                    .linked_composition_id
                    .as_deref()
                    .and_then(|id| project.get_linked_composition(id))
                    .map(|master| master.name.clone()),
            }
        })
        .collect()
}

/// Guidance for the empty Graphics list (mirroring
/// `shapes::empty_shape_list_guidance` placement): honest about
/// what this window can show — instances arrive from a saved
/// (web-authored) project and existing rows carry Expand,
/// Delete and Ungroup buttons (T2767/T2774); inserting/editing
/// graphics is not offered here, so no insert affordance is
/// promised. Pure.
pub fn empty_graphic_instances_guidance() -> &'static str {
    "No graphic instances in this project. Graphic instances saved in the project file will appear here (with Expand, Delete and Ungroup buttons per instance, plus Open master for linked instances)."
}

/// Metadata key naming the owning instance on an expanded member
/// clip (web `GRAPHIC_LAYER_MEMBER_KEY`, `types.ts:272`).
pub const GRAPHIC_LAYER_MEMBER_KEY: &str = "graphicInstanceId";

/// Metadata key naming the layer an expanded member came from
/// (web `GRAPHIC_LAYER_ID_KEY`, `types.ts:273`).
pub const GRAPHIC_LAYER_ID_KEY: &str = "graphicLayerId";

/// The layer id named by a clip's verbatim `metadata` value, when
/// it carries one: `metadata["graphicLayerId"]` as a string.
/// Mirrors [`metadata_graphic_instance_id`]. Pure.
pub fn metadata_graphic_layer_id(metadata: Option<&Value>) -> Option<&str> {
    metadata?.get("graphicLayerId")?.as_str()
}

/// Deterministic member clip id for one layer of an instance (web
/// `graphicMemberId`, `expand.ts:33-34`):
/// `` `<instance_id>__<layer_id>` ``. Pure.
pub fn graphic_member_id(instance_id: &str, layer_id: &str) -> String {
    format!("{instance_id}__{layer_id}")
}

/// Clips produced by [`expand_instance`], split by side array like
/// web's `ExpandedGraphic` (`expand.ts:27-31`) minus the svg lane
/// this slice refuses. Members are appended to
/// `Project.text_clips`/`shape_clips` by
/// [`replace_instance_members`]; layer interleaving between the
/// two arrays is not preserved (nor is it on web — the arrays are
/// separate there too).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Expansion {
    pub text_clips: Vec<TextClip>,
    pub shape_clips: Vec<ShapeClip>,
}

impl Expansion {
    /// Whether the expansion would append no clips at all (an
    /// instance whose visible layers all lack payloads, or that
    /// has no visible layers). Pure.
    pub fn is_empty(&self) -> bool {
        self.text_clips.is_empty() && self.shape_clips.is_empty()
    }

    /// Member clip ids in append order (text array, then shape
    /// array; layer order within each). Pure.
    pub fn member_ids(&self) -> Vec<String> {
        self.text_clips
            .iter()
            .map(|clip| clip.id.clone())
            .chain(self.shape_clips.iter().map(|clip| clip.id.clone()))
            .collect()
    }
}

/// Design-frame geometry for one expansion (web `designFrame`,
/// `expand.ts:237-240`, with `GRAPHIC_DESIGN_WIDTH = 1920`,
/// `types.ts:19`): the design width is fixed and the height
/// follows the project frame's aspect, so a 1920x1080 project is
/// the identity frame.
#[derive(Debug, Clone, Copy)]
struct DesignFrame {
    width: f64,
    height: f64,
    scale: f64,
}

fn design_frame(project: &Project) -> DesignFrame {
    let frame_w = if project.settings.width > 0 {
        project.settings.width as f64
    } else {
        1920.0
    };
    let frame_h = if project.settings.height > 0 {
        project.settings.height as f64
    } else {
        1080.0
    };
    let scale = frame_w / 1920.0;
    DesignFrame {
        width: 1920.0,
        height: frame_h / scale,
        scale,
    }
}

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Web's `round` (`expand.ts:38`): six-decimal rounding so equal
/// inputs fingerprint equal.
fn round6(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

fn clamp01(value: f64) -> f64 {
    finite_or(value, 1.0).clamp(0.0, 1.0)
}

/// One layer's resolved box in design pixels (web private
/// `LayerBox`, `expand.ts:229-234`).
#[derive(Debug, Clone, Copy)]
struct LayerBox {
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
}

fn pin_target_span(
    to: &str,
    horizontal: bool,
    self_id: &str,
    layers: &[GraphicLayer],
    design: &DesignFrame,
    boxes: &mut HashMap<String, LayerBox>,
    visiting: &mut HashSet<String>,
) -> (f64, f64) {
    let frame_span = if horizontal {
        (0.0, design.width)
    } else {
        (0.0, design.height)
    };
    if to == "frame" || to == self_id {
        return frame_span;
    }
    let Some(other) = layers.iter().find(|layer| layer.id == to) else {
        return frame_span;
    };
    let other_box = resolve_layer_box(other, layers, design, boxes, visiting);
    if horizontal {
        (other_box.cx - other_box.w / 2.0, other_box.cx + other_box.w / 2.0)
    } else {
        (other_box.cy - other_box.h / 2.0, other_box.cy + other_box.h / 2.0)
    }
}

/// Resolve one layer's box, pins included (web `resolveLayerBoxes`
/// inner `resolve`, `expand.ts:253-291`): unpinned axes keep their
/// offset from the design-frame centre (base height 1080), pinned
/// axes follow the frame/layer edge named by the pin, and a pin
/// cycle falls back to the unpinned centre instead of looping.
/// Recursive over the layer stack; depth is bounded by layer count.
fn resolve_layer_box(
    layer: &GraphicLayer,
    layers: &[GraphicLayer],
    design: &DesignFrame,
    boxes: &mut HashMap<String, LayerBox>,
    visiting: &mut HashSet<String>,
) -> LayerBox {
    if let Some(cached) = boxes.get(&layer.id) {
        return *cached;
    }
    let w = finite_or(layer.width, 0.0).max(0.0);
    let h = finite_or(layer.height, 0.0).max(0.0);
    let mut cx = finite_or(layer.x, 0.0) - 1920.0 / 2.0 + design.width / 2.0;
    let mut cy = finite_or(layer.y, 0.0) - 1080.0 / 2.0 + design.height / 2.0;
    if visiting.insert(layer.id.clone()) {
        if let Some(pin) = &layer.pin {
            if let Some(horizontal) = &pin.horizontal {
                let (start, end) = pin_target_span(
                    &horizontal.to,
                    true,
                    &layer.id,
                    layers,
                    design,
                    boxes,
                    visiting,
                );
                if horizontal.edge == "start" {
                    cx = start + horizontal.offset + w / 2.0;
                } else if horizontal.edge == "end" {
                    cx = end - horizontal.offset - w / 2.0;
                } else {
                    cx = (start + end) / 2.0 + horizontal.offset;
                }
            }
            if let Some(vertical) = &pin.vertical {
                let (start, end) = pin_target_span(
                    &vertical.to,
                    false,
                    &layer.id,
                    layers,
                    design,
                    boxes,
                    visiting,
                );
                if vertical.edge == "start" {
                    cy = start + vertical.offset + h / 2.0;
                } else if vertical.edge == "end" {
                    cy = end - vertical.offset - h / 2.0;
                } else {
                    cy = (start + end) / 2.0 + vertical.offset;
                }
            }
        }
        visiting.remove(&layer.id);
    }
    let resolved = LayerBox { cx, cy, w, h };
    boxes.insert(layer.id.clone(), resolved);
    resolved
}

fn resolve_layer_boxes(
    layers: &[GraphicLayer],
    design: &DesignFrame,
) -> HashMap<String, LayerBox> {
    let mut boxes = HashMap::new();
    let mut visiting = HashSet::new();
    for layer in layers {
        resolve_layer_box(layer, layers, design, &mut boxes, &mut visiting);
    }
    boxes
}

/// Run `f` over a style/payload slot as a JSON object, replacing a
/// missing or non-object slot with `{}` first (web's
/// `{ ...style, ... }` spreads assume an object).
fn with_object_value<F>(slot: &mut Option<Value>, f: F)
where
    F: FnOnce(&mut Map<String, Value>),
{
    if !matches!(slot, Some(Value::Object(_))) {
        *slot = Some(Value::Object(Map::new()));
    }
    if let Some(Value::Object(map)) = slot {
        f(map);
    }
}

fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Colour-string acceptance for parameter coercion, mirroring the
/// web regex (`expand.ts:62-65`) without a regex dependency:
/// `#` plus 3-8 hex digits, or an `rgb(`/`rgba(`/`hsl(`/`hsla(`
/// call closed by `)` whose body is digits, whitespace and
/// `. , %` characters.
fn is_web_color(raw: &str) -> bool {
    let value = raw.trim();
    if let Some(hex) = value.strip_prefix('#') {
        return (3..=8).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let lower = value.to_ascii_lowercase();
    for prefix in ["rgba(", "rgb(", "hsla(", "hsl("] {
        if let Some(body) = lower.strip_prefix(prefix).and_then(|r| r.strip_suffix(')')) {
            return !body.is_empty()
                && body
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '.' | ',' | '%'));
        }
    }
    false
}

/// Coerce one raw parameter value to its parameter type's range
/// (web `coerceParamValue`, `expand.ts:53-82`); `None` when the
/// value cannot be used (the default then stands). Pure.
fn coerce_param_value(parameter: &GraphicParameter, raw: &Value) -> Option<Value> {
    match parameter.param_type.as_str() {
        "text" => raw
            .as_str()
            .map(|s| Value::String(s.chars().take(2000).collect())),
        "font" => match raw.as_str() {
            Some(s) if !s.is_empty() && s.chars().count() <= 100 => Some(raw.clone()),
            _ => None,
        },
        "color" => match raw.as_str() {
            Some(s) if is_web_color(s) => Some(Value::String(s.trim().to_string())),
            _ => None,
        },
        "checkbox" => raw.as_bool().map(Value::from),
        "number" | "slider" => raw.as_f64().filter(|v| v.is_finite()).map(|v| {
            let min = parameter.min.unwrap_or(-100000.0);
            let max = parameter.max.unwrap_or(100000.0);
            // Web's Math.min(max, Math.max(min, v)) (expand.ts:73):
            // unlike f64::clamp this cannot panic on an inverted
            // hand-made range.
            number_value(v.max(min).min(max))
        }),
        "position" => {
            let x = raw.get("x")?.as_f64().filter(|v| v.is_finite())?;
            let y = raw.get("y")?.as_f64().filter(|v| v.is_finite())?;
            Some(json!({ "x": x, "y": y }))
        }
        _ => None,
    }
}

/// Instance values merged over parameter defaults, coerced (web
/// `resolveParamValues`, `expand.ts:85-96`); unknown ids in
/// `instance.values` are dropped. Pure.
fn resolved_param_values(instance: &GraphicInstance) -> BTreeMap<String, Value> {
    let mut resolved: BTreeMap<String, Value> = instance
        .template
        .parameters
        .iter()
        .map(|parameter| (parameter.id.clone(), parameter.default_value.clone()))
        .collect();
    for parameter in &instance.template.parameters {
        if let Some(raw) = instance.values.get(&parameter.id) {
            if let Some(coerced) = coerce_param_value(parameter, raw) {
                resolved.insert(parameter.id.clone(), coerced);
            }
        }
    }
    resolved
}

/// Apply one resolved parameter value to its target layer (web
/// `applyProperty`, `expand.ts:116-174`, restricted to the
/// properties this slice expands — plus `tint`, whose svg layer
/// is then refused whole anyway). A value of the wrong JSON type
/// for the property leaves the layer untouched, as web's
/// `str`/`num` guards do. Mutates only the cloned layer.
fn apply_property(layer: &mut GraphicLayer, property: &str, value: &Value) {
    let text = value.as_str();
    let num = value.as_f64().filter(|v| v.is_finite());
    match property {
        "text" => {
            if let Some(payload) = &mut layer.text {
                if let Some(s) = text {
                    payload.text = s.to_string();
                }
            }
        }
        "textColor" | "fontFamily" | "fontSize" | "fontWeight" => {
            let key = match property {
                "textColor" => "color",
                "fontFamily" => "fontFamily",
                "fontSize" => "fontSize",
                _ => "fontWeight",
            };
            let inserted = match property {
                "fontSize" | "fontWeight" => num.map(number_value),
                _ => text.map(|s| Value::String(s.to_string())),
            };
            if let Some(inserted) = inserted {
                if let Some(payload) = &mut layer.text {
                    with_object_value(&mut payload.style, |style| {
                        style.insert(key.to_string(), inserted);
                    });
                }
            }
        }
        "fill" => {
            if let Some(shape) = &mut layer.shape {
                if let Some(color) = text {
                    let color = color.to_string();
                    with_object_value(&mut shape.style, |style| {
                        if !matches!(style.get("fill"), Some(Value::Object(_))) {
                            style.insert(
                                "fill".to_string(),
                                json!({ "type": "solid", "color": "#3b82f6", "opacity": 1 }),
                            );
                        }
                        if let Some(Value::Object(fill)) = style.get_mut("fill") {
                            fill.insert("type".to_string(), json!("solid"));
                            fill.insert("color".to_string(), json!(color));
                            fill.remove("gradient");
                        }
                    });
                }
            }
        }
        "strokeColor" | "strokeWidth" => {
            let inserted = if property == "strokeColor" {
                text.map(|s| Value::String(s.to_string()))
            } else {
                num.map(number_value)
            };
            if let Some(shape) = &mut layer.shape {
                if let Some(inserted) = inserted {
                    with_object_value(&mut shape.style, |style| {
                        if !matches!(style.get("stroke"), Some(Value::Object(_))) {
                            style.insert(
                                "stroke".to_string(),
                                json!({ "color": "#1d4ed8", "width": 2, "opacity": 1 }),
                            );
                        }
                        if let Some(Value::Object(stroke)) = style.get_mut("stroke") {
                            let key = if property == "strokeColor" {
                                "color"
                            } else {
                                "width"
                            };
                            stroke.insert(key.to_string(), inserted);
                        }
                    });
                }
            }
        }
        "tint" => {
            if let Some(color) = text {
                let color = color.to_string();
                with_object_value(&mut layer.svg, |svg| {
                    svg.insert("tintColor".to_string(), json!(color));
                });
            }
        }
        "visible" => {
            if let Some(visible) = value.as_bool() {
                layer.visible = visible;
            }
        }
        "x" => {
            if let Some(n) = num {
                layer.x = n;
            }
        }
        "y" => {
            if let Some(n) = num {
                layer.y = n;
            }
        }
        "position" => {
            if let (Some(x), Some(y)) = (
                value.get("x").and_then(Value::as_f64).filter(|v| v.is_finite()),
                value.get("y").and_then(Value::as_f64).filter(|v| v.is_finite()),
            ) {
                layer.x = x;
                layer.y = y;
            }
        }
        "width" => {
            if let Some(n) = num {
                layer.width = n.max(1.0);
            }
        }
        "height" => {
            if let Some(n) = num {
                layer.height = n.max(1.0);
            }
        }
        "opacity" => {
            if let Some(n) = num {
                layer.opacity = n.clamp(0.0, 1.0);
            }
        }
        "rotation" => {
            if let Some(n) = num {
                layer.rotation = n;
            }
        }
        _ => {}
    }
}

/// The layer stack with every parameter value applied (web
/// `applyParameters`, `expand.ts:99-114`), on clones — the
/// instance's own template is never mutated. Pure.
fn apply_parameters(instance: &GraphicInstance) -> Vec<GraphicLayer> {
    let resolved = resolved_param_values(instance);
    let mut layers = instance.template.layers.clone();
    for parameter in &instance.template.parameters {
        let Some(value) = resolved.get(&parameter.id) else {
            continue;
        };
        for target in &parameter.targets {
            if let Some(layer) = layers.iter_mut().find(|layer| layer.id == target.layer_id) {
                apply_property(layer, &target.property, value);
            }
        }
    }
    layers
}

/// Whether a motion preset would actually animate (web
/// `motionKeyframes` early return, `expand.ts:320`: no motion, a
/// `"none"` type, or a non-positive duration produces no
/// keyframes, so the rest state already matches web).
fn motion_is_effective(motion: &crate::model::GraphicMotion) -> bool {
    motion.motion_type != "none" && finite_or(motion.duration, 0.0) > 0.0
}

/// Whether a `runs` carrier holds any run at all. An absent slot,
/// a JSON `null`, or an empty array carries no per-run styling
/// (web emits no `runs` key then, `expand.ts:615-617`); anything
/// else is refused by this slice.
fn runs_are_effective(runs: Option<&Value>) -> bool {
    match runs {
        None => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Null) => false,
        Some(_) => true,
    }
}

/// Merged shape style Value (web `expand.ts:637-642`):
/// `DEFAULT_SHAPE_STYLE` (`graphics/types.ts:279-290`) with the
/// layer's partial style spread over it, `fill` sub-merged over
/// the default fill, and `stroke` sub-merged over the default
/// stroke with its width forced to 0 before the spread. A
/// non-object partial style is carried verbatim — the model's
/// `ShapeClip.style: Value` allows it, and there are no keys to
/// merge. Other (unknown) keys of an object partial carry as-is.
fn shape_style_from_partial(partial: Option<Value>) -> Value {
    fn merge_object(base: Value, overlay: Value) -> Value {
        match (base, overlay) {
            (Value::Object(mut base_map), Value::Object(overlay_map)) => {
                for (key, value) in overlay_map {
                    base_map.insert(key, value);
                }
                Value::Object(base_map)
            }
            (_, overlay) => overlay,
        }
    }
    let default_fill = json!({ "type": "solid", "color": "#3b82f6", "opacity": 1 });
    let zero_width_stroke = json!({ "color": "#1d4ed8", "width": 0, "opacity": 1 });
    match partial {
        None => json!({ "fill": default_fill, "stroke": zero_width_stroke }),
        Some(Value::Object(map)) => {
            let mut merged = Map::new();
            merged.insert("fill".to_string(), default_fill.clone());
            merged.insert("stroke".to_string(), zero_width_stroke);
            for (key, value) in map {
                if key == "fill" {
                    merged.insert(key, merge_object(default_fill.clone(), value));
                } else if key == "stroke" {
                    merged.insert(
                        key,
                        merge_object(
                            json!({ "color": "#1d4ed8", "width": 0, "opacity": 1 }),
                            value,
                        ),
                    );
                } else {
                    merged.insert(key, value);
                }
            }
            Value::Object(merged)
        }
        Some(other) => other,
    }
}

/// Typed text style from a layer's partial style (web
/// `expand.ts:593-606`): the partial is deserialised into
/// [`TextStyle`], whose per-field serde defaults fill absent keys
/// from `DEFAULT_TEXT_STYLE` (`text/types.ts:279-291`) — with the
/// web spread's two deliberate exceptions honoured: absent
/// `strokeColor`/`strokeWidth` stay absent (web clears them
/// before spreading; the model's `Option` fields do the same,
/// and an absent partial altogether must not resurrect the
/// model's serde `Default` stroke). Design-pixel lengths are
/// then scaled by the design frame's `scale` and
/// `verticalAlign` is forced to `"middle"`, exactly as web does.
/// A non-object or mistyped partial is a named refusal, not a
/// silent default.
fn text_style_from_partial(
    partial: Option<&Value>,
    instance_id: &str,
    layer_id: &str,
    design: &DesignFrame,
) -> Result<TextStyle, String> {
    let mut style = match partial {
        None => {
            let mut style = TextStyle::default();
            style.stroke_color = None;
            style.stroke_width = None;
            style
        }
        Some(Value::Object(_)) => serde_json::from_value(partial.cloned().unwrap_or(Value::Null))
            .map_err(|err| {
                format!(
                    "expand instance {instance_id}: layer {layer_id} text style is invalid ({err})"
                )
            })?,
        Some(_) => {
            return Err(format!(
                "expand instance {instance_id}: layer {layer_id} text style is not an object"
            ));
        }
    };
    style.font_size = round6(finite_or(style.font_size, 48.0) * design.scale);
    if let Some(width) = style.stroke_width {
        style.stroke_width = Some(round6(width * design.scale));
    }
    style.letter_spacing = round6(style.letter_spacing * design.scale);
    if let Some(blur) = style.shadow_blur {
        style.shadow_blur = Some(round6(blur * design.scale));
    }
    if let Some(offset) = style.shadow_offset_x {
        style.shadow_offset_x = Some(round6(offset * design.scale));
    }
    if let Some(offset) = style.shadow_offset_y {
        style.shadow_offset_y = Some(round6(offset * design.scale));
    }
    style.vertical_align = "middle".to_string();
    Ok(style)
}

/// `Transform` for an expanded clip (web `buildTransform`,
/// `expand.ts:467-475`): normalised position/scale, anchor at the
/// centre, opacity clamped, rotation carried verbatim from the
/// layer. The preview bridges drop rotation/opacity/transform
/// (audit T2753 §2.2.5) — this lowering deliberately constructs
/// [`model::TextClip`]/[`model::ShapeClip`] directly so the file
/// carries them faithfully regardless of preview.
fn build_transform(
    position_x: f64,
    position_y: f64,
    scale_x: f64,
    scale_y: f64,
    rotation: f64,
    opacity: f64,
) -> Transform {
    Transform {
        position: Point {
            x: round6(position_x),
            y: round6(position_y),
            extra: BTreeMap::new(),
        },
        scale: Point {
            x: round6(scale_x),
            y: round6(scale_y),
            extra: BTreeMap::new(),
        },
        rotation: finite_or(rotation, 0.0),
        anchor: Point {
            x: 0.5,
            y: 0.5,
            extra: BTreeMap::new(),
        },
        opacity: round6(clamp01(opacity)),
        border_radius: None,
        fit_mode: None,
        rotate_3d: None,
        perspective: None,
        transform_style: None,
        crop: None,
        extra: BTreeMap::new(),
    }
}

/// Expand one instance's text/shape layers into ordinary clips
/// (T2761, audit T2753 slice (b)): the scoped, rest-state subset
/// of web `expandGraphicInstance` (`expand.ts:558-698`). Pure —
/// reads `project.settings` as the design frame (web passes
/// `project.settings` at `instances.ts:118`) and mutates nothing.
///
/// Per visible layer (visibility after parameters, as web):
/// deterministic id [`graphic_member_id`], base times/track from
/// the instance (`duration` floored at 0.01 as web `:572`),
/// `metadata` `{graphicInstanceId, graphicLayerId}`, and a
/// `Transform` built from the resolved layer box (pins via
/// `resolve_layer_boxes`) carrying the layer's rotation and
/// clamped opacity. Text layers lower to [`TextClip`] (scale
/// 1x1, centre shifted for left/right alignment as web
/// `:607-609`, partial style per `text_style_from_partial`);
/// shape layers to [`ShapeClip`] scaled against web's
/// `shapeSize = min(frame.w, frame.h) * 0.15` (`:573,645-646`),
/// style per `shape_style_from_partial`. Layers with no
/// payload for their kind, and unknown kinds, are skipped —
/// web's fall-through (`:592,636,660,675`), not an error.
///
/// Named refusals (whole instance, `Err` — nothing partial is
/// returned, so a caller applying only on `Ok` mutates nothing):
/// baked instances (`expand baked instance …`, web returns an
/// empty expansion at `:560` but a baked instance's live layers
/// must not be silently re-expanded here); effective
/// `paramKeyframes` (any non-empty entry); and — scanned over
/// *all* layers, visible or not, per the audit's scope rule
/// (T2753 §3 (b)) — effective `motionIn`/`motionOut`, non-empty
/// raw `keyframes`, a non-`"none"` `textAnimation`, and effective
/// text `runs`. Visible svg/image layers are refused by kind.
/// "Effective" follows web's own no-op cases (`expand.ts:320`,
/// `:620`): an inert `"none"` motion/animation, an empty
/// keyframe/run list, or an empty `paramKeyframes` map lowers
/// identically to the rest state and is not refused. Invisible
/// layers produce no clip (web `:576`).
pub fn expand_instance(project: &Project, instance: &GraphicInstance) -> Result<Expansion, String> {
    if instance.bake.is_some() {
        return Err(format!(
            "expand baked instance {}: instance is baked (Render and Replace); \
             expand only live layers from an unbaked instance",
            instance.id
        ));
    }
    if let Some(keyframed) = &instance.param_keyframes {
        if keyframed.values().any(|keys| !keys.is_empty()) {
            return Err(format!(
                "expand instance {}: paramKeyframes present; rest-state expansion \
                 cannot honour parameter keyframes",
                instance.id
            ));
        }
    }
    let layers = apply_parameters(instance);
    for layer in &layers {
        if let Some(motion) = &layer.motion_in {
            if motion_is_effective(motion) {
                return Err(format!(
                    "expand instance {}: layer {} has motionIn; \
                     rest-state expansion cannot honour motion",
                    instance.id, layer.id
                ));
            }
        }
        if let Some(motion) = &layer.motion_out {
            if motion_is_effective(motion) {
                return Err(format!(
                    "expand instance {}: layer {} has motionOut; \
                     rest-state expansion cannot honour motion",
                    instance.id, layer.id
                ));
            }
        }
        if matches!(&layer.keyframes, Some(keys) if !keys.is_empty()) {
            return Err(format!(
                "expand instance {}: layer {} has keyframes; \
                 rest-state expansion cannot honour keyframed layers",
                instance.id, layer.id
            ));
        }
        if let Some(animation) = &layer.text_animation {
            if animation.preset != "none" {
                return Err(format!(
                    "expand instance {}: layer {} has textAnimation ({}); \
                     rest-state expansion cannot honour text animation",
                    instance.id, layer.id, animation.preset
                ));
            }
        }
        if let Some(text) = &layer.text {
            if runs_are_effective(text.runs.as_ref()) {
                return Err(format!(
                    "expand instance {}: layer {} has text runs; \
                     rest-state expansion cannot honour rich-text runs",
                    instance.id, layer.id
                ));
            }
        }
    }

    let design = design_frame(project);
    let boxes = resolve_layer_boxes(&layers, &design);
    let duration = if instance.duration.is_finite() {
        instance.duration.max(0.01)
    } else {
        0.01
    };
    let shape_size = (project.settings.width.min(project.settings.height) as f64) * 0.15;
    let mut expansion = Expansion::default();

    for layer in &layers {
        if !layer.visible {
            continue;
        }
        let Some(box_) = boxes.get(&layer.id) else {
            continue;
        };
        let opacity = clamp01(layer.opacity);
        match layer.kind.as_str() {
            "text" => {
                let Some(content) = &layer.text else {
                    continue;
                };
                let style = text_style_from_partial(
                    content.style.as_ref(),
                    &instance.id,
                    &layer.id,
                    &design,
                )?;
                let align = if style.text_align == "left" || style.text_align == "right" {
                    style.text_align.as_str()
                } else {
                    "center"
                };
                let text_cx = if align == "left" {
                    box_.cx - box_.w / 2.0
                } else if align == "right" {
                    box_.cx + box_.w / 2.0
                } else {
                    box_.cx
                };
                expansion.text_clips.push(TextClip {
                    id: graphic_member_id(&instance.id, &layer.id),
                    track_id: instance.track_id.clone(),
                    start_time: instance.start_time,
                    duration,
                    text: content.text.clone(),
                    style,
                    transform: build_transform(
                        text_cx / design.width,
                        box_.cy / design.height,
                        1.0,
                        1.0,
                        layer.rotation,
                        opacity,
                    ),
                    animation: None,
                    keyframes: Vec::new(),
                    effects: None,
                    blend_mode: None,
                    blend_opacity: None,
                    emphasis_animation: None,
                    behind_subject: None,
                    metadata: Some(
                        json!({ "graphicInstanceId": instance.id, "graphicLayerId": layer.id }),
                    ),
                    text3d: None,
                    scroll: None,
                    runs: None,
                    extra: BTreeMap::new(),
                });
            }
            "shape" => {
                let Some(content) = &layer.shape else {
                    continue;
                };
                let (scale_x, scale_y) = if shape_size > 0.0 {
                    (
                        (box_.w * design.scale) / shape_size,
                        (box_.h * design.scale) / shape_size,
                    )
                } else {
                    (1.0, 1.0)
                };
                expansion.shape_clips.push(ShapeClip {
                    id: graphic_member_id(&instance.id, &layer.id),
                    track_id: instance.track_id.clone(),
                    start_time: instance.start_time,
                    duration,
                    clip_type: "shape".to_string(),
                    shape_type: content.shape_type.clone(),
                    style: shape_style_from_partial(content.style.clone()),
                    transform: build_transform(
                        box_.cx / design.width,
                        box_.cy / design.height,
                        scale_x,
                        scale_y,
                        layer.rotation,
                        opacity,
                    ),
                    keyframes: Vec::new(),
                    effects: None,
                    blend_mode: None,
                    blend_opacity: None,
                    emphasis_animation: None,
                    metadata: Some(
                        json!({ "graphicInstanceId": instance.id, "graphicLayerId": layer.id }),
                    ),
                    points: None,
                    path_data: None,
                    closed: None,
                    extent: None,
                    extra: BTreeMap::new(),
                });
            }
            "svg" | "image" => {
                return Err(format!(
                    "expand instance {}: visible {} layer {} is not supported; \
                     svg/image expansion is refused whole",
                    instance.id, layer.kind, layer.id
                ));
            }
            _ => continue,
        }
    }
    Ok(expansion)
}

/// [`expand_instance`] for the instance stored under
/// `instance_id`, looked up read-only in `project` (web
/// `getGraphicInstance`, `instances.ts:52-54`); a named refusal
/// when no such instance exists. Pure.
pub fn expand_instance_by_id(
    project: &Project,
    instance_id: &str,
) -> Result<Expansion, String> {
    let Some(instance) = project.get_graphic_instance(instance_id) else {
        return Err(format!(
            "expand instance {instance_id}: no such graphic instance"
        ));
    };
    expand_instance(project, instance)
}

/// Whether a side-array clip is (web-owned) member of
/// `instance_id`: its metadata names the instance *and* its id
/// starts with `` `<instance_id>__` `` (`stripMembers`,
/// `instances.ts:85-93`). A copy elsewhere carrying the owner's
/// metadata under a different id is not a member and survives
/// removal. Pure.
fn is_owned_member(id: &str, metadata: Option<&Value>, instance_id: &str) -> bool {
    metadata_graphic_instance_id(metadata) == Some(instance_id)
        && id.starts_with(&format!("{instance_id}__"))
}

/// Ids of the instance's owned member clips currently in the
/// text/shape/svg side arrays, in scan order (text, shape, svg —
/// web `stripMembers`' arrays, `instances.ts:96-98`). Timeline
/// clips are never members for removal purposes. This is the
/// "ids to remove" a delete/ungroup caller needs. Pure.
pub fn member_clip_ids(project: &Project, instance_id: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for clip in project.text_clips.as_deref().unwrap_or(&[]) {
        if is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id) {
            ids.push(clip.id.clone());
        }
    }
    for clip in project.shape_clips.as_deref().unwrap_or(&[]) {
        if is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id) {
            ids.push(clip.id.clone());
        }
    }
    for clip in project.svg_clips.as_deref().unwrap_or(&[]) {
        if is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id) {
            ids.push(clip.id.clone());
        }
    }
    ids
}

/// Remove the instance's owned member clips from the three side
/// arrays (web `stripMembers` for one owner,
/// `instances.ts:85-100`; the member half of `removeGraphic`,
/// `instances.ts:320-329` — dropping the instance record itself
/// is the caller's step). Returns the removed ids (see
/// [`member_clip_ids`]). Mutates only the given project (callers
/// pass their live project or a clone, and own dirty/undo).
pub fn remove_member_clips(project: &mut Project, instance_id: &str) -> Vec<String> {
    let removed = member_clip_ids(project, instance_id);
    if let Some(clips) = &mut project.text_clips {
        clips.retain(|clip| {
            !is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id)
        });
    }
    if let Some(clips) = &mut project.shape_clips {
        clips.retain(|clip| {
            !is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id)
        });
    }
    if let Some(clips) = &mut project.svg_clips {
        clips.retain(|clip| {
            !is_owned_member(&clip.id, clip.metadata.as_ref(), instance_id)
        });
    }
    removed
}

/// Replace the instance's members with `expansion`: remove the
/// owned members first, then append the new clips to their side
/// arrays (web `commitGraphicInstance`'s strip-then-append,
/// `instances.ts:111-119`, minus the record write). Deterministic
/// member ids make re-expansion idempotent — applying the same
/// expansion twice removes and re-adds the same ids and leaves
/// the arrays with exactly one copy of each member. Returns the
/// removed ids. Mutates only the given project.
pub fn replace_instance_members(
    project: &mut Project,
    instance_id: &str,
    expansion: Expansion,
) -> Vec<String> {
    let removed = remove_member_clips(project, instance_id);
    project
        .text_clips
        .get_or_insert_default()
        .extend(expansion.text_clips);
    project
        .shape_clips
        .get_or_insert_default()
        .extend(expansion.shape_clips);
    removed
}

/// Counts/outcome of one applied expansion (T2767), for the caller
/// to report honestly in status: members written per side array,
/// previous members replaced, and visible layers skipped (visible
/// after parameters — `apply_parameters` — that produced no clip
/// because their payload is absent or their kind is unknown;
/// invisible layers are not counted as skipped). Visible
/// svg/image layers never reach this outcome: the whole expansion
/// refuses instead (see [`expand_instance`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ExpandApplyOutcome {
    /// The instance that was expanded (`instance_id`).
    pub instance_id: String,
    /// Owned member ids removed by the replace step (scan order).
    pub removed_member_ids: Vec<String>,
    /// Text member clips appended to `project.text_clips`.
    pub written_text_count: usize,
    /// Shape member clips appended to `project.shape_clips`.
    pub written_shape_count: usize,
    /// Visible (after parameters) layers that produced no clip.
    pub skipped_visible_layer_count: usize,
    /// Visible (after parameters) layers in total.
    pub visible_layer_count: usize,
}

impl ExpandApplyOutcome {
    /// Total member clips written (`written_text_count +
    /// written_shape_count`). Pure.
    pub fn written_count(&self) -> usize {
        self.written_text_count + self.written_shape_count
    }
}

/// Expand `instance_id` in `project` and replace its members in
/// one step (T2767, the pure core behind the Graphics window's
/// Expand button): [`expand_instance_by_id`] runs first, purely;
/// on `Err` (a named refusal from [`expand_instance`], or no such
/// instance) the error is returned verbatim and `project` is
/// untouched — the replace step below has not run. On `Ok`,
/// [`replace_instance_members`] removes the instance's previous
/// owned members and appends the new clips to the text/shape
/// side arrays, and the outcome counts are returned.
///
/// This helper owns no dirty/undo/preview/status handling: the
/// app caller marks dirty *after* this write lands (T1248 order),
/// reseeds previews, and reports status. By parent decision the
/// app Expand path records NO `SnapshotCommand`: the timeline
/// undo mirror covers mirror clips only, not the
/// `Project.text_clips`/`shape_clips` side arrays written here,
/// so an undo entry would restore the mirror while the model kept
/// the expanded members — the shapes precedent (side-array writes
/// via `mark_dirty` only, labelled "no undo" in status). Building
/// side-array undo mirrors is deferred.
pub fn apply_expand_to_project(
    project: &mut Project,
    instance_id: &str,
) -> Result<ExpandApplyOutcome, String> {
    let expansion = expand_instance_by_id(project, instance_id)?;
    let written_text_count = expansion.text_clips.len();
    let written_shape_count = expansion.shape_clips.len();
    let written = written_text_count + written_shape_count;
    let visible_layer_count = project
        .get_graphic_instance(instance_id)
        .map(|instance| {
            apply_parameters(instance)
                .iter()
                .filter(|layer| layer.visible)
                .count()
        })
        .unwrap_or(written);
    let removed_member_ids = replace_instance_members(project, instance_id, expansion);
    Ok(ExpandApplyOutcome {
        instance_id: instance_id.to_string(),
        removed_member_ids,
        written_text_count,
        written_shape_count,
        skipped_visible_layer_count: visible_layer_count.saturating_sub(written),
        visible_layer_count,
    })
}

fn release_member_metadata(metadata: &mut Option<Value>) {
    let emptied = if let Some(Value::Object(map)) = metadata {
        map.remove(GRAPHIC_LAYER_MEMBER_KEY);
        map.remove(GRAPHIC_LAYER_ID_KEY);
        map.is_empty()
    } else {
        false
    };
    if emptied {
        *metadata = None;
    }
}

/// Ungroup the instance's members in place: keep every member
/// clip, but strip `graphicInstanceId`/`graphicLayerId` from its
/// metadata (other metadata keys survive; an emptied object
/// becomes `None`) so the clips are plain independently-editable
/// clips (web `ungroupGraphic`'s release step,
/// `instances.ts:352-375`). Unlike [`remove_member_clips`] this
/// matches on the metadata owner alone, with no id-prefix
/// ownership test — web's release does the same. Returns the
/// affected clip ids in scan order. Dropping the instance record
/// remains the caller's step. Mutates only the given project.
pub fn ungroup_member_clips(project: &mut Project, instance_id: &str) -> Vec<String> {
    let mut released = Vec::new();
    if let Some(clips) = &mut project.text_clips {
        for clip in clips.iter_mut() {
            if metadata_graphic_instance_id(clip.metadata.as_ref()) == Some(instance_id) {
                release_member_metadata(&mut clip.metadata);
                released.push(clip.id.clone());
            }
        }
    }
    if let Some(clips) = &mut project.shape_clips {
        for clip in clips.iter_mut() {
            if metadata_graphic_instance_id(clip.metadata.as_ref()) == Some(instance_id) {
                release_member_metadata(&mut clip.metadata);
                released.push(clip.id.clone());
            }
        }
    }
    if let Some(clips) = &mut project.svg_clips {
        for clip in clips.iter_mut() {
            if metadata_graphic_instance_id(clip.metadata.as_ref()) == Some(instance_id) {
                release_member_metadata(&mut clip.metadata);
                released.push(clip.id.clone());
            }
        }
    }
    released
}

/// Counts/outcome of one applied Delete (T2774), for the caller
/// to report honestly in status: the instance record dropped and
/// its owned member clips removed.
#[derive(Debug, Clone, PartialEq)]
pub struct DeleteApplyOutcome {
    /// The instance that was deleted (`instance_id`).
    pub instance_id: String,
    /// Owned member ids removed from the side arrays, in scan
    /// order (text, shape, svg — see [`member_clip_ids`]).
    pub removed_member_ids: Vec<String>,
}

/// Counts/outcome of one applied Ungroup (T2774), for the caller
/// to report honestly in status: the instance record dropped and
/// its member clips kept as plain clips with the member metadata
/// released.
#[derive(Debug, Clone, PartialEq)]
pub struct UngroupApplyOutcome {
    /// The instance that was ungrouped (`instance_id`).
    pub instance_id: String,
    /// Member clip ids whose `graphicInstanceId`/`graphicLayerId`
    /// metadata was released, in scan order (text, shape, svg).
    pub released_member_ids: Vec<String>,
}

/// Drop every stored instance record named `instance_id` from
/// `project.graphic_instances` (web `removeGraphic` /
/// `ungroupGraphic` record filter, `instances.ts:324,363`); other
/// instances keep their stored order. An emptied vec stays
/// `Some(vec![])`, which the model's skip predicate omits on save
/// exactly like an absent list. Returns whether a record was
/// present. Mutates only the given project.
fn remove_instance_record(project: &mut Project, instance_id: &str) -> bool {
    let present = project.get_graphic_instance(instance_id).is_some();
    if let Some(instances) = &mut project.graphic_instances {
        instances.retain(|instance| instance.id != instance_id);
    }
    present
}

/// Delete `instance_id` from `project` in one step (T2774, the
/// pure core behind the Graphics window's Delete button): web
/// `removeGraphic` (`instances.ts:320-329`, audit T2753 §1.2) —
/// [`remove_member_clips`] strips the instance's *owned* members
/// (metadata owner plus `` `<instance_id>__` `` id prefix) from
/// the text/shape/svg side arrays, then the instance record
/// itself is dropped from `project.graphic_instances`. Timeline
/// clips are never members for removal (see
/// [`member_clip_ids`]), so a timeline clip carrying the marker
/// survives, exactly as web's `stripMembers` leaves it.
///
/// An unknown `instance_id` refuses by name *before* any removal
/// (`Err`, `project` untouched — web fails the same way at
/// `instances.ts:322`); no other refusal is expected. This
/// helper owns no dirty/undo/preview/status handling: the app
/// caller marks dirty *after* this write lands (T1248 order),
/// reseeds previews, and reports status. By parent decision —
/// the same decision as Expand (T2767), shapes precedent — the
/// app Delete path records NO `SnapshotCommand`: the timeline
/// undo mirror covers neither the side arrays nor the
/// `graphic_instances` vec written here, so an undo entry would
/// restore the mirror while the model stayed deleted. The app
/// status labels this "no undo"; building side-array/instance
/// undo mirrors is deferred.
pub fn apply_delete_to_project(
    project: &mut Project,
    instance_id: &str,
) -> Result<DeleteApplyOutcome, String> {
    if project.get_graphic_instance(instance_id).is_none() {
        return Err(format!(
            "delete instance {instance_id}: no such graphic instance"
        ));
    }
    let removed_member_ids = remove_member_clips(project, instance_id);
    remove_instance_record(project, instance_id);
    Ok(DeleteApplyOutcome {
        instance_id: instance_id.to_string(),
        removed_member_ids,
    })
}

/// Ungroup `instance_id` in `project` in one step (T2774, the
/// pure core behind the Graphics window's Ungroup button): web
/// `ungroupGraphic` (`instances.ts:352-375`, audit T2753 §1.2) —
/// [`ungroup_member_clips`] keeps every member clip but releases
/// its `graphicInstanceId`/`graphicLayerId` metadata (matching
/// on the metadata owner alone, no id-prefix ownership test, as
/// web's release does), then the instance record itself is
/// dropped from `project.graphic_instances`. The clips become
/// plain independently-editable clips; other instances and
/// their members are untouched.
///
/// An unknown `instance_id` refuses by name *before* any
/// release (`Err`, `project` untouched — web fails the same way
/// at `instances.ts:354`); no other refusal is expected. Dirty/
/// undo/preview/status handling and the no-undo decision are
/// exactly as documented on [`apply_delete_to_project`] (the
/// T2767 Expand precedent, applied to all three row ops).
pub fn apply_ungroup_to_project(
    project: &mut Project,
    instance_id: &str,
) -> Result<UngroupApplyOutcome, String> {
    if project.get_graphic_instance(instance_id).is_none() {
        return Err(format!(
            "ungroup instance {instance_id}: no such graphic instance"
        ));
    }
    let released_member_ids = ungroup_member_clips(project, instance_id);
    remove_instance_record(project, instance_id);
    Ok(UngroupApplyOutcome {
        instance_id: instance_id.to_string(),
        released_member_ids,
    })
}

/// One inspector row for one template parameter of an instance,
/// derived by [`instance_parameters`]: everything a future
/// per-instance parameter editor needs to render one control —
/// which parameter it binds to (`id`), what to label it
/// (`label`), which widget family fits (`param_type`, the
/// verbatim `GraphicParameter.type` spelling — `type` is a Rust
/// keyword, hence the model's `param_type` field name), the
/// value to initialise the editor from (`current_value`), and
/// the full cloned definition (`definition`: `min`/`max`/`step`/
/// `options`/`targets`/`default_value` for bounds and widget
/// choice). Owned (cloned) so rows can outlive the borrow of
/// the instance a frame's render derived them from.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamRow {
    /// `GraphicParameter.id` — the key in `instance.values` and
    /// the `param_id` [`set_instance_parameter`] writes under.
    pub id: String,
    /// `GraphicParameter.label`, verbatim.
    pub label: String,
    /// `GraphicParameter.param_type`, verbatim (`"text"`,
    /// `"number"`, `"slider"`, `"checkbox"`, `"color"`, `"font"`,
    /// `"position"`, …).
    pub param_type: String,
    /// Current effective value as stored: the instance's
    /// `values` override for this parameter when present
    /// (verbatim — expansion reading coerces separately via
    /// `resolved_param_values`), else the definition's
    /// `defaultValue`.
    pub current_value: Value,
    /// The full parameter definition this row was derived from,
    /// cloned (`GraphicParameter`).
    pub definition: GraphicParameter,
}

/// The parameter rows for `instance`, in template-definition
/// order (T2803, audit T2753 slice (c)): one [`ParamRow`] per
/// entry in `instance.template.parameters`, with
/// `current_value` = the stored `instance.values` override when
/// present, else the definition's `defaultValue` (see
/// [`ParamRow`]). Unknown ids sitting in `values` produce no
/// row (there is no definition to label or edit them by), and
/// an instance with no parameters lists nothing. Pure — this is
/// the read side a future inspector binds its editors to; it
/// writes nothing and coerces nothing.
pub fn instance_parameters(instance: &GraphicInstance) -> Vec<ParamRow> {
    instance
        .template
        .parameters
        .iter()
        .map(|definition| ParamRow {
            id: definition.id.clone(),
            label: definition.label.clone(),
            param_type: definition.param_type.clone(),
            current_value: instance
                .values
                .get(&definition.id)
                .cloned()
                .unwrap_or_else(|| definition.default_value.clone()),
            definition: definition.clone(),
        })
        .collect()
}

/// Outcome of one applied parameter write (T2803), for the
/// caller to report honestly in status. `old_value` is the
/// value in effect before the write by the same rule as
/// [`ParamRow::current_value`] (stored `values` override
/// verbatim, else the definition default); `new_value` is the
/// *coerced* value actually stored (number/slider clamped to
/// the definition's range, text truncated, position reduced to
/// `{x, y}`, … — see `coerce_param_value`); `members_replaced`
/// is the [`Expansion`] the re-expansion committed (the new
/// member clips appended by [`replace_instance_members`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SetParamOutcome {
    /// Value in effect before the write (stored override
    /// verbatim, else the definition's `defaultValue`).
    pub old_value: Value,
    /// Coerced value written into `instance.values[param_id]`.
    pub new_value: Value,
    /// Expansion committed as the instance's new members.
    pub members_replaced: Expansion,
}

/// Set one parameter of one instance and re-expand its members
/// in one step (T2803, audit T2753 slice (c), the pure core
/// behind a future inspector editor): find the instance and the
/// parameter definition, coerce `value` with the existing web
/// `coerceParamValue` port (`coerce_param_value`,
/// `expand.ts:53-82`), write the coerced value into the stored
/// instance's `values[param_id]`, then re-expand the instance
/// and replace its members ([`expand_instance`] +
/// [`replace_instance_members`], the same strip-then-append
/// [`apply_expand_to_project`] uses).
///
/// Named refusals, all `Err` with `project` untouched:
///
/// - unknown `instance_id` (`no such graphic instance`) or
///   unknown `param_id` (`no such parameter`) — checked first,
///   before any coercion or write;
/// - a value `coerce_param_value` rejects for the parameter's
///   type (`value cannot be coerced to <type> parameter` —
///   a non-string for `text`/`font`/`color`, a non-finite or
///   non-number for `number`/`slider`, a non-bool for
///   `checkbox`, a malformed `{x, y}` for `position`, …);
/// - any refusal from the re-expansion itself (e.g. a visible
///   svg/image layer), propagated *verbatim*.
///
/// Atomicity (pre-validate, then commit): the expansion is run
/// purely against a *cloned candidate* instance carrying the
/// new value, before anything is written to `project` — so on
/// every refusal above neither the `values` map nor any member
/// clip has changed (callers may compare the project for
/// equality). Only on `Ok` does the commit run, and it cannot
/// then fail: an in-memory map insert, followed by the
/// infallible remove-then-append of
/// [`replace_instance_members`]. No clone-the-whole-project
/// dance is needed because the pure step precedes every write.
///
/// Dirty/undo/preview/status handling is the caller's, exactly
/// as for Expand: mark dirty *after* this write lands (T1248
/// order), reseed previews, and report status. By the same
/// parent decision as Expand/Delete/Ungroup (shapes precedent)
/// the future app path records NO `SnapshotCommand` — the
/// timeline undo mirror covers neither the side arrays nor the
/// `graphic_instances` vec/`values` written here — so its
/// status must say "no undo". This helper itself touches only
/// the given project.
pub fn set_instance_parameter(
    project: &mut Project,
    instance_id: &str,
    param_id: &str,
    value: &Value,
) -> Result<SetParamOutcome, String> {
    let Some(instance) = project.get_graphic_instance(instance_id) else {
        return Err(format!(
            "set parameter {param_id} on instance {instance_id}: no such graphic instance"
        ));
    };
    let Some(definition) = instance
        .template
        .parameters
        .iter()
        .find(|parameter| parameter.id == param_id)
    else {
        return Err(format!(
            "set parameter {param_id} on instance {instance_id}: no such parameter"
        ));
    };
    let definition = definition.clone();
    let old_value = instance
        .values
        .get(param_id)
        .cloned()
        .unwrap_or_else(|| definition.default_value.clone());
    let Some(new_value) = coerce_param_value(&definition, value) else {
        return Err(format!(
            "set parameter {param_id} on instance {instance_id}: \
             value cannot be coerced to {} parameter",
            definition.param_type
        ));
    };
    // Pre-validate on a cloned candidate: the pure expansion
    // runs (and may refuse verbatim) before `project` is
    // touched at all — see the doc comment's atomicity note.
    let mut candidate = instance.clone();
    candidate
        .values
        .insert(param_id.to_string(), new_value.clone());
    let expansion = expand_instance(project, &candidate)?;
    // Commit (infallible from here): stored `values` write…
    {
        let Some(stored) = project.graphic_instances.as_mut().and_then(|instances| {
            instances
                .iter_mut()
                .find(|instance| instance.id == instance_id)
        }) else {
            // Unreachable in practice — the immutable lookup
            // above found this record and nothing between can
            // remove it — but refuse cleanly (still pre-write)
            // rather than panic or write half-way.
            return Err(format!(
                "set parameter {param_id} on instance {instance_id}: no such graphic instance"
            ));
        };
        stored
            .values
            .insert(param_id.to_string(), new_value.clone());
    }
    // …then member replacement, as in `apply_expand_to_project`.
    let members_replaced = expansion.clone();
    replace_instance_members(project, instance_id, expansion);
    Ok(SetParamOutcome {
        old_value,
        new_value,
        members_replaced,
    })
}

/// Ids of every stored instance mirroring master `master_id`
/// (`linkedInstancesOf`, `linked-comps.ts:73-75`), in stored
/// order: `instance.linked_composition_id == Some(master_id)`
/// exactly (no trimming), so unlinked instances and instances
/// linked to other masters are excluded, and an unknown master
/// id simply lists nothing. Pure; the returned ids name the
/// records [`sync_all_linked_instances`] mirrors.
pub fn linked_instances_of(project: &Project, master_id: &str) -> Vec<String> {
    project
        .list_graphic_instances()
        .iter()
        .filter(|instance| instance.linked_composition_id.as_deref() == Some(master_id))
        .map(|instance| instance.id.clone())
        .collect()
}

/// Smallest hold (seconds) between the end of the intro and the
/// start of the outro (web `GRAPHIC_MIN_HOLD`, `types.ts:276`):
/// the floor of the protected-duration clamp below.
pub const GRAPHIC_MIN_HOLD: f64 = 0.1;

/// Web `isKeyframableParameter` (`expand.ts:481-487`, with
/// `KEYFRAMABLE_PROPERTIES` at `:478`): only `number`/`slider`
/// parameters whose targets are non-empty and *every* target
/// property is one of `opacity`/`rotation`/`x`/`y` can carry
/// parameter keyframes. `text`/`font`/`color`/`checkbox`/
/// `position` parameters — and number/slider parameters driving
/// any other property (e.g. `fontSize`, `position`) — cannot.
/// Pure.
pub fn is_keyframable_parameter(parameter: &GraphicParameter) -> bool {
    matches!(parameter.param_type.as_str(), "number" | "slider")
        && !parameter.targets.is_empty()
        && parameter
            .targets
            .iter()
            .all(|target| matches!(target.property.as_str(), "opacity" | "rotation" | "x" | "y"))
}

/// One motion's protected span (web `motionSpan`, `expand.ts:180-181`):
/// `max(0, delay) + max(0, duration)`, or `0` for a `"none"` motion
/// (non-finite fields read as `0`, as elsewhere in this module).
fn motion_span(motion: &crate::model::GraphicMotion) -> f64 {
    if motion.motion_type == "none" {
        0.0
    } else {
        finite_or(motion.delay, 0.0).max(0.0) + finite_or(motion.duration, 0.0).max(0.0)
    }
}

/// Shortest duration that still plays the template's whole intro
/// and outro with a hold between (web `protectedDurations().minDuration`,
/// `expand.ts:211-220`, rounded by web's `round`, `:38`): the max of
/// the author-pinned `introDuration`/`outroDuration`, every layer's
/// `motionIn`/`motionOut` span, its raw-keyframe anchors (`"start"`
/// times into the intro, other anchors negated into the outro,
/// `:187-190`) and its text-animation in/out durations (`:192-195`),
/// plus [`GRAPHIC_MIN_HOLD`]. Pure.
fn protected_min_duration(template: &GraphicTemplate) -> f64 {
    let mut intro = finite_or(template.intro_duration.unwrap_or(0.0), 0.0).max(0.0);
    let mut outro = finite_or(template.outro_duration.unwrap_or(0.0), 0.0).max(0.0);
    for layer in &template.layers {
        if let Some(keys) = &layer.keyframes {
            for key in keys {
                if key.anchor == "start" {
                    intro = intro.max(finite_or(key.time, 0.0));
                } else {
                    outro = outro.max(finite_or(-key.time, 0.0));
                }
            }
        }
        if let Some(animation) = &layer.text_animation {
            if animation.preset != "none" {
                intro = intro.max(finite_or(animation.in_duration, 0.0));
                outro = outro.max(finite_or(animation.out_duration, 0.0));
            }
        }
        if let Some(motion) = &layer.motion_in {
            intro = intro.max(motion_span(motion));
        }
        if let Some(motion) = &layer.motion_out {
            outro = outro.max(motion_span(motion));
        }
    }
    round6(intro + outro + GRAPHIC_MIN_HOLD)
}

/// Clamp an instance duration to a template's protected minimum
/// (web `clampGraphicDuration`, `expand.ts:222-223`):
/// `max(protected_min_duration(template), finite(duration, template.duration))`.
/// This is a floor only — a longer instance duration is kept
/// verbatim (stretching changes only the hold between intro and
/// outro, never squashing them), and the template's own
/// `duration` is only the fallback for a non-finite instance
/// duration. Pure.
pub fn clamp_graphic_duration(template: &GraphicTemplate, duration: f64) -> f64 {
    let fallback = finite_or(duration, finite_or(template.duration, 0.0));
    protected_min_duration(template).max(fallback)
}

/// Keep only the param keyframes of parameters that still exist
/// in `template` and can still be keyframed (web
/// `pruneParamKeyframes`, `linked-comps.ts:253-264`: listed
/// entries are kept verbatim, empty lists drop, and an empty
/// result — or absent input — reads back as `None`). Pure.
fn prune_param_keyframes(
    template: &GraphicTemplate,
    keyframes: Option<&BTreeMap<String, Vec<GraphicParamKeyframe>>>,
) -> Option<BTreeMap<String, Vec<GraphicParamKeyframe>>> {
    let keyframes = keyframes?;
    let mut kept: BTreeMap<String, Vec<GraphicParamKeyframe>> = BTreeMap::new();
    for parameter in &template.parameters {
        if let Some(list) = keyframes.get(&parameter.id) {
            if !list.is_empty() && is_keyframable_parameter(parameter) {
                kept.insert(parameter.id.clone(), list.clone());
            }
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept)
    }
}

/// JSON equality for the default-follow rule (web `sameValue`,
/// `linked-comps.ts:266`: `JSON.stringify(a) === JSON.stringify(b)`),
/// with number spellings compared numerically (web has only one
/// number type, so `1` and `1.0` stringify equal there). Pure.
fn param_same_value(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Mirror an edited master template onto one instance (web
/// `syncInstance`, `linked-comps.ts:274-289`; T2820): the synced
/// instance is a clone of `instance` with `template` replaced by
/// a clone of `master_template` (default-follow: every other
/// field — id, name, track, start, link, bake, extras — is
/// preserved verbatim) and three derived fields recomputed:
///
/// - `values` (web: `resolveParamValues(new, carried)`,
///   `expand.ts:85-96`, after the old-default follow at
///   `:277-280`): a native stored `values` override survives
///   only when the parameter still exists in the master, its
///   carried value differs from the *old* template's default
///   for that id (a value still equal to the old default
///   follows the new default — retitling in the master retitles
///   every uncustomised instance), and the value still coerces
///   under the new definition via `coerce_param_value`
///   (`expand.ts:53-82`) — the *coerced*
///   value is stored, so a shrunk range clamps and a type change
///   (e.g. `text` → `number`) drops an incompatible custom to
///   the master default. Native `values` is a sparse override
///   map (existing precedent: [`instance_parameters`],
///   [`set_instance_parameter`]), so "follows the new default",
///   "dropped to the master default" and "new parameter" all
///   store as an *absent* key — expansion's
///   `resolved_param_values` fills the new default at read time,
///   which is the same effective value web's full-map resolve
///   writes. Removed parameters (and unknown ids) produce no
///   key at all. A stray carried value for a parameter id the
///   master newly introduces is treated like any other carried
///   value (kept when it coerces), exactly as web's carried
///   spread does.
/// - `duration`: [`clamp_graphic_duration`] of the instance
///   duration against the master (protected intro/outro floor;
///   never clamped *down* to the master's `duration`).
/// - `param_keyframes`: `prune_param_keyframes` against the
///   master (removed params and non-keyframable params — see
///   [`is_keyframable_parameter`] — drop; survivors verbatim).
///
/// Pure and total: `instance` is never mutated and no refusal is
/// possible here. Web only calls this with a validated template
/// (`editLinkedComposition`, `linked-comps.ts:309-311`); native
/// has no `validateGraphicTemplate` port, so validation of an
/// edited template is the expansion subset's job in
/// [`sync_all_linked_instances`]'s pre-validation — a malformed
/// master syncs here and refuses there, whole and by name.
pub fn sync_instance(
    master_template: &GraphicTemplate,
    instance: &GraphicInstance,
) -> GraphicInstance {
    let previous: HashMap<&str, &Value> = instance
        .template
        .parameters
        .iter()
        .map(|parameter| (parameter.id.as_str(), &parameter.default_value))
        .collect();
    let mut values: BTreeMap<String, Value> = BTreeMap::new();
    for parameter in &master_template.parameters {
        let Some(carried) = instance.values.get(&parameter.id) else {
            continue;
        };
        if let Some(old_default) = previous.get(parameter.id.as_str()) {
            if param_same_value(carried, old_default) {
                // Default-follow: absent in the sparse native
                // map reads as the new default (see docs).
                continue;
            }
        }
        if let Some(coerced) = coerce_param_value(parameter, carried) {
            values.insert(parameter.id.clone(), coerced);
        }
        // Incompatible with the new definition: dropped, i.e.
        // absent, i.e. the master default at expansion.
    }
    let mut synced = instance.clone();
    synced.template = master_template.clone();
    synced.values = values;
    synced.duration = clamp_graphic_duration(master_template, instance.duration);
    synced.param_keyframes =
        prune_param_keyframes(master_template, instance.param_keyframes.as_ref());
    synced
}

/// Mirror an edited master template onto **every** linked
/// instance of `master_id` in one all-or-nothing step (T2820;
/// the commit half of web `editLinkedComposition`,
/// `linked-comps.ts:295-322`, minus its revision protocol — see
/// below): `edited_template` replaces the master record's
/// template in `project.linked_compositions`, each linked
/// instance ([`linked_instances_of`]) is replaced by its
/// [`sync_instance`] result, and each instance's members are
/// re-expanded via [`replace_instance_members`]. Returns the
/// synced instance ids in stored order (empty when the master
/// has no linked instances — the master template is still
/// replaced, as web's loop over zero instances does).
///
/// Atomicity (pre-validate, then commit — audit T2815 §3.3.2):
/// phase 1 runs purely against clones — every linked instance
/// is synced and expanded with [`expand_instance`] before
/// anything is written. Any refusal (a visible svg/image layer,
/// motion/keyframes/runs the rest-state subset cannot honour,
/// surviving param keyframes, …) aborts the whole sync: the
/// error names the master and the refusing instance and embeds
/// the expansion refusal verbatim, and `project` is untouched
/// (master template, instance records/`values` and member clips
/// alike — callers may compare the project for equality).
/// Phase 2 (infallible in-memory writes, as in
/// [`set_instance_parameter`]) then replaces the master
/// template, writes each synced record by its stored index,
/// and replaces each instance's members.
///
/// Named refusals: an unknown `master_id` refuses upfront with
/// web's string (`"That composition no longer exists."`,
/// `linked-comps.ts:302`), before any planning.
///
/// Documented divergences from web:
///
/// - **Baked instances refuse the whole sync.** Web syncs a
///   baked instance's template copy, expands it to nothing
///   while baked (`expand.ts:560`), and lets the bake go stale
///   (`isBakeStale`, `linked-comps.ts:88-92`: bake revision ≠
///   master revision). Native [`expand_instance`] refuses baked
///   instances outright, so phase 1 refuses here — naming the
///   baked instance — and nothing is committed. (Audit T2815
///   §3.3.3 flagged this as a decision point; the T2820 task
///   decides refuse-whole. [`sync_instance`] alone still mirrors
///   a baked record purely, web-shaped, for a future
///   record-only branch.)
/// - **Surviving param keyframes refuse likewise**: native
///   rest-state expansion cannot honour any effective
///   `paramKeyframes` (see [`expand_instance`]), so an instance
///   whose keyframes survive `prune_param_keyframes` refuses
///   phase 1 where web would inject them (`expand.ts:495-551`).
/// - **No revision protocol**: per this slice's signature there
///   is no `expected_revision` check (web `:304-306`) and the
///   master's `revision`/`modified_at` are left untouched (web
///   bumps both, `:312-317`); the master `name` is likewise
///   untouched (web renames via a separate fn, `:324-330`). The
///   app panel slice owns the draft's base-revision guard and
///   must decide where the bump lives (STOP-report, T2820).
/// - **No template validation** beyond the expansion subset
///   above (no `validateGraphicTemplate` port; audit §3.3.4).
///
/// Dirty/undo/preview/status handling is the caller's, exactly
/// as for Expand/Delete/Ungroup/`set_instance_parameter`: mark
/// dirty *after* this write lands (T1248 order), reseed graphic
/// previews, report the refusal verbatim on `Err`. By the same
/// parent decision the future app path records NO
/// `SnapshotCommand` — the timeline undo mirror covers neither
/// `linked_compositions` nor the instance vec/side arrays
/// written here — so its status must say "no undo".
pub fn sync_all_linked_instances(
    project: &mut Project,
    master_id: &str,
    edited_template: &GraphicTemplate,
) -> Result<Vec<String>, String> {
    if project.get_linked_composition(master_id).is_none() {
        return Err(format!(
            "sync linked composition {master_id}: That composition no longer exists."
        ));
    }
    // Phase 1 (pure): sync + expand every linked instance on
    // clones, by stored index. Any refusal aborts before a
    // single write below has run.
    let stored: Vec<(usize, GraphicInstance)> = project
        .list_graphic_instances()
        .iter()
        .enumerate()
        .filter(|(_, instance)| instance.linked_composition_id.as_deref() == Some(master_id))
        .map(|(index, instance)| (index, instance.clone()))
        .collect();
    let mut planned: Vec<(usize, String, GraphicInstance, Expansion)> = Vec::new();
    for (index, instance) in &stored {
        let synced = sync_instance(edited_template, instance);
        let expansion = expand_instance(project, &synced).map_err(|err| {
            format!("sync linked composition {master_id}: instance {}: {err}", instance.id)
        })?;
        planned.push((*index, instance.id.clone(), synced, expansion));
    }
    let synced_ids: Vec<String> = planned
        .iter()
        .map(|(_, instance_id, _, _)| instance_id.clone())
        .collect();
    // Phase 2 (commit): master template first (its absence was
    // already refused above, so this lookup cannot fail in
    // practice — and if it somehow did, nothing else has been
    // written yet), then each synced record + member replace.
    {
        let Some(master) = project
            .linked_compositions
            .as_mut()
            .and_then(|masters| masters.iter_mut().find(|master| master.id == master_id))
        else {
            return Err(format!(
                "sync linked composition {master_id}: That composition no longer exists."
            ));
        };
        master.template = edited_template.clone();
    }
    for (index, instance_id, synced, expansion) in planned {
        if let Some(record) = project
            .graphic_instances
            .as_mut()
            .and_then(|instances| instances.get_mut(index))
        {
            *record = synced;
        }
        // Unreachable-`None` above (indices came from this same
        // vec and nothing between removes from it) still
        // replaces members below — the expansion was validated
        // against the synced clone for this very id.
        replace_instance_members(project, &instance_id, expansion);
    }
    Ok(synced_ids)
}

/// One per-row Graphics action reported by
/// [`render_graphic_instances`] (T2774; replaces the T2767
/// `Option<String>` Expand-only return): which button was
/// clicked, and the id of the instance on that row. Rendering
/// itself applies nothing — the caller dispatches Expand /
/// Delete / Ungroup to [`apply_expand_to_project`],
/// [`apply_delete_to_project`] or [`apply_ungroup_to_project`]
/// after the frame, and (T2823, audit T2815 slice 1) Open
/// master to its linked-master draft opener, which resolves
/// the row instance's `linked_composition_id` to the master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphicRowAction {
    /// The row's Expand button was clicked.
    Expand(String),
    /// The row's Delete button was clicked.
    Delete(String),
    /// The row's Ungroup button was clicked.
    Ungroup(String),
    /// The row's Open master button was clicked (T2823): the
    /// payload is the row instance id, like every other
    /// variant — the button is drawn only on rows whose
    /// `linked_composition_id` is `Some(..)`, and the caller
    /// resolves that link to the master composition to open.
    OpenMaster(String),
}

impl GraphicRowAction {
    /// The instance id this action targets. Pure. For
    /// [`GraphicRowAction::OpenMaster`] this is the row
    /// instance the button was drawn on (not the master id —
    /// see the variant docs).
    pub fn instance_id(&self) -> &str {
        match self {
            Self::Expand(id) | Self::Delete(id) | Self::Ungroup(id) | Self::OpenMaster(id) => {
                id.as_str()
            }
        }
    }
}

/// Render the Graphics list (T2758 slice (a); T2767 Expand,
/// T2774 Delete/Ungroup; T2823 Open master): one block per
/// instance — name, template (with category and parameter
/// count), track, start/duration, member presence
/// (`n/N layers`), linked state, and — only when `can_act` —
/// `Expand`, `Delete` and `Ungroup` buttons side by side, plus
/// an `Open master` button on rows linked to a composition
/// (`linked_composition_id.is_some()`, whether or not the
/// master record resolves in the file) — or
/// [`empty_graphic_instances_guidance`] when there are none.
///
/// Returns `Some(action)` when a row button was clicked this
/// frame (the first click, if several rows were somehow clicked
/// in one frame), else `None`. Rendering itself mutates
/// nothing: the caller applies the action (see
/// [`apply_expand_to_project`], [`apply_delete_to_project`] and
/// [`apply_ungroup_to_project`]; refusals surface verbatim in
/// the caller's status). The caller passes `can_act` as "a
/// typed project is present" (rows are derived from the
/// project, so with no project there are no rows and no
/// buttons); with `can_act == false` the list renders read-only
/// and no button is drawn.
pub fn render_graphic_instances(
    ui: &mut egui::Ui,
    rows: &[GraphicInstanceRow],
    can_act: bool,
) -> Option<GraphicRowAction> {
    if rows.is_empty() {
        ui.add(egui::Label::new(empty_graphic_instances_guidance()).wrap());
        return None;
    }
    if can_act {
        ui.label(
            "Placed graphic instances. Expand writes ordinary member clips, Delete removes an instance and its members, Ungroup keeps its clips as plain clips (no undo), and Open master edits a linked instance's master template.",
        );
    } else {
        ui.label("Read-only list of placed graphic instances.");
    }
    ui.add_space(4.0);
    let mut clicked: Option<GraphicRowAction> = None;
    for row in rows {
        ui.label(egui::RichText::new(row.name.as_str()).strong());
        if row.template_category.trim().is_empty() {
            ui.label(format!(
                "Template: {} · {} parameters",
                row.template_name, row.parameter_count
            ));
        } else {
            ui.label(format!(
                "Template: {} ({}) · {} parameters",
                row.template_name, row.template_category, row.parameter_count
            ));
        }
        if row.track_name == row.track_id {
            ui.label(format!("Track: {}", row.track_name));
        } else {
            ui.label(format!("Track: {} ({})", row.track_name, row.track_id));
        }
        ui.label(format!(
            "Start: {:.2}s · Duration: {:.2}s",
            row.start_time, row.duration
        ));
        ui.label(format!("Members: {}", row.members_label()));
        ui.label(row.linked_label());
        if can_act {
            ui.horizontal(|ui| {
                if ui.button("Expand").clicked() && clicked.is_none() {
                    clicked = Some(GraphicRowAction::Expand(row.id.clone()));
                }
                if ui.button("Delete").clicked() && clicked.is_none() {
                    clicked = Some(GraphicRowAction::Delete(row.id.clone()));
                }
                if ui.button("Ungroup").clicked() && clicked.is_none() {
                    clicked = Some(GraphicRowAction::Ungroup(row.id.clone()));
                }
                // T2823: only linked rows get Open master; the
                // payload is the row instance id (the caller
                // resolves its `linked_composition_id`).
                if row.linked_composition_id.is_some()
                    && ui.button("Open master").clicked()
                    && clicked.is_none()
                {
                    clicked = Some(GraphicRowAction::OpenMaster(row.id.clone()));
                }
            });
        }
        ui.separator();
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::GraphicInstance as ModelGraphicInstance;
    use serde_json::json;

    const TRANSFORM_JSON: &str = r#"{"position": {"x": 0.5, "y": 0.5},
        "scale": {"x": 1, "y": 1}, "rotation": 0,
        "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1}"#;

    /// Minimal-but-complete project JSON with the given
    /// `graphicInstances` document spliced in (the `model.rs`
    /// test-project shape, plus a Graphics track, one timeline
    /// clip carrying a member marker, and text/shape/svg side
    /// arrays exercising every member-count source).
    fn fixture_project(graphic_instances: &str) -> Project {
        let document = format!(
            r##"{{
              "id": "p-test", "name": "Test project",
              "createdAt": 0, "modifiedAt": 0,
              "settings": {{"width": 1920, "height": 1080, "frameRate": 30,
                           "sampleRate": 48000, "channels": 2}},
              "mediaLibrary": {{"items": []}},
              "timeline": {{
                "duration": 20, "markers": [], "subtitles": [],
                "tracks": [{{
                  "id": "trk-gfx", "name": "Graphics", "type": "graphics",
                  "clips": [{{
                    "id": "tl-member", "mediaId": "media-x",
                    "trackId": "trk-gfx",
                    "startTime": 2, "duration": 4, "inPoint": 0, "outPoint": 4,
                    "effects": [], "audioEffects": [],
                    "transform": {transform},
                    "volume": 1, "keyframes": [],
                    "metadata": {{"graphicInstanceId": "g1"}}
                  }}],
                  "transitions": [], "locked": false, "hidden": false,
                  "muted": false, "solo": false
                }}]
              }},
              "textClips": [
                {{"id": "g1__title", "trackId": "trk-gfx",
                  "startTime": 2, "duration": 4, "text": "Hi",
                  "metadata": {{"graphicInstanceId": "g1", "graphicLayerId": "title"}}}},
                {{"id": "plain-text", "trackId": "trk-gfx",
                  "startTime": 0, "duration": 1, "text": "plain"}}
              ],
              "shapeClips": [
                {{"id": "g1__bar", "trackId": "trk-gfx",
                  "startTime": 2, "duration": 4, "type": "shape",
                  "shapeType": "rectangle", "style": {{}},
                  "transform": {transform},
                  "metadata": {{"graphicInstanceId": "g1", "graphicLayerId": "bar"}}}}
              ],
              "svgClips": [
                {{"id": "g2__logo", "trackId": "trk-gfx",
                  "startTime": 10, "duration": 4, "type": "svg",
                  "svgContent": "<svg/>",
                  "viewBox": {{"minX": 0, "minY": 0, "width": 10, "height": 10}},
                  "preserveAspectRatio": "xMidYMid meet",
                  "transform": {transform},
                  "metadata": {{"graphicInstanceId": "g2"}}}}
              ],
              "graphicInstances": {instances},
              "linkedCompositions": [{{
                "id": "lcomp-1", "name": "Master title",
                "template": {{"schemaVersion": 1, "id": "tpl-master",
                  "name": "Master title", "category": "title",
                  "description": "", "tags": [], "duration": 5,
                  "layers": [], "parameters": []}},
                "createdAt": 0, "modifiedAt": 0, "revision": 2
              }}]
            }}"##,
            transform = TRANSFORM_JSON,
            instances = graphic_instances,
        );
        serde_json::from_str(&document).expect("fixture project JSON must parse")
    }

    fn two_instances() -> Project {
        fixture_project(
            r##"[
              {
                "id": "g1", "name": "Lower third", "trackId": "trk-gfx",
                "startTime": 2, "duration": 4,
                "template": {
                  "schemaVersion": 1, "id": "tpl-1", "name": "Lower third",
                  "category": "lower-third", "description": "", "tags": [],
                  "duration": 5,
                  "layers": [
                    {"id": "bar", "name": "bar", "kind": "shape", "visible": true,
                     "x": 0, "y": 0, "width": 10, "height": 10, "rotation": 0, "opacity": 1},
                    {"id": "title", "name": "title", "kind": "text", "visible": true,
                     "x": 0, "y": 0, "width": 10, "height": 10, "rotation": 0, "opacity": 1},
                    {"id": "photo", "name": "photo", "kind": "image", "visible": false,
                     "x": 0, "y": 0, "width": 10, "height": 10, "rotation": 0, "opacity": 1}
                  ],
                  "parameters": [
                    {"id": "headline", "label": "Headline", "type": "text",
                     "defaultValue": "Hi",
                     "targets": [{"layerId": "title", "property": "text"}]}
                  ]
                },
                "values": {},
                "linkedCompositionId": "lcomp-1"
              },
              {
                "id": "g2", "name": "End card", "trackId": "trk-missing",
                "startTime": 10, "duration": 4,
                "template": {
                  "schemaVersion": 1, "id": "tpl-2", "name": "",
                  "category": "end-card", "description": "", "tags": [],
                  "duration": 4,
                  "layers": [
                    {"id": "logo", "name": "logo", "kind": "svg", "visible": true,
                     "x": 0, "y": 0, "width": 10, "height": 10, "rotation": 0, "opacity": 1}
                  ],
                  "parameters": []
                },
                "values": {},
                "linkedCompositionId": "lcomp-missing"
              }
            ]"##,
        )
    }

    #[test]
    fn metadata_graphic_instance_id_reads_only_the_string_marker() {
        assert_eq!(
            metadata_graphic_instance_id(Some(&json!({"graphicInstanceId": "g1"}))),
            Some("g1")
        );
        // Absent, non-object, missing-key and non-string values name
        // no instance.
        assert_eq!(metadata_graphic_instance_id(None), None);
        assert_eq!(metadata_graphic_instance_id(Some(&json!("g1"))), None);
        assert_eq!(metadata_graphic_instance_id(Some(&json!({}))), None);
        assert_eq!(
            metadata_graphic_instance_id(Some(&json!({"graphicInstanceId": 7}))),
            None
        );
        assert_eq!(
            metadata_graphic_instance_id(Some(&json!({"graphicLayerId": "title"}))),
            None
        );
    }

    #[test]
    fn member_count_scans_side_arrays_and_timeline_clips() {
        let project = two_instances();
        // g1: one text member + one shape member (side arrays) + one
        // timeline clip carrying the marker = 3. The plain text clip
        // (no metadata) and the g2 svg member do not count for g1.
        assert_eq!(member_count(&project, "g1"), 3);
        // g2 counts only its single svg side-array member.
        assert_eq!(member_count(&project, "g2"), 1);
        assert_eq!(member_count(&project, "no-such-instance"), 0);
    }

    #[test]
    fn rows_carry_template_track_members_and_linked_state() {
        let project = two_instances();
        let rows = graphic_instance_rows(&project);
        assert_eq!(rows.len(), 2);

        let first = &rows[0];
        assert_eq!(first.id, "g1");
        assert_eq!(first.name, "Lower third");
        assert_eq!(first.template_name, "Lower third");
        assert_eq!(first.template_category, "lower-third");
        assert_eq!(first.track_name, "Graphics");
        assert_eq!(first.start_time, 2.0);
        assert_eq!(first.duration, 4.0);
        assert_eq!(first.member_count, 3);
        assert_eq!(first.visible_layer_count, 2);
        assert_eq!(first.layer_count, 3);
        assert_eq!(first.parameter_count, 1);
        assert_eq!(first.members_label(), "3/2 layers (3 total)");
        assert_eq!(first.linked_label(), "Linked: Master title");

        // g2: blank template name -> "(unnamed template)"; unknown
        // track id -> the id itself; linked id with no master record
        // in the file -> "(master missing)" qualifier.
        let second = &rows[1];
        assert_eq!(second.template_name, "(unnamed template)");
        assert_eq!(second.track_name, "trk-missing");
        assert_eq!(second.member_count, 1);
        assert_eq!(second.members_label(), "1/1 layers");
        assert_eq!(second.linked_label(), "Linked: lcomp-missing (master missing)");
    }

    #[test]
    fn row_labels_cover_the_unlinked_case() {
        let row = GraphicInstanceRow {
            id: "g".to_string(),
            name: "G".to_string(),
            template_name: "T".to_string(),
            template_category: String::new(),
            track_id: "trk".to_string(),
            track_name: "trk".to_string(),
            start_time: 0.0,
            duration: 1.0,
            member_count: 0,
            visible_layer_count: 0,
            layer_count: 0,
            parameter_count: 0,
            linked_composition_id: None,
            linked_name: None,
        };
        assert_eq!(row.linked_label(), "Not linked");
        assert_eq!(row.members_label(), "0/0 layers");
    }

    #[test]
    fn template_name_falls_back_only_for_blank_names() {
        let mut instance: ModelGraphicInstance =
            serde_json::from_value(json!({
                "id": "g", "name": "G", "trackId": "trk",
                "startTime": 0, "duration": 1,
                "template": {
                    "schemaVersion": 1, "id": "t", "name": "  ",
                    "category": "custom", "description": "", "tags": [],
                    "duration": 1, "layers": [], "parameters": []
                },
                "values": {}
            }))
            .expect("minimal graphic instance must parse");
        assert_eq!(template_name(&instance), "(unnamed template)");
        assert_eq!(track_name(&fixture_project("[]"), &instance), "trk");
        instance.template.name = "Named".to_string();
        assert_eq!(template_name(&instance), "Named");
        instance.track_id = String::new();
        assert_eq!(track_name(&fixture_project("[]"), &instance), "(no track)");
    }

    #[test]
    fn empty_project_has_no_rows_and_honest_guidance() {
        // Absent (`null`) and empty-array sources both list nothing —
        // the window's empty state, never phantom rows.
        assert!(graphic_instance_rows(&fixture_project("null")).is_empty());
        assert!(graphic_instance_rows(&fixture_project("[]")).is_empty());
        let guidance = empty_graphic_instances_guidance();
        assert!(guidance.contains("No graphic instances"), "{guidance}");
        assert!(guidance.contains("Expand, Delete and Ungroup buttons"), "{guidance}");
        assert!(guidance.contains("Open master for linked instances"), "{guidance}");
    }

    /// Text+shape instance on a 1920x1080 project (identity design
    /// frame): a bar shape at centre, a left-aligned title whose
    /// text comes from the `headline` parameter value, and a
    /// hidden shape layer that must not expand.
    fn expansion_instance() -> ModelGraphicInstance {
        serde_json::from_value(json!({
            "id": "g1", "name": "Lower third", "trackId": "trk-gfx",
            "startTime": 2, "duration": 4,
            "template": {
                "schemaVersion": 1, "id": "tpl-1", "name": "Lower third",
                "category": "lower-third", "description": "", "tags": [],
                "duration": 5,
                "layers": [
                    {"id": "bar", "name": "bar", "kind": "shape", "visible": true,
                     "x": 960, "y": 540, "width": 162, "height": 162,
                     "rotation": 30, "opacity": 0.75,
                     "shape": {"shapeType": "rectangle",
                               "style": {"fill": {"color": "#ff0000"}}}},
                    {"id": "title", "name": "title", "kind": "text", "visible": true,
                     "x": 480, "y": 270, "width": 400, "height": 100,
                     "rotation": -15, "opacity": 0.5,
                     "text": {"text": "Hi",
                              "style": {"fontSize": 48, "color": "#00ff88",
                                        "textAlign": "left"}}},
                    {"id": "hidden", "name": "hidden", "kind": "shape", "visible": false,
                     "x": 0, "y": 0, "width": 10, "height": 10, "rotation": 0, "opacity": 1,
                     "shape": {"shapeType": "ellipse", "style": {}}}
                ],
                "parameters": [
                    {"id": "headline", "label": "Headline", "type": "text",
                     "defaultValue": "Hi",
                     "targets": [{"layerId": "title", "property": "text"}]}
                ]
            },
            "values": {"headline": "Hello"}
        }))
        .expect("expansion instance JSON must parse")
    }

    fn approx(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-6
    }

    fn assert_expand_refused(
        project: &Project,
        instance: &ModelGraphicInstance,
        needle: &str,
    ) {
        let err = expand_instance(project, instance)
            .expect_err("expansion must refuse this instance");
        assert!(
            err.contains(needle),
            "refusal {err:?} must contain {needle:?}"
        );
    }

    #[test]
    fn expand_instance_lowers_text_and_shape_with_metadata_and_transforms() {
        let project = fixture_project("[]");
        let instance = expansion_instance();
        let expansion = expand_instance(&project, &instance).expect("text/shape expands");

        assert_eq!(expansion.member_ids(), ["g1__title", "g1__bar"]);

        let text = &expansion.text_clips[0];
        assert_eq!(text.id, "g1__title");
        assert_eq!(text.track_id, "trk-gfx");
        assert_eq!(text.start_time, 2.0);
        assert_eq!(text.duration, 4.0);
        // The instance `values` override the `headline` default (web
        // applyParameters, expand.ts:99-114).
        assert_eq!(text.text, "Hello");
        assert_eq!(text.style.color, "#00ff88");
        assert_eq!(text.style.font_size, 48.0);
        assert_eq!(text.style.text_align, "left");
        assert_eq!(text.style.vertical_align, "middle");
        // Web clears the default stroke before spreading the layer
        // style (expand.ts:594-597); the layer sets none.
        assert_eq!(text.style.stroke_color, None);
        assert_eq!(text.style.stroke_width, None);
        assert!(text.keyframes.is_empty());
        assert_eq!(text.runs, None);
        // Left alignment shifts the centre by half the box width:
        // (480 - 200) / 1920. Rotation/opacity carried from the layer.
        assert!(approx(text.transform.position.x, 280.0 / 1920.0), "{:?}", text.transform.position);
        assert!(approx(text.transform.position.y, 0.25));
        assert_eq!(text.transform.rotation, -15.0);
        assert_eq!(text.transform.opacity, 0.5);
        assert_eq!(text.transform.scale.x, 1.0);
        assert_eq!(
            text.metadata,
            Some(json!({"graphicInstanceId": "g1", "graphicLayerId": "title"}))
        );
        assert_eq!(metadata_graphic_layer_id(text.metadata.as_ref()), Some("title"));

        let shape = &expansion.shape_clips[0];
        assert_eq!(shape.id, "g1__bar");
        assert_eq!(shape.clip_type, "shape");
        assert_eq!(shape.shape_type, "rectangle");
        assert_eq!(shape.track_id, "trk-gfx");
        assert_eq!(shape.start_time, 2.0);
        assert_eq!(shape.duration, 4.0);
        // Partial fill merged over DEFAULT_SHAPE_STYLE; stroke width
        // forced to 0 before the spread (expand.ts:637-642).
        assert_eq!(
            shape.style.get("fill").cloned(),
            Some(json!({"type": "solid", "color": "#ff0000", "opacity": 1}))
        );
        assert_eq!(
            shape.style.get("stroke").cloned(),
            Some(json!({"color": "#1d4ed8", "width": 0, "opacity": 1}))
        );
        // 162 design px against shapeSize = 1080 * 0.15 = 162 -> 1.0.
        assert!(approx(shape.transform.position.x, 0.5));
        assert!(approx(shape.transform.position.y, 0.5));
        assert!(approx(shape.transform.scale.x, 1.0));
        assert!(approx(shape.transform.scale.y, 1.0));
        assert_eq!(shape.transform.rotation, 30.0);
        assert_eq!(shape.transform.opacity, 0.75);
        assert_eq!(
            shape.metadata,
            Some(json!({"graphicInstanceId": "g1", "graphicLayerId": "bar"}))
        );
    }

    #[test]
    fn expand_instance_refusal_table() {
        let project = fixture_project("[]");

        let mut svg = expansion_instance();
        svg.template.layers[0].kind = "svg".to_string();
        svg.template.layers[0].shape = None;
        svg.template.layers[0].svg = Some(json!({
            "svgContent": "<svg/>", "viewBoxWidth": 10, "viewBoxHeight": 10
        }));
        assert_expand_refused(&project, &svg, "visible svg layer bar");

        let mut image = expansion_instance();
        image.template.layers[0].kind = "image".to_string();
        image.template.layers[0].shape = None;
        image.template.layers[0].image = Some(json!({"src": "data:,x", "aspect": 1}));
        assert_expand_refused(&project, &image, "visible image layer bar");

        let mut baked = expansion_instance();
        baked.bake = Some(
            serde_json::from_value(json!({
                "mediaId": "m1", "clipId": "c1", "originalTrackId": "trk-gfx",
                "createdTrack": false, "revision": 1
            }))
            .expect("bake JSON must parse"),
        );
        assert_expand_refused(&project, &baked, "expand baked instance");

        let mut keyframed_params = expansion_instance();
        keyframed_params.param_keyframes = Some(
            serde_json::from_value(json!({
                "headline": [{"id": "k1", "time": 0, "value": 1, "easing": "linear"}]
            }))
            .expect("param keyframes JSON must parse"),
        );
        assert_expand_refused(&project, &keyframed_params, "paramKeyframes");

        let mut motion = expansion_instance();
        motion.template.layers[0].motion_in = Some(
            serde_json::from_value(json!({"type": "fade", "delay": 0, "duration": 0.5}))
                .expect("motion JSON must parse"),
        );
        assert_expand_refused(&project, &motion, "motionIn");

        let mut keyframed = expansion_instance();
        keyframed.template.layers[1].keyframes = Some(
            serde_json::from_value(json!([
                {"time": 0, "anchor": "start", "property": "opacity",
                 "value": 1, "easing": "linear"}
            ]))
            .expect("layer keyframes JSON must parse"),
        );
        assert_expand_refused(&project, &keyframed, "keyframes");

        let mut runs = expansion_instance();
        runs.template.layers[1]
            .text
            .as_mut()
            .expect("text payload")
            .runs = Some(json!([{"text": "H"}]));
        assert_expand_refused(&project, &runs, "text runs");

        let mut animated = expansion_instance();
        animated.template.layers[1].text_animation = Some(
            serde_json::from_value(json!({
                "preset": "fade", "inDuration": 0.5, "outDuration": 0.5
            }))
            .expect("text animation JSON must parse"),
        );
        assert_expand_refused(&project, &animated, "textAnimation");
    }

    #[test]
    fn expand_instance_skips_invisible_layers() {
        let project = fixture_project("[]");
        let mut instance = expansion_instance();
        // An invisible svg layer is skipped, not refused (the refusal
        // is for *visible* svg/image layers); the hidden shape layer
        // in the base fixture likewise produces no clip.
        instance.template.layers[2].kind = "svg".to_string();
        instance.template.layers[2].shape = None;
        instance.template.layers[2].svg = Some(json!({
            "svgContent": "<svg/>", "viewBoxWidth": 10, "viewBoxHeight": 10
        }));
        let expansion = expand_instance(&project, &instance).expect("invisible skipped");
        assert_eq!(expansion.member_ids(), ["g1__title", "g1__bar"]);
        assert!(!expansion.member_ids().contains(&"g1__hidden".to_string()));
    }

    #[test]
    fn expand_instance_allows_inert_animation_carriers() {
        // Motion type "none", empty keyframes and empty runs produce
        // no keyframes/clips on web either (expand.ts:320,615-617),
        // so the rest state already matches.
        let project = fixture_project("[]");
        let mut instance = expansion_instance();
        instance.template.layers[0].motion_in = Some(
            serde_json::from_value(json!({"type": "none", "delay": 0, "duration": 0.5}))
                .expect("motion JSON must parse"),
        );
        instance.template.layers[1].keyframes = Some(
            serde_json::from_value(json!([])).expect("empty keyframes JSON must parse"),
        );
        instance.template.layers[1]
            .text
            .as_mut()
            .expect("text payload")
            .runs = Some(json!([]));
        let expansion = expand_instance(&project, &instance).expect("inert carriers expand");
        assert_eq!(expansion.member_ids(), ["g1__title", "g1__bar"]);
    }

    #[test]
    fn re_expand_replaces_members_idempotently() {
        let mut project = fixture_project("[]");
        let instance = expansion_instance();
        project.graphic_instances = Some(vec![instance.clone()]);
        // The fixture already carries stale g1 members (same ids);
        // replacing must remove-then-add, never duplicate.
        let expansion = expand_instance(&project, &instance).expect("expands");

        let removed = replace_instance_members(&mut project, "g1", expansion.clone());
        assert_eq!(removed, ["g1__title", "g1__bar"]);
        let text_ids: Vec<&str> = project
            .text_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|clip| clip.id.as_str())
            .collect();
        assert_eq!(text_ids, ["plain-text", "g1__title"]);
        assert_eq!(
            member_clip_ids(&project, "g1"),
            ["g1__title", "g1__bar"]
        );

        // Second identical apply: same removals, same final arrays.
        let removed_again = replace_instance_members(&mut project, "g1", expansion.clone());
        assert_eq!(removed_again, removed);
        assert_eq!(project.text_clips.as_deref().unwrap_or(&[]).len(), 2);
        assert_eq!(project.shape_clips.as_deref().unwrap_or(&[]).len(), 1);
        assert_eq!(
            project.text_clips.as_deref().unwrap_or(&[])[1],
            expansion.text_clips[0]
        );

        // Deterministic: re-expanding the stored instance is equal.
        assert_eq!(expand_instance_by_id(&project, "g1"), Ok(expansion));
        let err = expand_instance_by_id(&project, "no-such-instance")
            .expect_err("unknown id must refuse");
        assert!(err.contains("no such graphic instance"), "{err}");
    }

    #[test]
    fn remove_and_ungroup_members_follow_web_ownership() {
        // Delete: owned members are removed; a copy carrying the
        // owner metadata under a non-prefixed id survives, as does
        // the other instance's svg member.
        let mut project = fixture_project("[]");
        let mut copy = project.text_clips.as_deref().unwrap_or(&[])[0].clone();
        copy.id = "copy-of-title".to_string();
        project.text_clips.as_mut().expect("text clips").push(copy);
        assert_eq!(member_clip_ids(&project, "g1"), ["g1__title", "g1__bar"]);
        let removed = remove_member_clips(&mut project, "g1");
        assert_eq!(removed, ["g1__title", "g1__bar"]);
        assert!(member_clip_ids(&project, "g1").is_empty());
        let text_ids: Vec<&str> = project
            .text_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|clip| clip.id.as_str())
            .collect();
        assert_eq!(text_ids, ["plain-text", "copy-of-title"]);
        assert_eq!(
            project.svg_clips.as_deref().unwrap_or(&[]).len(),
            1,
            "g2 svg member untouched"
        );

        // Ungroup: clips stay, member metadata keys are released.
        let mut project = fixture_project("[]");
        let released = ungroup_member_clips(&mut project, "g1");
        assert_eq!(released, ["g1__title", "g1__bar"]);
        assert_eq!(project.text_clips.as_deref().unwrap_or(&[]).len(), 2);
        assert_eq!(project.shape_clips.as_deref().unwrap_or(&[]).len(), 1);
        let title = &project.text_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(title.id, "g1__title");
        assert_eq!(title.metadata, None);
        let bar = &project.shape_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(bar.metadata, None);
        assert_eq!(member_count(&project, "g1"), 1, "timeline marker clip is not released");
    }

    #[test]
    fn apply_expand_writes_members_and_refusal_mutates_nothing() {
        // Happy path (T2767): expand -> replace lands the members
        // in the text/shape side arrays (stale fixture members
        // with the same ids removed first), and the outcome
        // counts written/replaced/skipped-visible honestly.
        let mut project = fixture_project("[]");
        project.graphic_instances = Some(vec![expansion_instance()]);
        let outcome = apply_expand_to_project(&mut project, "g1").expect("text/shape expands");
        assert_eq!(outcome.instance_id, "g1");
        assert_eq!(outcome.written_count(), 2);
        assert_eq!(outcome.written_text_count, 1);
        assert_eq!(outcome.written_shape_count, 1);
        assert_eq!(outcome.removed_member_ids, ["g1__title", "g1__bar"]);
        // bar + title visible; the hidden shape layer is neither
        // written nor counted as skipped.
        assert_eq!(outcome.visible_layer_count, 2);
        assert_eq!(outcome.skipped_visible_layer_count, 0);
        assert_eq!(member_clip_ids(&project, "g1"), ["g1__title", "g1__bar"]);
        let text_ids: Vec<&str> = project
            .text_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|clip| clip.id.as_str())
            .collect();
        assert_eq!(text_ids, ["plain-text", "g1__title"]);
        let title = &project.text_clips.as_deref().unwrap_or(&[])[1];
        assert_eq!(title.text, "Hello");
        let shape_ids: Vec<&str> = project
            .shape_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|clip| clip.id.as_str())
            .collect();
        assert_eq!(shape_ids, ["g1__bar"]);

        // A visible layer without a payload is skipped (counted),
        // not refused: making the hidden shape visible with no
        // shape payload writes the same two members, skipped = 1.
        let mut skipped_project = fixture_project("[]");
        let mut skipped_instance = expansion_instance();
        skipped_instance.template.layers[2].visible = true;
        skipped_instance.template.layers[2].shape = None;
        skipped_project.graphic_instances = Some(vec![skipped_instance]);
        let skipped = apply_expand_to_project(&mut skipped_project, "g1")
            .expect("payload-less visible layer is skipped, not refused");
        assert_eq!(skipped.visible_layer_count, 3);
        assert_eq!(skipped.written_count(), 2);
        assert_eq!(skipped.skipped_visible_layer_count, 1);

        // Refusal: a visible svg layer refuses whole, verbatim,
        // and the project is byte-for-byte unmutated (the pure
        // expand runs before any replace step).
        let mut refused_project = fixture_project("[]");
        let mut svg = expansion_instance();
        svg.template.layers[0].kind = "svg".to_string();
        svg.template.layers[0].shape = None;
        svg.template.layers[0].svg = Some(json!({
            "svgContent": "<svg/>", "viewBoxWidth": 10, "viewBoxHeight": 10
        }));
        refused_project.graphic_instances = Some(vec![svg]);
        let before = refused_project.clone();
        let err = apply_expand_to_project(&mut refused_project, "g1")
            .expect_err("visible svg layer must refuse");
        assert!(err.contains("visible svg layer bar"), "{err}");
        assert_eq!(refused_project, before, "refusal must not mutate");

        // Unknown id likewise refuses before any mutation.
        let err = apply_expand_to_project(&mut refused_project, "no-such-instance")
            .expect_err("unknown id must refuse");
        assert!(err.contains("no such graphic instance"), "{err}");
        assert_eq!(refused_project, before, "refusal must not mutate");
    }

    #[test]
    fn apply_delete_and_ungroup_to_project_table() {
        // T2774 pure row-action applies over the two-instance
        // fixture (g1 text+shape members + a timeline marker,
        // g2 svg member, one plain text clip): Delete removes
        // only g1's owned members + the g1 record; Ungroup keeps
        // the clips, releases their member metadata and drops
        // the record; g2 (record and member) is untouched by
        // both. Unknown ids refuse before any mutation.
        let instance_ids = |project: &Project| -> Vec<String> {
            project
                .list_graphic_instances()
                .iter()
                .map(|instance| instance.id.clone())
                .collect()
        };
        let side_ids = |project: &Project| -> (Vec<String>, Vec<String>, Vec<String>) {
            let ids = |clips: Option<&Vec<crate::model::TextClip>>| {
                clips
                    .map(|clips| clips.iter().map(|clip| clip.id.clone()).collect())
                    .unwrap_or_default()
            };
            let shape_ids = project
                .shape_clips
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|clip| clip.id.clone())
                .collect();
            let svg_ids = project
                .svg_clips
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|clip| clip.id.clone())
                .collect();
            (ids(project.text_clips.as_ref()), shape_ids, svg_ids)
        };

        // Delete g1.
        let mut project = two_instances();
        let g2_before = project.get_graphic_instance("g2").expect("g2 record").clone();
        let outcome = apply_delete_to_project(&mut project, "g1").expect("g1 deletes");
        assert_eq!(outcome.instance_id, "g1");
        assert_eq!(outcome.removed_member_ids, ["g1__title", "g1__bar"]);
        assert_eq!(instance_ids(&project), ["g2"]);
        assert_eq!(
            project.get_graphic_instance("g2").expect("g2 kept"),
            &g2_before,
            "other instance record untouched"
        );
        assert!(member_clip_ids(&project, "g1").is_empty());
        assert_eq!(
            side_ids(&project),
            (vec!["plain-text".to_string()], vec![], vec!["g2__logo".to_string()])
        );
        let g2_logo = &project.svg_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(
            metadata_graphic_instance_id(g2_logo.metadata.as_ref()),
            Some("g2"),
            "other instance's member metadata untouched"
        );
        assert_eq!(
            member_count(&project, "g1"),
            1,
            "timeline marker clip is not a removal member and survives Delete"
        );

        // Ungroup g1 (fresh fixture): clips kept, metadata released.
        let mut project = two_instances();
        let g2_before = project.get_graphic_instance("g2").expect("g2 record").clone();
        let outcome = apply_ungroup_to_project(&mut project, "g1").expect("g1 ungroups");
        assert_eq!(outcome.instance_id, "g1");
        assert_eq!(outcome.released_member_ids, ["g1__title", "g1__bar"]);
        assert_eq!(instance_ids(&project), ["g2"]);
        assert_eq!(
            project.get_graphic_instance("g2").expect("g2 kept"),
            &g2_before,
            "other instance record untouched"
        );
        assert_eq!(
            side_ids(&project),
            (
                vec!["g1__title".to_string(), "plain-text".to_string()],
                vec!["g1__bar".to_string()],
                vec!["g2__logo".to_string()],
            ),
            "ungroup keeps every member clip"
        );
        let title = &project.text_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(title.metadata, None, "member metadata released (emptied object -> None)");
        let bar = &project.shape_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(bar.metadata, None, "member metadata released (emptied object -> None)");
        let g2_logo = &project.svg_clips.as_deref().unwrap_or(&[])[0];
        assert_eq!(
            g2_logo.metadata,
            Some(json!({"graphicInstanceId": "g2"})),
            "other instance's member metadata untouched"
        );
        assert!(member_clip_ids(&project, "g1").is_empty());
        assert_eq!(
            member_count(&project, "g1"),
            1,
            "timeline marker clip is not released by Ungroup"
        );

        // Unknown id: both ops refuse by name before mutating
        // anything — even a stray owned-looking clip named for
        // the unknown id survives, because the record check
        // runs first (web parity).
        let mut project = two_instances();
        let mut stray = project.text_clips.as_deref().unwrap_or(&[])[0].clone();
        stray.id = "ghost__title".to_string();
        stray.metadata = Some(json!({"graphicInstanceId": "ghost", "graphicLayerId": "title"}));
        project.text_clips.as_mut().expect("text clips").push(stray);
        let before = project.clone();
        for (label, err) in [
            ("delete", apply_delete_to_project(&mut project, "ghost")
                .expect_err("unknown delete must refuse")),
            ("ungroup", apply_ungroup_to_project(&mut project, "ghost")
                .expect_err("unknown ungroup must refuse")),
        ] {
            assert!(err.contains("no such graphic instance"), "{label}: {err}");
            assert_eq!(project, before, "{label} refusal must not mutate");
        }

        // The row-action enum names its target for every variant
        // (T2823: OpenMaster carries the row instance id too).
        assert_eq!(GraphicRowAction::Expand("g1".to_string()).instance_id(), "g1");
        assert_eq!(GraphicRowAction::Delete("g1".to_string()).instance_id(), "g1");
        assert_eq!(GraphicRowAction::Ungroup("g1".to_string()).instance_id(), "g1");
        assert_eq!(GraphicRowAction::OpenMaster("g1".to_string()).instance_id(), "g1");
    }

    #[test]
    fn render_graphic_instances_smoke() {
        // No menu/UI harness exists for windows (app.rs T2289 note);
        // this is the headless smoke pattern: run the panel body in
        // a bare egui context for the empty state and for real rows.
        // T2767/T2774/T2823: the Expand, Delete and Ungroup
        // buttons are drawn per row when `can_act` (project
        // present), plus Open master on linked rows (both
        // fixture rows link somewhere — `g1` resolves, `g2`'s
        // master is missing but its id is still `Some`), and
        // report a `GraphicRowAction`; with no synthetic
        // pointer input nothing is clicked, so every call
        // returns `None` — the buttons' presence (all drawn
        // side by side) is exercised by drawing them, the
        // clicks themselves are covered by the
        // `apply_*_to_project` tests above.
        let project = two_instances();
        let rows = graphic_instance_rows(&project);
        let ctx = egui::Context::default();
        let mut returns: Vec<Option<GraphicRowAction>> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                returns.push(render_graphic_instances(ui, &rows, true));
                returns.push(render_graphic_instances(ui, &rows, false));
                returns.push(render_graphic_instances(ui, &[], true));
            });
        });
        assert_eq!(returns.len(), 3);
        assert!(
            returns.iter().all(|ret| ret.is_none()),
            "no click input must report no row action: {returns:?}"
        );
    }

    /// `expansion_instance` plus one parameter of every other
    /// coercible type (slider with a range, number with a range,
    /// checkbox, color, font, position, and an unknown type),
    /// for the T2803 set-parameter tests. Only `headline` has a
    /// stored override (`"Hello"`); the rest ride on defaults.
    fn set_param_instance() -> ModelGraphicInstance {
        let mut instance = expansion_instance();
        for raw in [
            json!({"id": "size", "label": "Size", "type": "slider",
                   "defaultValue": 48, "min": 10, "max": 100,
                   "targets": [{"layerId": "title", "property": "fontSize"}]}),
            json!({"id": "count", "label": "Count", "type": "number",
                   "defaultValue": 5, "min": 0, "max": 10,
                   "targets": [{"layerId": "bar", "property": "opacity"}]}),
            json!({"id": "flag", "label": "Flag", "type": "checkbox",
                   "defaultValue": true,
                   "targets": [{"layerId": "title", "property": "visible"}]}),
            json!({"id": "tint", "label": "Tint", "type": "color",
                   "defaultValue": "#00ff88",
                   "targets": [{"layerId": "title", "property": "textColor"}]}),
            json!({"id": "family", "label": "Family", "type": "font",
                   "defaultValue": "Inter",
                   "targets": [{"layerId": "title", "property": "fontFamily"}]}),
            json!({"id": "pos", "label": "Pos", "type": "position",
                   "defaultValue": {"x": 0, "y": 0},
                   "targets": [{"layerId": "title", "property": "position"}]}),
            json!({"id": "mystery", "label": "Mystery", "type": "mystery",
                   "defaultValue": 0,
                   "targets": [{"layerId": "title", "property": "text"}]}),
        ] {
            instance
                .template
                .parameters
                .push(serde_json::from_value(raw).expect("parameter JSON must parse"));
        }
        instance
    }

    fn set_param_project(instance: ModelGraphicInstance) -> Project {
        let mut project = fixture_project("[]");
        project.graphic_instances = Some(vec![instance]);
        project
    }

    fn stored_value(project: &Project, param_id: &str) -> Option<Value> {
        project
            .get_graphic_instance("g1")
            .and_then(|instance| instance.values.get(param_id))
            .cloned()
    }

    #[test]
    fn set_text_parameter_reexpands_members_with_new_text() {
        // T2803 happy path: the coerced value lands in the stored
        // instance's `values`, members are re-expanded with it
        // (stale fixture members replaced, never duplicated),
        // and the outcome reports old (stored override) -> new.
        let mut project = set_param_project(expansion_instance());
        let outcome = set_instance_parameter(
            &mut project,
            "g1",
            "headline",
            &json!("Brand new"),
        )
        .expect("text parameter sets");
        assert_eq!(outcome.old_value, json!("Hello"));
        assert_eq!(outcome.new_value, json!("Brand new"));
        assert_eq!(
            outcome.members_replaced.member_ids(),
            ["g1__title", "g1__bar"]
        );
        assert_eq!(outcome.members_replaced.text_clips[0].text, "Brand new");
        assert_eq!(stored_value(&project, "headline"), Some(json!("Brand new")));
        assert_eq!(member_clip_ids(&project, "g1"), ["g1__title", "g1__bar"]);
        let title = project
            .text_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == "g1__title")
            .expect("re-expanded title member");
        assert_eq!(title.text, "Brand new");
        assert_eq!(project.shape_clips.as_deref().unwrap_or(&[]).len(), 1);

        // With no stored override, `old_value` is the definition
        // default (`"Hi"`), exactly as the listing rule reads.
        let mut fresh_instance = expansion_instance();
        fresh_instance.values.clear();
        let mut fresh = set_param_project(fresh_instance);
        let outcome = set_instance_parameter(&mut fresh, "g1", "headline", &json!("X"))
            .expect("text parameter sets over the default");
        assert_eq!(outcome.old_value, json!("Hi"));
        assert_eq!(outcome.new_value, json!("X"));
    }

    #[test]
    fn set_parameter_coerces_and_clamps_per_type() {
        // Slider clamp to the definition range (web
        // `Math.min(max, Math.max(min, v))`), both ends; the
        // stored/member value is the clamped one, and the
        // second write's `old_value` is the first write.
        let mut project = set_param_project(set_param_instance());
        let outcome =
            set_instance_parameter(&mut project, "g1", "size", &json!(999)).expect("slider sets");
        assert_eq!(outcome.old_value, json!(48));
        assert_eq!(outcome.new_value, json!(100));
        assert_eq!(stored_value(&project, "size"), Some(json!(100)));
        assert_eq!(outcome.members_replaced.text_clips[0].style.font_size, 100.0);
        let outcome =
            set_instance_parameter(&mut project, "g1", "size", &json!(1)).expect("slider sets");
        assert_eq!(outcome.old_value, json!(100));
        assert_eq!(outcome.new_value, json!(10));
        assert_eq!(outcome.members_replaced.text_clips[0].style.font_size, 10.0);

        // Number clamp shares the slider path; the clamped 10
        // then clamps again to 1.0 as the bar's opacity.
        let mut project = set_param_project(set_param_instance());
        let outcome =
            set_instance_parameter(&mut project, "g1", "count", &json!(999)).expect("number sets");
        assert_eq!(outcome.old_value, json!(5));
        assert_eq!(outcome.new_value, json!(10));
        assert_eq!(stored_value(&project, "count"), Some(json!(10)));
        assert_eq!(outcome.members_replaced.shape_clips[0].transform.opacity, 1.0);

        // Checkbox false drives the title's `visible` target:
        // the re-expansion contains only the bar member.
        let mut project = set_param_project(set_param_instance());
        let outcome =
            set_instance_parameter(&mut project, "g1", "flag", &json!(false)).expect("checkbox sets");
        assert_eq!(outcome.old_value, json!(true));
        assert_eq!(outcome.new_value, json!(false));
        assert_eq!(outcome.members_replaced.member_ids(), ["g1__bar"]);

        // Color: surrounding whitespace trimmed by the web
        // coercion; font: carried into the text style verbatim.
        let mut project = set_param_project(set_param_instance());
        let outcome = set_instance_parameter(&mut project, "g1", "tint", &json!("  #FF0000  "))
            .expect("color sets");
        assert_eq!(outcome.new_value, json!("#FF0000"));
        assert_eq!(outcome.members_replaced.text_clips[0].style.color, "#FF0000");
        let outcome =
            set_instance_parameter(&mut project, "g1", "family", &json!("Roboto"))
                .expect("font sets");
        assert_eq!(outcome.new_value, json!("Roboto"));
        assert_eq!(
            outcome.members_replaced.text_clips[0].style.font_family,
            "Roboto"
        );

        // Position: reduced to exactly {x, y} (extra keys
        // dropped by the web coercion) and stored that way.
        let mut project = set_param_project(set_param_instance());
        let outcome = set_instance_parameter(
            &mut project,
            "g1",
            "pos",
            &json!({"x": 100, "y": 200, "z": 9}),
        )
        .expect("position sets");
        assert_eq!(outcome.new_value.get("x").and_then(Value::as_f64), Some(100.0));
        assert_eq!(outcome.new_value.get("y").and_then(Value::as_f64), Some(200.0));
        assert_eq!(outcome.new_value.get("z"), None);
        let stored = stored_value(&project, "pos").expect("stored position");
        assert_eq!(stored, outcome.new_value);

        // Text truncation at the web coercion's 2000 chars.
        let mut project = set_param_project(set_param_instance());
        let long = Value::String("a".repeat(2001));
        let outcome = set_instance_parameter(&mut project, "g1", "headline", &long)
            .expect("long text sets (truncated)");
        assert_eq!(
            outcome.new_value.as_str().map(|s| s.chars().count()),
            Some(2000)
        );
        assert_eq!(
            outcome.members_replaced.text_clips[0].text.chars().count(),
            2000
        );
    }

    #[test]
    fn set_parameter_coercion_rejections_never_mutate() {
        // Every type's web rejection shape (the T2761
        // `coerceParamValue` port returns `None`): wrong JSON
        // type, malformed color/position, empty/over-long font,
        // and an unknown parameter type. Each refusal names the
        // parameter and its type, and the project is untouched.
        let cases: Vec<(&str, Value, &str)> = vec![
            ("headline", json!(42), "text"),
            ("size", json!("big"), "slider"),
            ("size", json!(true), "slider"),
            ("count", Value::Null, "number"),
            ("flag", json!(1), "checkbox"),
            ("tint", json!("red"), "color"),
            ("tint", json!("#zz"), "color"),
            ("family", json!(""), "font"),
            ("family", json!("x".repeat(101)), "font"),
            ("pos", json!({"x": 1}), "position"),
            ("pos", json!({"x": "a", "y": 2}), "position"),
            ("mystery", json!(1), "mystery"),
        ];
        for (param_id, input, param_type) in cases {
            let mut project = set_param_project(set_param_instance());
            let before = project.clone();
            let err = set_instance_parameter(&mut project, "g1", param_id, &input)
                .expect_err("uncoercible value must refuse");
            assert!(
                err.contains(&format!(
                    "value cannot be coerced to {param_type} parameter"
                )),
                "{param_id}: {err}"
            );
            assert!(err.contains(param_id), "{param_id}: {err}");
            assert_eq!(project, before, "{param_id} refusal must not mutate");
        }
    }

    #[test]
    fn set_parameter_unknown_instance_or_param_refuses_without_mutation() {
        let mut project = set_param_project(set_param_instance());
        let before = project.clone();

        let err = set_instance_parameter(&mut project, "ghost", "headline", &json!("X"))
            .expect_err("unknown instance must refuse");
        assert!(err.contains("no such graphic instance"), "{err}");
        assert!(err.contains("ghost"), "{err}");
        assert_eq!(project, before, "unknown-instance refusal must not mutate");

        let err = set_instance_parameter(&mut project, "g1", "nope", &json!("X"))
            .expect_err("unknown parameter must refuse");
        assert!(err.contains("no such parameter"), "{err}");
        assert!(err.contains("nope"), "{err}");
        assert_eq!(project, before, "unknown-parameter refusal must not mutate");
        assert_eq!(stored_value(&project, "headline"), Some(json!("Hello")));
    }

    #[test]
    fn set_parameter_svg_refusal_propagates_without_mutation() {
        // The value coerces fine, but re-expansion refuses the
        // visible svg layer whole: the refusal propagates
        // verbatim and NOTHING was written — neither the
        // `values` map entry nor any member clip (the
        // pre-validate-then-commit atomicity of
        // `set_instance_parameter`).
        let mut svg = expansion_instance();
        svg.template.layers[0].kind = "svg".to_string();
        svg.template.layers[0].shape = None;
        svg.template.layers[0].svg = Some(json!({
            "svgContent": "<svg/>", "viewBoxWidth": 10, "viewBoxHeight": 10
        }));
        let mut project = set_param_project(svg);
        let before = project.clone();
        let err = set_instance_parameter(&mut project, "g1", "headline", &json!("New"))
            .expect_err("visible svg layer must refuse the write-back");
        assert!(err.contains("visible svg layer bar"), "{err}");
        assert_eq!(project, before, "expansion refusal must not mutate");
        assert_eq!(stored_value(&project, "headline"), Some(json!("Hello")));
    }

    #[test]
    fn instance_parameters_listing_shows_override_else_default() {
        // One row per definition, in definition order; the
        // stored override wins for `headline`, the definition
        // default stands where no override exists, and the row
        // carries the full definition for editor bounds.
        let mut instance = set_param_instance();
        let rows = instance_parameters(&instance);
        assert_eq!(rows.len(), 8, "headline + 7 added definitions");
        assert_eq!(rows[0].id, "headline");

        let headline = rows.iter().find(|row| row.id == "headline").expect("headline row");
        assert_eq!(headline.label, "Headline");
        assert_eq!(headline.param_type, "text");
        assert_eq!(headline.current_value, json!("Hello"));
        assert_eq!(headline.definition.default_value, json!("Hi"));

        let size = rows.iter().find(|row| row.id == "size").expect("size row");
        assert_eq!(size.label, "Size");
        assert_eq!(size.param_type, "slider");
        assert_eq!(size.current_value, json!(48), "no override -> default");
        assert_eq!(size.definition.min, Some(10.0));
        assert_eq!(size.definition.max, Some(100.0));
        assert_eq!(size.definition.targets[0].layer_id, "title");
        assert_eq!(size.definition.targets[0].property, "fontSize");

        // A stored override replaces the default in the
        // listing; an unknown `values` id gains no row.
        instance.values.insert("size".to_string(), json!(72));
        instance.values.insert("ghost".to_string(), json!(1));
        let rows = instance_parameters(&instance);
        assert_eq!(rows.len(), 8, "unknown values ids produce no row");
        let size = rows.iter().find(|row| row.id == "size").expect("size row");
        assert_eq!(size.current_value, json!(72));

        // Removing the override falls back to the default again.
        instance.values.remove("headline");
        let rows = instance_parameters(&instance);
        let headline = rows.iter().find(|row| row.id == "headline").expect("headline row");
        assert_eq!(headline.current_value, json!("Hi"));

        // No parameters -> no rows.
        let mut bare = expansion_instance();
        bare.template.parameters.clear();
        assert!(instance_parameters(&bare).is_empty());
    }

    /// `expansion_instance` linked to the fixture master
    /// `lcomp-1`, with the given id/start (values and template
    /// stay the expansion fixture's unless a test mutates them).
    fn linked_sync_instance(id: &str, start: f64) -> ModelGraphicInstance {
        let mut instance = expansion_instance();
        instance.id = id.to_string();
        instance.start_time = start;
        instance.linked_composition_id = Some("lcomp-1".to_string());
        instance
    }

    fn linked_sync_project(instances: Vec<ModelGraphicInstance>) -> Project {
        let mut project = fixture_project("[]");
        project.graphic_instances = Some(instances);
        project
    }

    /// The edited master for the sync tests: the `headline`
    /// default and the title layer's text become `"Brand new"`
    /// and the bar fill becomes green, so default-follow and
    /// member refresh are both observable.
    fn linked_sync_edited_template() -> GraphicTemplate {
        let mut template = expansion_instance().template;
        template.parameters[0].default_value = json!("Brand new");
        template.layers[1]
            .text
            .as_mut()
            .expect("title text payload")
            .text = "Brand new".to_string();
        template.layers[0]
            .shape
            .as_mut()
            .expect("bar shape payload")
            .style = Some(json!({"fill": {"color": "#00ff00"}}));
        template
    }

    #[test]
    fn linked_instances_of_lists_only_matching_instances_in_stored_order() {
        let other = {
            let mut instance = linked_sync_instance("gx", 6.0);
            instance.linked_composition_id = Some("lcomp-other".to_string());
            instance
        };
        let unlinked = {
            let mut instance = linked_sync_instance("g3", 12.0);
            instance.linked_composition_id = None;
            instance
        };
        let project = linked_sync_project(vec![
            linked_sync_instance("g1", 2.0),
            other,
            linked_sync_instance("g2", 10.0),
            unlinked,
        ]);
        assert_eq!(linked_instances_of(&project, "lcomp-1"), ["g1", "g2"]);
        assert_eq!(linked_instances_of(&project, "lcomp-other"), ["gx"]);
        assert!(linked_instances_of(&project, "lcomp-missing").is_empty());
        assert!(linked_instances_of(&project, "").is_empty());
    }

    #[test]
    fn sync_instance_default_follows_and_custom_values_are_kept() {
        let project = fixture_project("[]");
        let edited = linked_sync_edited_template();

        // Customised (`"Hello"` != old default `"Hi"`): kept, and
        // the input instance is untouched (pure).
        let custom = linked_sync_instance("g1", 2.0);
        let before = custom.clone();
        let synced = sync_instance(&edited, &custom);
        assert_eq!(custom, before, "sync_instance must not mutate its input");
        assert_eq!(synced.template, edited);
        assert_eq!(synced.values.get("headline"), Some(&json!("Hello")));
        assert_eq!(synced.id, "g1");
        assert_eq!(synced.start_time, 2.0);
        assert_eq!(synced.linked_composition_id.as_deref(), Some("lcomp-1"));
        let expansion = expand_instance(&project, &synced).expect("synced custom expands");
        assert_eq!(expansion.text_clips[0].text, "Hello");

        // Default-follow: a stored value still equal to the old
        // default, or no stored value at all, reads as the new
        // master default after sync (sparse map: key absent).
        for follower_values in [json!({"headline": "Hi"}), json!({})] {
            let mut follower = linked_sync_instance("g1", 2.0);
            follower.values = serde_json::from_value(follower_values)
                .expect("follower values must parse");
            let synced = sync_instance(&edited, &follower);
            assert_eq!(
                synced.values.get("headline"),
                None,
                "default-following values store absent (= new default)"
            );
            let expansion =
                expand_instance(&project, &synced).expect("synced follower expands");
            assert_eq!(expansion.text_clips[0].text, "Brand new");
        }
    }

    #[test]
    fn sync_instance_drops_removed_stale_and_incompatible_values() {
        // Old template gains `gone` (removed by the edit) and
        // `size` (slider whose max shrinks 100 -> 50); the edit
        // also retypes `headline` text -> number, so the custom
        // string `"Hello"` can no longer coerce.
        let mut instance = linked_sync_instance("g1", 2.0);
        for raw in [
            json!({"id": "gone", "label": "Gone", "type": "number",
                   "defaultValue": 1,
                   "targets": [{"layerId": "bar", "property": "opacity"}]}),
            json!({"id": "size", "label": "Size", "type": "slider",
                   "defaultValue": 48, "min": 10, "max": 100,
                   "targets": [{"layerId": "title", "property": "fontSize"}]}),
        ] {
            instance
                .template
                .parameters
                .push(serde_json::from_value(raw).expect("parameter JSON must parse"));
        }
        instance.values = serde_json::from_value(json!({
            "headline": "Hello", "gone": 9, "ghost": 3, "size": 80
        }))
        .expect("instance values must parse");

        let mut edited = linked_sync_edited_template();
        edited.parameters[0].param_type = "number".to_string();
        edited.parameters[0].default_value = json!(7);
        edited.parameters[0].min = Some(0.0);
        edited.parameters[0].max = Some(10.0);
        edited
            .parameters
            .push(serde_json::from_value(json!({
                "id": "size", "label": "Size", "type": "slider",
                "defaultValue": 48, "min": 10, "max": 50,
                "targets": [{"layerId": "title", "property": "fontSize"}]
            }))
            .expect("parameter JSON must parse"));

        let synced = sync_instance(&edited, &instance);
        assert_eq!(synced.values.get("gone"), None, "removed parameter drops");
        assert_eq!(synced.values.get("ghost"), None, "unknown id drops");
        assert_eq!(
            synced.values.get("headline"),
            None,
            "incompatible custom (string for a number) drops to the master default"
        );
        assert_eq!(
            synced.values.get("size"),
            Some(&json!(50)),
            "compatible custom is kept *coerced* (80 clamped into the shrunk range)"
        );
        let rows = instance_parameters(&synced);
        let headline = rows.iter().find(|row| row.id == "headline").expect("headline row");
        assert_eq!(headline.current_value, json!(7), "dropped -> master default");
    }

    #[test]
    fn sync_instance_new_parameter_is_absent_meaning_default() {
        let mut instance = linked_sync_instance("g1", 2.0);
        instance.values.clear();
        let mut edited = linked_sync_edited_template();
        edited
            .parameters
            .push(serde_json::from_value(json!({
                "id": "fresh", "label": "Fresh", "type": "text",
                "defaultValue": "Fresh",
                "targets": [{"layerId": "title", "property": "text"}]
            }))
            .expect("parameter JSON must parse"));
        let synced = sync_instance(&edited, &instance);
        assert_eq!(synced.values.get("fresh"), None, "new params store absent");
        let rows = instance_parameters(&synced);
        let fresh = rows.iter().find(|row| row.id == "fresh").expect("fresh row");
        assert_eq!(fresh.current_value, json!("Fresh"), "absent reads as the default");
    }

    #[test]
    fn sync_instance_duration_clamp_is_the_protected_floor_only() {
        let edited = linked_sync_edited_template();

        // Author-pinned spans: 0.5 + 0.25 + 0.1 hold = 0.85 floor.
        let mut pinned = edited.clone();
        pinned.intro_duration = Some(0.5);
        pinned.outro_duration = Some(0.25);
        let mut short = linked_sync_instance("g1", 2.0);
        short.duration = 0.4;
        assert!(approx(sync_instance(&pinned, &short).duration, 0.85));
        // A longer duration is kept verbatim — never clamped down
        // to the master's own duration (5s here).
        let mut long = linked_sync_instance("g1", 2.0);
        long.duration = 4.0;
        assert_eq!(sync_instance(&pinned, &long).duration, 4.0);

        // Motion spans extend the floor: in 0.2+0.3, out 0.1+0.4.
        let mut motioned = edited.clone();
        motioned.layers[0].motion_in = Some(
            serde_json::from_value(json!({"type": "fade", "delay": 0.2, "duration": 0.3}))
                .expect("motion JSON must parse"),
        );
        motioned.layers[0].motion_out = Some(
            serde_json::from_value(json!({"type": "slide-left", "delay": 0.1, "duration": 0.4}))
                .expect("motion JSON must parse"),
        );
        let mut short = linked_sync_instance("g1", 2.0);
        short.duration = 0.5;
        assert!(approx(sync_instance(&motioned, &short).duration, 1.1));

        // Raw keyframe anchors and text animation extend it too:
        // intro max(0.3, 0.6), outro max(0.2, 0.1), + 0.1 hold.
        let mut animated = edited.clone();
        animated.layers[1].keyframes = Some(
            serde_json::from_value(json!([
                {"time": 0.3, "anchor": "start", "property": "opacity",
                 "value": 1, "easing": "linear"},
                {"time": -0.2, "anchor": "end", "property": "opacity",
                 "value": 1, "easing": "linear"}
            ]))
            .expect("layer keyframes JSON must parse"),
        );
        animated.layers[1].text_animation = Some(
            serde_json::from_value(json!({
                "preset": "fade", "inDuration": 0.6, "outDuration": 0.1
            }))
            .expect("text animation JSON must parse"),
        );
        let mut short = linked_sync_instance("g1", 2.0);
        short.duration = 0.4;
        assert!(approx(sync_instance(&animated, &short).duration, 0.9));

        // A non-finite instance duration falls back to the
        // master's duration (web `finite(duration, template.duration)`).
        let mut fallback = edited.clone();
        fallback.duration = 3.0;
        let mut broken = linked_sync_instance("g1", 2.0);
        broken.duration = f64::NAN;
        assert_eq!(sync_instance(&fallback, &broken).duration, 3.0);
    }

    #[test]
    fn sync_instance_prunes_param_keyframes_to_keyframable_survivors() {
        // Web `isKeyframableParameter` (expand.ts:481-487):
        // number/slider only, non-empty targets, every property
        // in {opacity, rotation, x, y}.
        let typed = set_param_instance();
        let keyframable = |param_id: &str| {
            let parameter = typed
                .template
                .parameters
                .iter()
                .find(|parameter| parameter.id == param_id)
                .expect("parameter exists");
            is_keyframable_parameter(parameter)
        };
        assert!(!keyframable("headline"), "text is not keyframable");
        assert!(!keyframable("size"), "slider -> fontSize is not keyframable");
        assert!(!keyframable("flag"), "checkbox is not keyframable");
        assert!(!keyframable("tint"), "color is not keyframable");
        assert!(!keyframable("family"), "font is not keyframable");
        assert!(!keyframable("pos"), "position is not keyframable");
        assert!(keyframable("count"), "number -> opacity is keyframable");

        let mut instance = linked_sync_instance("g1", 2.0);
        for raw in [
            json!({"id": "size", "label": "Size", "type": "slider",
                   "defaultValue": 48, "min": 10, "max": 100,
                   "targets": [{"layerId": "title", "property": "fontSize"}]}),
            json!({"id": "barOpacity", "label": "Bar opacity", "type": "number",
                   "defaultValue": 1, "min": 0, "max": 1,
                   "targets": [{"layerId": "bar", "property": "opacity"}]}),
            json!({"id": "emptyKeys", "label": "Empty", "type": "number",
                   "defaultValue": 0,
                   "targets": [{"layerId": "title", "property": "rotation"}]}),
            json!({"id": "gone", "label": "Gone", "type": "number",
                   "defaultValue": 0,
                   "targets": [{"layerId": "bar", "property": "opacity"}]}),
        ] {
            instance
                .template
                .parameters
                .push(serde_json::from_value(raw).expect("parameter JSON must parse"));
        }
        instance.param_keyframes = Some(
            serde_json::from_value(json!({
                "headline": [{"id": "k-head", "time": 0, "value": 1, "easing": "linear"}],
                "size": [{"id": "k-size", "time": 0, "value": 72, "easing": "linear"}],
                "barOpacity": [{"id": "k-bar", "time": 1, "value": 0.5, "easing": "linear"}],
                "emptyKeys": [],
                "gone": [{"id": "k-gone", "time": 0, "value": 1, "easing": "linear"}]
            }))
            .expect("param keyframes JSON must parse"),
        );
        // The edit removes `gone`; everything else survives as a definition.
        let mut edited = instance.template.clone();
        edited.parameters.retain(|parameter| parameter.id != "gone");

        let synced = sync_instance(&edited, &instance);
        let kept = synced.param_keyframes.as_ref().expect("one survivor");
        let kept_ids: Vec<&str> = kept.keys().map(|id| id.as_str()).collect();
        assert_eq!(
            kept_ids, ["barOpacity"],
            "text + fontSize-slider + empty + removed params all prune"
        );
        assert_eq!(kept["barOpacity"].len(), 1);
        assert_eq!(kept["barOpacity"][0].id, "k-bar");
        assert_eq!(kept["barOpacity"][0].value, 0.5);

        // When nothing survives, the carrier reads back as None
        // (web returns `undefined`, linked-comps.ts:263).
        let mut bare = instance.clone();
        bare.param_keyframes = Some(
            serde_json::from_value(json!({
                "headline": [{"id": "k-head", "time": 0, "value": 1, "easing": "linear"}]
            }))
            .expect("param keyframes JSON must parse"),
        );
        assert_eq!(sync_instance(&edited, &bare).param_keyframes, None);
    }

    #[test]
    fn sync_all_replaces_master_and_reexpands_every_linked_instance() {
        let customised = linked_sync_instance("g1", 2.0); // headline "Hello"
        let mut follower = linked_sync_instance("g2", 10.0);
        follower.values.clear();
        let mut project = linked_sync_project(vec![customised, follower]);
        let edited = linked_sync_edited_template();

        let synced_ids = sync_all_linked_instances(&mut project, "lcomp-1", &edited)
            .expect("both instances sync");
        assert_eq!(synced_ids, ["g1", "g2"]);

        // Master template replaced; name/revision untouched by
        // this slice (no revision protocol — see fn docs).
        let master = project
            .get_linked_composition("lcomp-1")
            .expect("fixture master");
        assert_eq!(master.template, edited);
        assert_eq!(master.name, "Master title");
        assert_eq!(master.revision, 2, "fixture revision; this fn does not bump");

        // Records synced: custom kept on g1, default-follow on g2.
        let g1 = project.get_graphic_instance("g1").expect("g1 record");
        assert_eq!(g1.template, edited);
        assert_eq!(g1.values.get("headline"), Some(&json!("Hello")));
        assert_eq!(g1.duration, 4.0);
        let g2 = project.get_graphic_instance("g2").expect("g2 record");
        assert_eq!(g2.template, edited);
        assert_eq!(g2.values.get("headline"), None);

        // Members refreshed in place: stale fixture members
        // replaced (never duplicated), edited content visible.
        assert_eq!(member_clip_ids(&project, "g1"), ["g1__title", "g1__bar"]);
        assert_eq!(member_clip_ids(&project, "g2"), ["g2__title", "g2__bar"]);
        let text_of = |id: &str| {
            project
                .text_clips
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .find(|clip| clip.id == id)
                .map(|clip| clip.text.clone())
        };
        assert_eq!(text_of("g1__title").as_deref(), Some("Hello"));
        assert_eq!(text_of("g2__title").as_deref(), Some("Brand new"));
        let bar = project
            .shape_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == "g1__bar")
            .expect("re-expanded bar member");
        assert_eq!(
            bar.style.get("fill").and_then(|fill| fill.get("color")),
            Some(&json!("#00ff00"))
        );
    }

    #[test]
    fn sync_all_second_instance_svg_refusal_leaves_first_untouched() {
        // One template for both instances, so the difference is
        // per-instance: g1 customises the `showLogo` checkbox to
        // false (svg layer invisible after parameters -> skipped,
        // expands fine), g2 rides the default true (visible svg
        // layer -> whole-sync refusal). g1 is processed first, so
        // an untouched g1 + master proves the atomicity.
        let mut template = expansion_instance().template;
        template.layers[2].id = "logo".to_string();
        template.layers[2].kind = "svg".to_string();
        template.layers[2].shape = None;
        template.layers[2].svg = Some(json!({
            "svgContent": "<svg/>", "viewBoxWidth": 10, "viewBoxHeight": 10
        }));
        template
            .parameters
            .push(serde_json::from_value(json!({
                "id": "showLogo", "label": "Show logo", "type": "checkbox",
                "defaultValue": true,
                "targets": [{"layerId": "logo", "property": "visible"}]
            }))
            .expect("parameter JSON must parse"));

        let mut first = linked_sync_instance("g1", 2.0);
        first.template = template.clone();
        first.values.insert("showLogo".to_string(), json!(false));
        let mut second = linked_sync_instance("g2", 10.0);
        second.template = template.clone();
        second.values.clear();

        let mut project = linked_sync_project(vec![first, second]);
        let before = project.clone();
        let err = sync_all_linked_instances(&mut project, "lcomp-1", &template)
            .expect_err("visible svg layer on the second instance must refuse");
        assert!(err.contains("g2"), "{err}");
        assert!(err.contains("visible svg layer logo"), "{err}");
        assert_eq!(project, before, "atomic refusal must not mutate anything");
    }

    #[test]
    fn sync_all_refuses_baked_instance_whole_and_names_it() {
        // Documented divergence (fn docs): web syncs a baked
        // instance and lets its bake go stale; native expansion
        // refuses baked instances, so the whole sync refuses,
        // naming the baked instance, with zero mutation.
        let mut baked = linked_sync_instance("g2", 10.0);
        baked.bake = Some(
            serde_json::from_value(json!({
                "mediaId": "m1", "clipId": "c1", "originalTrackId": "trk-gfx",
                "createdTrack": false, "revision": 1
            }))
            .expect("bake JSON must parse"),
        );
        let mut project =
            linked_sync_project(vec![linked_sync_instance("g1", 2.0), baked]);
        let edited = linked_sync_edited_template();
        let before = project.clone();
        let err = sync_all_linked_instances(&mut project, "lcomp-1", &edited)
            .expect_err("a baked linked instance must refuse the whole sync");
        assert!(err.contains("g2"), "{err}");
        assert!(err.contains("baked"), "{err}");
        assert_eq!(project, before, "baked refusal must not mutate anything");
    }

    #[test]
    fn sync_all_unknown_master_and_zero_instances() {
        let edited = linked_sync_edited_template();

        // Unknown master: web's refusal string, zero mutation.
        let mut project = linked_sync_project(vec![linked_sync_instance("g1", 2.0)]);
        let before = project.clone();
        let err = sync_all_linked_instances(&mut project, "lcomp-nope", &edited)
            .expect_err("unknown master must refuse");
        assert!(err.contains("lcomp-nope"), "{err}");
        assert!(err.contains("That composition no longer exists."), "{err}");
        assert_eq!(project, before);

        // Master with no linked instances: the template is still
        // replaced (web's empty loop) and the id list is empty.
        let mut unlinked = linked_sync_instance("g9", 0.0);
        unlinked.linked_composition_id = None;
        let mut project = linked_sync_project(vec![unlinked]);
        let synced_ids = sync_all_linked_instances(&mut project, "lcomp-1", &edited)
            .expect("zero linked instances still syncs the master");
        assert!(synced_ids.is_empty());
        assert_eq!(
            project
                .get_linked_composition("lcomp-1")
                .expect("fixture master")
                .template,
            edited
        );
    }
}
