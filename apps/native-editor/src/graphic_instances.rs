//! Graphics window (T2758, audit T2753 slice (a)): a read-only list
//! of the project's placed graphic instances, derived purely from
//! the typed carriers in `crate::model`.
//!
//! Scope honesty: this is slice (a) only — a list, not a preview and
//! not an editor. There is deliberately no expansion (instance ->
//! ordinary text/shape/svg clips), no parameter editing and no
//! instance ops here; those are later slices (T2753 §3 (b)/(c)) and
//! must not be read into this module. Nothing in this file mutates
//! a project, a clip, dirty state or undo state.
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
//! reading of "member clips present in the file".

use crate::model::{GraphicInstance, Project};
use serde_json::Value;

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
/// what this read-only window can show — instances arrive from a
/// saved (web-authored) project; inserting/editing graphics is not
/// offered here, so no insert affordance is promised. Pure.
pub fn empty_graphic_instances_guidance() -> &'static str {
    "No graphic instances in this project. Graphic instances saved in the project file will appear here (read-only list)."
}

/// Render the read-only Graphics list (T2758 slice (a)): one block
/// per instance — name, template (with category and parameter
/// count), track, start/duration, member presence
/// (`n/N layers`), and linked state — or
/// [`empty_graphic_instances_guidance`] when there are none. No
/// buttons, no editing: clicking nothing here mutates anything.
pub fn render_graphic_instances(ui: &mut egui::Ui, rows: &[GraphicInstanceRow]) {
    if rows.is_empty() {
        ui.add(egui::Label::new(empty_graphic_instances_guidance()).wrap());
        return;
    }
    ui.label("Read-only list of placed graphic instances.");
    ui.add_space(4.0);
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
        ui.separator();
    }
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
        assert!(guidance.contains("read-only"), "{guidance}");
    }

    #[test]
    fn render_graphic_instances_smoke() {
        // No menu/UI harness exists for windows (app.rs T2289 note);
        // this is the headless smoke pattern: run the panel body in
        // a bare egui context for the empty state and for real rows.
        let project = two_instances();
        let rows = graphic_instance_rows(&project);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_graphic_instances(ui, &rows);
                render_graphic_instances(ui, &[]);
            });
        });
    }
}
