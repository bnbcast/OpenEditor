//! Markers panel prototype (T551): sorted marker list, click-to-seek,
//! add-at-playhead (clamped to the timeline duration), delete-selected,
//! and label editing.
//!
//! The view model is [`MarkerView`] (`time_sec`/`label`/`color`);
//! [`crate::model::Marker`] is the persistence model. Mapping is
//! field-for-field on those three fields (`time`/`label`/`color`);
//! everything else on `Marker` (id, duration, comment, kind, author,
//! status, replies, `created_at`, `extra`, ...) is preserved by
//! [`MarkerView::apply_to_model`], which overwrites only the three view
//! fields on a clone of an existing marker. [`MarkerView::to_model`]
//! mints a fresh marker with a placeholder empty id — at the persistence
//! boundary prefer `to_model_with_id` or `apply_to_model` so ids and the
//! unmapped fields are not lost.
//!
//! Web-parity defaults (`apps/web/src/components/editor/MarkersPanel.tsx`,
//! `apps/web/src/services/marker-commands.ts`): a marker added at the
//! playhead gets label `Marker {count + 1}` (see
//! [`default_label_for_count`]) and [`DEFAULT_MARKER_COLOR`] (the first of
//! the web `MARKER_COLORS` palette); clicking a row seeks to the marker's
//! time (web `seekToMarker` is `max(0, time)`; here the seek is
//! additionally clamped to a known timeline duration — see
//! [`clamp_time_sec`]); sorting is by time, stable for ties (core
//! `sortMarkers` in `packages/core/src/editing/marker-nav.ts`).
//!
//! Wire-up (integrator owns transport): hold a [`MarkersPanelState`] and
//! call [`render_markers_panel`] each frame; it returns `Some(time_sec)`
//! when a marker row was clicked, for the caller to apply to the playhead:
//!
//! ```ignore
//! egui::SidePanel::right("markers_panel").show(ctx, |ui| {
//!     if let Some(seek_sec) = markers::render_markers_panel(
//!         ui,
//!         &mut self.markers_panel,
//!         self.transport.playhead_sec,
//!         self.transport.duration_sec,
//!     ) {
//!         self.transport.playhead_sec = seek_sec;
//!     }
//! });
//! ```
//!
//! Times are `f64` seconds throughout, matching `model::Marker` and
//! `preview::TransportState`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use egui::Ui;
use serde::{Deserialize, Serialize};

use crate::model;

/// Colour of a marker added from the panel: the first entry of the web
/// `MARKER_COLORS` palette (`DEFAULT_MARKER_COLOR` in
/// `apps/web/src/services/marker-commands.ts`).
pub const DEFAULT_MARKER_COLOR: &str = "#3b82f6";

/// Prefix of the label given to a marker added from the panel when no
/// draft label was typed (followed by the 1-based marker count).
pub const DEFAULT_NEW_MARKER_LABEL_PREFIX: &str = "Marker";

/// Alias matching the default-label prefix naming in the web commands.
pub const DEFAULT_MARKER_LABEL_PREFIX: &str = DEFAULT_NEW_MARKER_LABEL_PREFIX;

/// Label given to a marker added at the playhead with no draft label:
/// `"Marker {existing_count + 1}"` (the web `addMarkerAtPlayhead` rule;
/// like the web, it can repeat a label after deletions). Pure.
pub fn default_label_for_count(existing_count: usize) -> String {
    format!("{DEFAULT_NEW_MARKER_LABEL_PREFIX} {}", existing_count + 1)
}

/// Same sanitize rule as `preview.rs::sanitize_sec`: non-finite or negative
/// times become `0.0`.
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Clamp `time_sec` to `[0.0, duration_sec]`; the upper bound applies only
/// when `duration_sec` is finite and positive (i.e. the timeline duration
/// is known), mirroring `transport.rs::clamp_time`. NaN and `-inf` become
/// `0.0`; `+inf` becomes the duration (or `0.0` when it is unknown, which
/// sanitizes to `0.0`). Pure.
pub fn clamp_time_sec(time_sec: f64, duration_sec: f64) -> f64 {
    let duration = sanitize_sec(duration_sec);
    let clamped = if time_sec.is_nan() || time_sec == f64::NEG_INFINITY {
        0.0
    } else if time_sec == f64::INFINITY {
        duration
    } else {
        time_sec.max(0.0)
    };
    if duration > 0.0 {
        clamped.min(duration)
    } else {
        clamped
    }
}

// ---------------------------------------------------------------------------
// View model + model conversion
// ---------------------------------------------------------------------------

/// One timeline marker as shown/edited by the panel. Field-for-field
/// mirror of the subset of [`model::Marker`] the panel edits; see the
/// module docs for how the remaining model fields survive a round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerView {
    pub time_sec: f64,
    pub label: String,
    pub color: String,
}

impl MarkerView {
    /// Faithful constructor: fields are stored as given (no sanitizing),
    /// so a view built from a model value converts back unchanged. Use
    /// [`make_marker_at_playhead`] for playhead-based creation, which
    /// clamps the time into the timeline.
    pub fn new(time_sec: f64, label: impl Into<String>, color: impl Into<String>) -> Self {
        Self {
            time_sec,
            label: label.into(),
            color: color.into(),
        }
    }

    /// View from a persistence-model marker (copies the three panel fields).
    pub fn from_model(marker: &model::Marker) -> Self {
        Self {
            time_sec: marker.time,
            label: marker.label.clone(),
            color: marker.color.clone(),
        }
    }

    /// Fresh persistence-model marker for this marker with a placeholder
    /// empty `id` and all optional fields empty. Prefer
    /// [`Self::to_model_with_id`] (new marker) or [`Self::apply_to_model`]
    /// (editing an existing marker) at the persistence boundary.
    pub fn to_model(&self) -> model::Marker {
        self.to_model_with_id(String::new())
    }

    /// Fresh persistence-model marker for this marker under `id`; all
    /// optional fields empty, `extra` empty.
    pub fn to_model_with_id(&self, id: impl Into<String>) -> model::Marker {
        model::Marker {
            id: id.into(),
            time: self.time_sec,
            label: self.label.clone(),
            color: self.color.clone(),
            duration: None,
            comment: None,
            kind: None,
            author: None,
            status: None,
            replies: None,
            created_at: None,
            extra: BTreeMap::new(),
        }
    }

    /// Clone `base` with the three panel fields overwritten from this view.
    /// Every other field of `base` (id, duration, comment, kind, author,
    /// status, replies, `created_at`, `extra`, ...) is preserved, so
    /// `view.apply_to_model(original) == original` whenever the view came
    /// from `original` via [`Self::from_model`] and was not edited.
    pub fn apply_to_model(&self, base: &model::Marker) -> model::Marker {
        let mut marker = base.clone();
        marker.time = self.time_sec;
        marker.label = self.label.clone();
        marker.color = self.color.clone();
        marker
    }

    /// Playhead position a click on this marker seeks to: its (sanitized)
    /// time. Pure.
    pub fn seek_target(&self) -> f64 {
        seek_target(self)
    }

    /// Seek target additionally clamped to `duration_sec` (see
    /// [`clamp_time_sec`]). Pure.
    pub fn seek_target_clamped(&self, duration_sec: f64) -> f64 {
        seek_target_clamped(self, duration_sec)
    }

    /// `"mm:ss.s"` label for the marker's time, using
    /// `preview::format_timecode`.
    pub fn timecode(&self) -> String {
        crate::preview::format_timecode(self.time_sec)
    }
}

impl From<&model::Marker> for MarkerView {
    fn from(marker: &model::Marker) -> Self {
        Self::from_model(marker)
    }
}

impl From<model::Marker> for MarkerView {
    fn from(marker: model::Marker) -> Self {
        Self::from_model(&marker)
    }
}

impl From<&MarkerView> for model::Marker {
    /// Same placeholder-id semantics as [`MarkerView::to_model`].
    fn from(view: &MarkerView) -> Self {
        view.to_model()
    }
}

impl From<MarkerView> for model::Marker {
    /// Same placeholder-id semantics as [`MarkerView::to_model`].
    fn from(view: MarkerView) -> Self {
        view.to_model()
    }
}

/// Views for a slice of persistence-model markers, in slice order. Pure.
pub fn views_from_model(markers: &[model::Marker]) -> Vec<MarkerView> {
    markers.iter().map(MarkerView::from_model).collect()
}

// ---------------------------------------------------------------------------
// Pure helpers: seek, sort, add-at-playhead clamping, delete
// ---------------------------------------------------------------------------

/// Playhead position a click on `marker` seeks to: its (sanitized) time.
/// Pure.
pub fn seek_target(marker: &MarkerView) -> f64 {
    sanitize_sec(marker.time_sec)
}

/// Seek target for `marker` additionally clamped to the known timeline
/// `duration_sec` (see [`clamp_time_sec`]). Pure.
pub fn seek_target_clamped(marker: &MarkerView, duration_sec: f64) -> f64 {
    clamp_time_sec(marker.time_sec, duration_sec)
}

/// Sort markers by `time_sec` ascending (stable for equal times; non-finite
/// times compare equal and keep their relative order).
pub fn sort_markers(markers: &mut [MarkerView]) {
    markers.sort_by(|a, b| {
        a.time_sec
            .partial_cmp(&b.time_sec)
            .unwrap_or(Ordering::Equal)
    });
}

/// A sorted copy of `markers` (see [`sort_markers`]); the input is left
/// untouched. Pure.
pub fn sorted_markers(markers: &[MarkerView]) -> Vec<MarkerView> {
    let mut sorted = markers.to_vec();
    sort_markers(&mut sorted);
    sorted
}

/// Pure placement for a new marker at the playhead: `playhead_sec` clamped
/// to `[0, duration_sec]` (see [`clamp_time_sec`]), with the given
/// label/color stored as-is.
pub fn make_marker_at_playhead(
    playhead_sec: f64,
    duration_sec: f64,
    label: impl Into<String>,
    color: impl Into<String>,
) -> MarkerView {
    MarkerView {
        time_sec: clamp_time_sec(playhead_sec, duration_sec),
        label: label.into(),
        color: color.into(),
    }
}

/// Like [`make_marker_at_playhead`] but with [`DEFAULT_MARKER_COLOR`].
pub fn make_marker_at_playhead_with_label(
    playhead_sec: f64,
    duration_sec: f64,
    label: impl Into<String>,
) -> MarkerView {
    make_marker_at_playhead(playhead_sec, duration_sec, label, DEFAULT_MARKER_COLOR)
}

/// Add-at-playhead workflow entry point: create a marker at the playhead
/// (time clamped to `duration_sec` via [`make_marker_at_playhead`]) with
/// the default label ([`default_label_for_count`] of the current count)
/// and [`DEFAULT_MARKER_COLOR`], insert it into `markers` keeping the list
/// sorted by time, and return it.
pub fn add_marker_at_playhead(
    markers: &mut Vec<MarkerView>,
    playhead_sec: f64,
    duration_sec: f64,
) -> MarkerView {
    let label = default_label_for_count(markers.len());
    add_marker_at_playhead_with_label(markers, playhead_sec, duration_sec, label)
}

/// Like [`add_marker_at_playhead`] but with a caller-supplied label; a
/// blank (empty/whitespace-only) label falls back to the default label
/// for the current count.
pub fn add_marker_at_playhead_with_label(
    markers: &mut Vec<MarkerView>,
    playhead_sec: f64,
    duration_sec: f64,
    label: impl Into<String>,
) -> MarkerView {
    let label = label.into();
    let label = if label.trim().is_empty() {
        default_label_for_count(markers.len())
    } else {
        label
    };
    let marker = make_marker_at_playhead_with_label(playhead_sec, duration_sec, label);
    markers.push(marker.clone());
    sort_markers(markers);
    marker
}

/// Remove the marker at `index`, returning it; `None` (list unchanged) when
/// `index` is out of bounds. Pure list operation — selection adjustment
/// lives on [`MarkersPanelState::delete_selected`].
pub fn delete_marker(markers: &mut Vec<MarkerView>, index: usize) -> Option<MarkerView> {
    if index < markers.len() {
        Some(markers.remove(index))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the markers panel prototype: the marker list, the selected
/// marker index, and the draft label for the add-at-playhead row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MarkersPanelState {
    pub markers: Vec<MarkerView>,
    /// Index into `markers` of the selected marker, if any (always in
    /// bounds after every mutating method on this type).
    pub selected: Option<usize>,
    /// Draft label for the next added marker; blank falls back to
    /// [`default_label_for_count`]. Cleared after a successful add.
    pub draft_label: String,
}

impl MarkersPanelState {
    /// Panel state seeded from persistence-model markers (converted via
    /// [`views_from_model`] and sorted by time).
    pub fn from_model(markers: &[model::Marker]) -> Self {
        let mut views = views_from_model(markers);
        sort_markers(&mut views);
        Self {
            markers: views,
            selected: None,
            draft_label: String::new(),
        }
    }

    /// The selected marker, if the selection is in bounds.
    pub fn selected_marker(&self) -> Option<&MarkerView> {
        self.selected.and_then(|idx| self.markers.get(idx))
    }

    /// Select `index` (out-of-bounds clears the selection) and return the
    /// seek target for that marker row. Pure state update — applying the
    /// seek to the transport is the caller's job.
    pub fn click_marker(&mut self, index: usize) -> Option<f64> {
        match self.markers.get(index) {
            Some(marker) => {
                let target = marker.seek_target();
                self.selected = Some(index);
                Some(target)
            }
            None => {
                self.selected = None;
                None
            }
        }
    }

    /// Like [`Self::click_marker`] but the returned seek target is clamped
    /// to the known timeline `duration_sec` (see [`clamp_time_sec`]).
    pub fn click_marker_clamped(&mut self, index: usize, duration_sec: f64) -> Option<f64> {
        match self.markers.get(index) {
            Some(marker) => {
                let target = marker.seek_target_clamped(duration_sec);
                self.selected = Some(index);
                Some(target)
            }
            None => {
                self.selected = None;
                None
            }
        }
    }

    /// Seek target for the marker at `index` without changing the
    /// selection; `None` when out of bounds.
    pub fn seek_target_for_marker(&self, index: usize) -> Option<f64> {
        self.markers.get(index).map(seek_target)
    }

    /// Replace the selected marker's label (the panel's edit field writes
    /// straight into the marker). Returns `false` when nothing valid is
    /// selected.
    pub fn update_selected_label(&mut self, label: impl Into<String>) -> bool {
        match self.selected.and_then(|idx| self.markers.get_mut(idx)) {
            Some(marker) => {
                marker.label = label.into();
                true
            }
            None => false,
        }
    }

    /// Add a marker at the playhead using `draft_label` (or
    /// [`default_label_for_count`] when blank), time clamped to
    /// `duration_sec` via [`add_marker_at_playhead_with_label`]; the new
    /// marker becomes the selection and the draft is cleared. Returns the
    /// new marker.
    pub fn add_marker_at_playhead(&mut self, playhead_sec: f64, duration_sec: f64) -> MarkerView {
        let label = self.draft_label.clone();
        let marker = add_marker_at_playhead_with_label(
            &mut self.markers,
            playhead_sec,
            duration_sec,
            label,
        );
        self.draft_label.clear();
        self.selected = self.markers.iter().position(|existing| existing == &marker);
        marker
    }

    /// Delete the selected marker and return it (`None` when nothing valid
    /// is selected). Selection moves to the marker that took the deleted
    /// marker's index, or to the new last marker, or `None` when the list
    /// is empty.
    pub fn delete_selected(&mut self) -> Option<MarkerView> {
        let idx = self.selected.filter(|idx| *idx < self.markers.len())?;
        let removed = delete_marker(&mut self.markers, idx)?;
        self.selected = if self.markers.is_empty() {
            None
        } else if idx < self.markers.len() {
            Some(idx)
        } else {
            Some(self.markers.len() - 1)
        };
        Some(removed)
    }

    /// Sort the marker list by time (see [`sort_markers`]), keeping the
    /// selection on the same marker (matched by value); a stale selection
    /// is dropped.
    pub fn sort_markers(&mut self) {
        let selected_view = self.selected_marker().cloned();
        sort_markers(&mut self.markers);
        self.selected = match selected_view {
            Some(view) => self.markers.iter().position(|existing| *existing == view),
            None => None,
        };
    }

    /// Render the panel into `ui`; see [`render_markers_panel`].
    pub fn ui(&mut self, ui: &mut Ui, playhead_sec: f64, duration_sec: f64) -> Option<f64> {
        render_markers_panel(ui, self, playhead_sec, duration_sec)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the markers panel: draft + "Add marker at playhead" row, the
/// sorted marker list (timecode + label + color; clicking a row selects
/// it), and — for the selected marker — a label edit field plus
/// "Delete marker".
///
/// `playhead_sec`/`duration_sec` are the current transport playhead and
/// timeline duration, used by the add button (clamped via
/// [`clamp_time_sec`]) and to clamp the seek target returned on a row
/// click. Returns `Some(time_sec)` when a marker row was clicked this
/// frame: the seek target the caller should apply to the playhead.
pub fn render_markers_panel(
    ui: &mut Ui,
    state: &mut MarkersPanelState,
    playhead_sec: f64,
    duration_sec: f64,
) -> Option<f64> {
    let mut seek_target: Option<f64> = None;

    // The list is always shown (and kept) sorted by time.
    state.sort_markers();

    ui.heading("Markers");

    // Add-at-playhead row.
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.draft_label).hint_text("New marker label"),
        );
        if ui.button("Add marker at playhead").clicked() {
            state.add_marker_at_playhead(playhead_sec, duration_sec);
        }
    });

    // Marker list: click selects the marker and yields its seek target.
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if state.markers.is_empty() {
                ui.label("No markers");
            }
            for idx in 0..state.markers.len() {
                let (label, is_selected) = {
                    let marker = &state.markers[idx];
                    let text = if marker.label.trim().is_empty() {
                        "<untitled>"
                    } else {
                        marker.label.as_str()
                    };
                    let color_suffix = if marker.color.is_empty() {
                        String::new()
                    } else {
                        format!("  {}", marker.color)
                    };
                    (
                        format!("{}  {}{}", marker.timecode(), text, color_suffix),
                        state.selected == Some(idx),
                    )
                };
                if ui.selectable_label(is_selected, label).clicked() {
                    seek_target = state.click_marker_clamped(idx, duration_sec);
                }
            }
        });

    // Selected-marker editor + delete.
    match state.selected.filter(|idx| *idx < state.markers.len()) {
        Some(idx) => {
            ui.label("Selected marker");
            ui.add(egui::TextEdit::singleline(&mut state.markers[idx].label));
            if ui.button("Delete marker").clicked() {
                state.delete_selected();
            }
        }
        None => {
            state.selected = None;
            ui.label("Select a marker to edit");
        }
    }

    seek_target
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn view(time_sec: f64, label: &str, color: &str) -> MarkerView {
        MarkerView::new(time_sec, label, color)
    }

    fn model_marker() -> model::Marker {
        let mut extra: Map<String, serde_json::Value> = Map::new();
        extra.insert(
            "reviewNote".to_string(),
            serde_json::Value::String("keep me".to_string()),
        );
        model::Marker {
            id: "m-1".to_string(),
            time: 2.5,
            label: "Intro".to_string(),
            color: "#ef4444".to_string(),
            duration: Some(1.25),
            comment: Some("check audio".to_string()),
            kind: Some("chapter".to_string()),
            author: Some("Ada".to_string()),
            status: Some("open".to_string()),
            replies: Some(vec![model::ReviewReply {
                id: "r-1".to_string(),
                author: "Bo".to_string(),
                text: "looks good".to_string(),
                created_at: 42,
                extra: Map::new(),
            }]),
            created_at: Some(123),
            extra,
        }
    }

    // -- conversion round trips --------------------------------------------

    #[test]
    fn conversion_roundtrip_model_view_model_preserves_unmapped_fields() {
        let original = model_marker();
        let view = MarkerView::from_model(&original);
        assert_eq!(view.time_sec, 2.5);
        assert_eq!(view.label, "Intro");
        assert_eq!(view.color, "#ef4444");

        // Applying the (unedited) view back onto the original restores it
        // exactly, including id/duration/comment/kind/review fields the
        // view does not carry.
        let restored = view.apply_to_model(&original);
        assert_eq!(restored, original);
    }

    #[test]
    fn conversion_roundtrip_view_model_view() {
        let view = view(4.0, "Middle", "#22c55e");
        let model = view.to_model_with_id("m-9");
        assert_eq!(model.id, "m-9");
        assert_eq!(model.time, 4.0);
        assert_eq!(model.label, "Middle");
        assert_eq!(model.color, "#22c55e");
        assert_eq!(model.duration, None);
        assert_eq!(model.comment, None);
        assert_eq!(model.kind, None);
        assert!(model.extra.is_empty());
        assert_eq!(MarkerView::from_model(&model), view);
        // Through-clone trait conversions agree; `to_model` uses a
        // placeholder empty id.
        assert_eq!(MarkerView::from(model.clone()), view);
        assert_eq!(model::Marker::from(view.clone()).id, "");
        assert_eq!(MarkerView::from_model(&model::Marker::from(&view)), view);
    }

    #[test]
    fn conversion_edited_view_overwrites_only_panel_fields() {
        let original = model_marker();
        let mut view = MarkerView::from_model(&original);
        view.time_sec = 9.0;
        view.label = "Edited".to_string();
        view.color = "#facc15".to_string();
        let edited = view.apply_to_model(&original);
        assert_eq!(edited.time, 9.0);
        assert_eq!(edited.label, "Edited");
        assert_eq!(edited.color, "#facc15");
        // Untouched model fields survive the edit.
        assert_eq!(edited.id, original.id);
        assert_eq!(edited.duration, original.duration);
        assert_eq!(edited.comment, original.comment);
        assert_eq!(edited.kind, original.kind);
        assert_eq!(edited.author, original.author);
        assert_eq!(edited.status, original.status);
        assert_eq!(edited.replies, original.replies);
        assert_eq!(edited.created_at, original.created_at);
        assert_eq!(edited.extra, original.extra);
    }

    #[test]
    fn views_from_model_preserves_slice_order() {
        let mut late = model_marker();
        late.id = "m-2".to_string();
        late.time = 20.0;
        late.label = "Late".to_string();
        let views = views_from_model(&[late, model_marker()]);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].label, "Late", "slice order, not sorted");
        assert_eq!(views[1].time_sec, 2.5);
    }

    // -- sorting -------------------------------------------------------------

    #[test]
    fn sort_markers_orders_by_time_stably() {
        let mut markers = vec![
            view(10.0, "later", "#111111"),
            view(2.0, "first-at-2", "#222222"),
            view(2.0, "second-at-2", "#333333"),
            view(0.0, "start", "#444444"),
        ];
        sort_markers(&mut markers);
        let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["start", "first-at-2", "second-at-2", "later"]);

        // `sorted_markers` does not mutate its input.
        let input = vec![view(3.0, "b", ""), view(1.0, "a", "")];
        let sorted = sorted_markers(&input);
        assert_eq!(sorted[0].label, "a");
        assert_eq!(input[0].label, "b");
    }

    // -- add at playhead: duration clamp + default label/color -------------

    #[test]
    fn clamp_time_sec_clamps_to_duration_and_sanitizes() {
        assert_eq!(clamp_time_sec(15.0, 10.0), 10.0, "past the end clamps");
        assert_eq!(clamp_time_sec(5.0, 10.0), 5.0, "inside is unchanged");
        assert_eq!(clamp_time_sec(10.0, 10.0), 10.0, "exactly at the end");
        assert_eq!(clamp_time_sec(-3.0, 10.0), 0.0, "negative clamps to 0");
        assert_eq!(clamp_time_sec(f64::NAN, 10.0), 0.0);
        assert_eq!(clamp_time_sec(f64::NEG_INFINITY, 10.0), 0.0);
        assert_eq!(clamp_time_sec(f64::INFINITY, 10.0), 10.0);
        // Unknown duration (not finite/positive): no upper clamp — same
        // rule as `transport::clamp_time`.
        assert_eq!(clamp_time_sec(5.0, 0.0), 5.0);
        assert_eq!(clamp_time_sec(5.0, -1.0), 5.0);
        assert_eq!(clamp_time_sec(5.0, f64::NAN), 5.0);
        assert_eq!(clamp_time_sec(f64::INFINITY, 0.0), 0.0);
    }

    #[test]
    fn add_at_playhead_clamps_time_to_duration() {
        let mut markers = vec![view(1.0, "early", "#111111")];
        let added = add_marker_at_playhead(&mut markers, 15.0, 10.0);
        assert_eq!(added.time_sec, 10.0, "playhead past the end clamps");
        assert_eq!(markers.len(), 2);
        assert_eq!(markers[1], added, "inserted in time order");

        let negative = make_marker_at_playhead(-2.0, 10.0, "x", "#000000");
        assert_eq!(negative.time_sec, 0.0);
        let inside = make_marker_at_playhead(4.5, 10.0, "x", "#000000");
        assert_eq!(inside.time_sec, 4.5);
    }

    #[test]
    fn add_at_playhead_uses_default_label_and_color() {
        assert_eq!(default_label_for_count(0), "Marker 1");
        assert_eq!(default_label_for_count(2), "Marker 3");
        assert_eq!(DEFAULT_MARKER_COLOR, "#3b82f6");

        let mut markers: Vec<MarkerView> = Vec::new();
        let first = add_marker_at_playhead(&mut markers, 1.0, 60.0);
        assert_eq!(first.label, "Marker 1");
        assert_eq!(first.color, DEFAULT_MARKER_COLOR);

        let second = add_marker_at_playhead(&mut markers, 2.0, 60.0);
        assert_eq!(second.label, "Marker 2");
        assert_eq!(markers.len(), 2);
    }

    #[test]
    fn add_at_playhead_with_label_blank_falls_back_to_default() {
        let mut markers = vec![view(0.0, "existing", "#111111")];
        let blank = add_marker_at_playhead_with_label(&mut markers, 1.0, 60.0, "  ");
        assert_eq!(blank.label, "Marker 2");

        let named = add_marker_at_playhead_with_label(&mut markers, 3.0, 60.0, "Chapter 2");
        assert_eq!(named.label, "Chapter 2");
        assert_eq!(named.color, DEFAULT_MARKER_COLOR);
    }

    // -- seek on marker click ------------------------------------------------

    #[test]
    fn seek_targets_sanitize_and_clamp() {
        let marker = view(12.5, "hi", "#111111");
        assert_eq!(seek_target(&marker), 12.5);
        assert_eq!(marker.seek_target(), 12.5);
        assert_eq!(marker.seek_target_clamped(10.0), 10.0);
        assert_eq!(seek_target_clamped(&marker, 20.0), 12.5);

        for bad in [-5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(view(bad, "x", "").seek_target(), 0.0, "{bad}");
        }
    }

    // -- panel state: add / edit / delete ------------------------------------

    #[test]
    fn state_add_at_playhead_inserts_sorted_selects_and_clears_draft() {
        let mut state = MarkersPanelState {
            markers: vec![view(10.0, "later", "#111111")],
            draft_label: "Intro".to_string(),
            ..MarkersPanelState::default()
        };
        let added = state.add_marker_at_playhead(2.0, 60.0);
        assert_eq!(added.time_sec, 2.0);
        assert_eq!(added.label, "Intro");
        assert_eq!(added.color, DEFAULT_MARKER_COLOR);
        assert_eq!(state.markers.len(), 2);
        assert_eq!(state.markers[0], added, "inserted in time order");
        assert_eq!(state.selected, Some(0));
        assert!(state.draft_label.is_empty());
    }

    #[test]
    fn state_add_at_playhead_blank_draft_uses_default_label_and_clamps() {
        let mut state = MarkersPanelState::default();
        let added = state.add_marker_at_playhead(99.0, 30.0);
        assert_eq!(added.time_sec, 30.0, "clamped to the duration");
        assert_eq!(added.label, "Marker 1");
        assert_eq!(state.markers.len(), 1);
        assert_eq!(state.selected, Some(0));
    }

    #[test]
    fn state_click_edit_and_delete_selected_adjust_selection() {
        let mut state = MarkersPanelState {
            markers: vec![
                view(0.0, "a", "#111111"),
                view(5.0, "b", "#222222"),
                view(10.0, "c", "#333333"),
            ],
            ..MarkersPanelState::default()
        };
        assert_eq!(state.click_marker(1), Some(5.0));
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.seek_target_for_marker(2), Some(10.0));
        assert_eq!(state.click_marker_clamped(2, 8.0), Some(8.0));
        assert_eq!(state.selected, Some(2));
        // Out-of-bounds click yields no seek and clears the selection.
        assert_eq!(state.click_marker(99), None);
        assert_eq!(state.selected, None);

        state.selected = Some(1);
        assert!(state.update_selected_label("b-edited"));
        assert_eq!(state.markers[1].label, "b-edited");

        // Delete middle: selection lands on the marker that shifted into idx 1.
        let removed = state.delete_selected().expect("selected marker removed");
        assert_eq!(removed.label, "b-edited");
        assert_eq!(state.markers.len(), 2);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("c"));

        // Delete last element: selection falls back to the new last marker.
        let removed = state.delete_selected().expect("selected marker removed");
        assert_eq!(removed.label, "c");
        assert_eq!(state.selected, Some(0));

        // Delete the only remaining marker: selection clears; further
        // deletes/edits no-op.
        assert!(state.delete_selected().is_some());
        assert_eq!(state.selected, None);
        assert!(state.delete_selected().is_none());
        assert!(!state.update_selected_label("nope"));
    }

    #[test]
    fn state_from_model_converts_and_sorts() {
        let mut late = model_marker();
        late.id = "m-2".to_string();
        late.time = 20.0;
        late.label = "Late".to_string();
        let state = MarkersPanelState::from_model(&[late, model_marker()]);
        assert_eq!(state.markers.len(), 2);
        assert_eq!(state.markers[0].time_sec, 2.5);
        assert_eq!(state.markers[1].label, "Late");
        assert_eq!(state.selected, None);
    }

    #[test]
    fn state_sort_markers_keeps_selection_on_same_marker() {
        let mut state = MarkersPanelState {
            markers: vec![
                view(10.0, "later", "#111111"),
                view(0.0, "earlier", "#222222"),
            ],
            selected: Some(0),
            ..MarkersPanelState::default()
        };
        state.sort_markers();
        assert_eq!(state.markers[0].label, "earlier");
        assert_eq!(state.selected, Some(1), "selection followed its marker");
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("later"));
    }

    // -- timecode label -------------------------------------------------------

    #[test]
    fn timecode_formats_marker_time() {
        assert_eq!(view(65.5, "hi", "").timecode(), "01:05.5");
        assert_eq!(view(0.0, "hi", "").timecode(), "00:00.0");
    }
}
