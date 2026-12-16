//! Markers panel prototype (T551): sorted marker list, click-to-seek,
//! add-at-playhead (clamped to the timeline duration), delete-selected,
//! and label editing.
//!
//! The view model is [`MarkerView`] (`id`/`time_sec`/`label`/`color`);
//! [`crate::model::Marker`] is the persistence model. `id` is identity
//! only (the match key on apply); the editable mapping is on
//! `time`/`label`/`color`. Everything else on `Marker` (duration,
//! comment, kind, author, status, replies, `created_at`, `extra`, ...)
//! is preserved by [`MarkerView::apply_to_model`], which overwrites
//! only the three edited fields on a clone of an existing marker, and
//! by [`apply_markers_to_project`] at slice/project level: match by id
//! (first wins), clone-existing-then-overwrite for matched markers,
//! empty/unknown ids mint fresh ids (see [`crate::project_io::fresh_id`]), and
//! wholesale replacement in panel order — model markers absent from
//! the panel list are deleted. [`markers_snapshot_from_project`] is
//! the inverse snapshot (model order, ids carried, no sorting).
//! [`MarkerView::to_model`] preserves the view's `id` (`""` for new
//! views) but is still lossy for the unmapped fields — at the
//! persistence boundary prefer `apply_markers_to_project`,
//! `apply_to_model`, or `to_model_with_id` so those fields are not lost.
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
//!
//! JSON snapshot ([`markers_to_json`] / [`markers_from_json`]): a
//! pretty JSON array of `{id, time_sec, label, color}` objects — the
//! actual [`MarkerView`] field names, with `time_sec` kept verbatim
//! (deliberately *not* translated to `model::Marker`'s wire name
//! `time`, to avoid translation loss on a snapshot round trip; this is
//! a view snapshot, not the model wire format). All four view fields
//! cross this boundary verbatim (no trimming/sanitizing/sorting);
//! `label` is also the T1852 note text (see [`set_marker_note`]).
//!
//! Beat markers (migration 3.4.12 partial): the cadence list operated on
//! below is the persistence type [`model::TimelineBeatMarker`] (aliased
//! as [`BeatMarker`]; `Timeline.beat_markers` is
//! `Option<Vec<TimelineBeatMarker>>`). That type has
//! `time`/`strength`/`index`/`is_downbeat` — no `id` and no `label` —
//! so beat operations mint no fresh id (there is no id field to mint
//! one into; `crate::project_io::fresh_id` is not used for beats) and
//! `index` carries the generated sequence identity instead. See
//! [`add_beat_at`], [`remove_beat_at`], [`sort_beats`], [`beats_are_sorted`],
//! [`beats_from_times`], and [`render_beat_markers_section`].
//!
//! Automatic detection (pure core only): [`detect_beats`] ports the web
//! `BeatDetectionEngine` algorithm (RMS-energy onset envelope, adaptive
//! threshold peak picking, interval-histogram tempo voting, phase-aligned
//! beat grid — see the detection section below for exact cites and the
//! deliberate silence/tone deviations). It operates on already-decoded
//! mono `f32` samples; decoding a file and writing
//! `Timeline.beat_markers` / `Timeline.beat_analysis` is the app worker's
//! job and is *not* done in this module.
//!
//! Beat snap (T2788 pure core): [`snap_time_to_nearest_beat`] finds the
//! nearest stored beat within a sanitized window in the beats' own
//! (file-relative, see above) domain, while [`beat_target_times`] /
//! [`resolve_snap_target`] transform beats to timeline times at the
//! consumer (`timeline_start + (beat.time - in_point)`). Wiring those
//! targets into timeline move/trim/blade drags is the integrator's
//! (STOP-report T2788); no timeline/app code changes in this slice.
//!
//! Beat-sync planner (T2794 pure core, T2785 audit slice B):
//! [`calculate_synced_timings`] ports the web live
//! `BeatSyncEngine.calculateSyncedTimings` +
//! `getSubdividedBeats` math onto [`BeatSyncConfig`] /
//! [`BeatSyncClipInput`] inputs and already-timeline-domain beat times,
//! returning [`SyncedTiming`]s for a numeric preview
//! ([`format_beat_sync_preview`]). It writes nothing: the markers-window
//! preview UI and the bulk move+trim apply are the integrator's
//! (STOP-report T2794), as is transforming stored beats into the
//! timeline domain via [`beat_target_times`] (see the planner docs for
//! the exact adapted math and deviations).
//!
//! Panel Clips scope (T3089, T3054 audit S4 panel-side only): the
//! Sequence/Clips tabs ([`MarkersPanelScope`], held on
//! [`MarkersPanelState::scope`]) switch [`render_markers_panel`]
//! between the sequence list and the flattened clip+master list
//! ([`render_clip_markers_panel`] / the panel-local rows snapshot in
//! `MarkersPanelState::clip_rows`). Seek works through the panel's
//! existing return channel in both scopes; clip-row selection is
//! key-based ([`ClipMarkerRowKey`], because master rows repeat once
//! per clip instance). Rename/delete in Clips scope mutate only the
//! panel-local rows snapshot and record a pending
//! [`ClipMarkersPanelOutcome`] (`pending_clip_rename` /
//! `pending_clip_delete`, drained via
//! [`MarkersPanelState::take_pending_clip_outcome`]) — mirroring the
//! sequence panel, whose vec is mutated in place and detected by the
//! app's snapshot-compare write-back. Applying that outcome to the
//! typed model (`Clip.markers` / `MediaItem.markers`, with undo) is
//! the app integrator's job and is *not* done here (STOP-report
//! T3089: seed `clip_rows` per frame from [`flatten_clip_markers`]
//! in `markers_window`, drain the pending outcome beside
//! `write_back_markers_if_changed`, and route it through a
//! `set_clip_markers`-style typed write).
//!
//! Clip markers (T3060 S1 pure core; T3054 audit §3.2): the
//! source↔timeline mapping ([`source_to_timeline_time`] /
//! [`timeline_to_source_time`] / [`source_time_for_timeline_marker`]),
//! [`resolve_clip_markers`] / [`flatten_clip_markers`], the covering-clip
//! rule [`clip_for_marker_at`], and new-marker defaults
//! ([`make_clip_marker`]) port web
//! `packages/core/src/editing/clip-markers.ts:24-92` (constant-speed only,
//! decision D4 — speed keyframes/freeze frames are not modelled; see the
//! clip-marker section below for exact cites and the deliberate
//! degenerate-range / non-finite deviations). This section is pure and
//! writes nothing: the add-op + undo, timeline ticks and panel Clips
//! scope are later slices (S2–S4) and own all `Clip.markers` writes.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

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

/// Validated time for the sorted-list operations ([`add_marker`] /
/// [`move_marker`] / [`markers_between`]): `Some` (normalized through
/// [`sanitize_sec`], so `-0.0` becomes `0.0`) only when `sec` is finite
/// and `>= 0.0`; non-finite or negative input is rejected (`None`) rather
/// than silently coerced to `0.0`.
fn valid_time_sec(sec: f64) -> Option<f64> {
    if sec.is_finite() && sec >= 0.0 {
        Some(sanitize_sec(sec))
    } else {
        None
    }
}

/// Sanitize a marker color: a valid `#rrggbb` / `rrggbb` hex value
/// (validated by [`crate::collab::color32_from_hex`], surrounding
/// whitespace tolerated) is normalized to lowercase `#rrggbb`; anything
/// else (short/long forms, non-hex text, empty) falls back to
/// [`DEFAULT_MARKER_COLOR`].
fn sanitize_marker_color(color: &str) -> String {
    let trimmed = color.trim();
    if crate::collab::color32_from_hex(trimmed).is_some() {
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        format!("#{}", hex.to_ascii_lowercase())
    } else {
        DEFAULT_MARKER_COLOR.to_string()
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

/// One timeline marker as shown/edited by the panel. `id` is the
/// identity/match key (mirroring `model::Marker::id`); the remaining
/// fields field-for-field mirror the subset of [`model::Marker`] the
/// panel edits. See the module docs for how the remaining model
/// fields survive a round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerView {
    /// Model marker id; `""` is the canonical new/unmatched sentinel
    /// (panel-created views; a fresh id is minted only at the
    /// persistence boundary, see [`apply_markers_to_project`]).
    /// `#[serde(default)]` so views serialized before this field
    /// existed still load, as `""`.
    #[serde(default)]
    pub id: String,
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
            id: String::new(),
            time_sec,
            label: label.into(),
            color: color.into(),
        }
    }

    /// Like [`Self::new`] but with an explicit `id` (e.g. copied from a
    /// model marker). Fields are stored as given (no sanitizing).
    pub fn new_with_id(
        id: impl Into<String>,
        time_sec: f64,
        label: impl Into<String>,
        color: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            time_sec,
            label: label.into(),
            color: color.into(),
        }
    }

    /// View from a persistence-model marker (copies `id` and the three
    /// panel fields).
    pub fn from_model(marker: &model::Marker) -> Self {
        Self {
            id: marker.id.clone(),
            time_sec: marker.time,
            label: marker.label.clone(),
            color: marker.color.clone(),
        }
    }

    /// Fresh persistence-model marker for this marker, preserving this
    /// view's `id` (`""` for new views) and all optional fields empty.
    /// Prefer [`Self::to_model_with_id`] (new marker, minted id),
    /// [`Self::apply_to_model`] (editing an existing marker), or
    /// [`apply_markers_to_project`] (whole panel list) at the
    /// persistence boundary so ids and the unmapped fields are not lost.
    pub fn to_model(&self) -> model::Marker {
        self.to_model_with_id(self.id.clone())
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
    /// Same semantics as [`MarkerView::to_model`] (preserves the view id).
    fn from(view: &MarkerView) -> Self {
        view.to_model()
    }
}

impl From<MarkerView> for model::Marker {
    /// Same semantics as [`MarkerView::to_model`] (preserves the view id).
    fn from(view: MarkerView) -> Self {
        view.to_model()
    }
}

/// Views for a slice of persistence-model markers, in slice order. Pure.
pub fn views_from_model(markers: &[model::Marker]) -> Vec<MarkerView> {
    markers.iter().map(MarkerView::from_model).collect()
}

/// Snapshot of `project.timeline.markers` as panel views, in model
/// (slice) order — the inverse of [`apply_markers_to_project`]. Ids are
/// carried; no sorting happens here (cf.
/// [`MarkersPanelState::from_model`], which sorts for display). Pure.
pub fn markers_snapshot_from_project(project: &model::Project) -> Vec<MarkerView> {
    views_from_model(&project.timeline.markers)
}

/// Replace `project.timeline.markers` with `markers`, in panel order
/// (wholesale replacement; never sorted here — sorting is the panel's
/// job). Model markers absent from `markers` are deleted.
///
/// Matching is by `id`, first wins on both sides:
///
/// - a view whose non-empty `id` matches a model marker overwrites
///   only `time`/`label`/`color` on a clone of that marker (see
///   [`MarkerView::apply_to_model`]), preserving `id`, `duration`,
///   `comment`, `kind`, `author`, `status`, `replies`, `created_at`
///   and `extra` verbatim. A second view with an already-consumed
///   matched id is skipped; duplicate model ids resolve to the first
///   occurrence. Legacy model markers with `id == ""` are never
///   matched (empty view id means "new") and are dropped.
/// - a view with an empty or unknown `id` is a new marker: a fresh id
///   is minted via [`crate::project_io::fresh_id`] with the `"marker"`
///   prefix (collision-guarded below; a supplied-but-unknown id is
///   not trusted/preserved) and the marker is built fresh with all
///   optional fields empty. Duplicate unmatched ids each mint a
///   distinct fresh id (count preserved).
///
/// Time is validated first via `valid_time_sec` (T780): a view with a
/// non-finite or negative time is skipped entirely and consumes
/// nothing (a later valid view with the same id can still match; the
/// skipped view's model counterpart, if any, is dropped), and `-0.0`
/// is normalized to `0.0`. `label`/`color` are overwritten verbatim
/// (deliberately not sanitized here; panel add paths already
/// trim/sanitize). Infallible; touches only `project.timeline.markers`
/// (`modified_at` etc. are the caller's job).
pub fn apply_markers_to_project(project: &mut model::Project, markers: &[MarkerView]) {
    // First-wins id index over existing markers; "" ids excluded
    // (empty view id means "new", never a match).
    let mut by_id: HashMap<&str, &model::Marker> = HashMap::new();
    for existing in &project.timeline.markers {
        if !existing.id.is_empty() {
            by_id.entry(existing.id.as_str()).or_insert(existing);
        }
    }
    let mut consumed: HashSet<String> = HashSet::new();
    let mut result: Vec<model::Marker> = Vec::with_capacity(markers.len());
    for view in markers {
        // T780 validation first: invalid times skip + consume nothing.
        let Some(time_sec) = valid_time_sec(view.time_sec) else {
            continue;
        };
        let mut view = view.clone();
        view.time_sec = time_sec; // normalize -0.0 -> 0.0 (valid_time_sec)
        match by_id.get(view.id.as_str()) {
            Some(base) if consumed.insert(view.id.clone()) => {
                result.push(view.apply_to_model(base));
            }
            Some(_) => continue, // duplicate view id: first wins
            None => {
                // New: empty id, or unknown/stale id — always mint.
                let mut id = crate::project_io::fresh_id("marker");
                while by_id.contains_key(id.as_str()) || consumed.contains(&id) {
                    id = crate::project_io::fresh_id("marker");
                }
                consumed.insert(id.clone());
                result.push(view.to_model_with_id(id));
            }
        }
    }
    project.timeline.markers = result;
}

// ---------------------------------------------------------------------------
// JSON snapshot: manual {id, time_sec, label, color} objects
// ---------------------------------------------------------------------------

/// Serialize `markers` as a pretty JSON array of
/// `{id, time_sec, label, color}` objects, in slice order (no sorting;
/// call [`sort_markers`] first if a sorted export is wanted).
///
/// This is a manual snapshot of [`MarkerView`] (built with
/// `serde_json::json!`, no derived wire struct): the keys are the
/// actual view field names. In particular `time_sec` is kept verbatim
/// — deliberately *not* translated to `model::Marker`'s wire name
/// `time` — to avoid translation loss on a snapshot round trip; this
/// is not the model wire format (convert through
/// [`MarkerView::from_model`] / [`MarkerView::apply_to_model`] for
/// that). `label` is also the T1852 note text (see
/// [`set_marker_note`]: the note helpers operate on `label`, there is
/// no dedicated note field), so notes round trip through `label`.
///
/// Fields are emitted verbatim as stored: no trimming/sanitizing
/// happens on export (and none on import, see [`markers_from_json`]),
/// so `markers_from_json(&markers_to_json(markers))` is exactly
/// `markers` for every marker with a valid time (finite, `>= 0.0` —
/// the `valid_time_sec` rule; `-0.0` normalizes to `0.0` on import).
/// A non-finite `time_sec` serializes as JSON `null` (the `json!`
/// macro cannot represent it as a serde_json number) and is therefore
/// dropped on import, as is a negative time. Infallible:
/// serialization of strings/floats cannot fail here; an
/// (unreachable) error falls back to `"[]"`.
pub fn markers_to_json(markers: &[MarkerView]) -> String {
    let entries: Vec<serde_json::Value> = markers
        .iter()
        .map(|marker| {
            serde_json::json!({
                "id": marker.id.as_str(),
                "time_sec": marker.time_sec,
                "label": marker.label.as_str(),
                "color": marker.color.as_str(),
            })
        })
        .collect();
    serde_json::to_string_pretty(&entries).unwrap_or_else(|_| "[]".to_string())
}

/// Parse a [`MarkerView`] snapshot from JSON (see [`markers_to_json`]
/// for the shape), tolerantly per item; equivalent to
/// [`markers_from_json_with_report`] with the skipped count discarded.
///
/// The top level must be a bare array:
/// `[{"id": "m-1", "time_sec": 1.5, "label": "Intro", "color": "#ef4444"}]`.
/// `Err` is returned *only* for malformed JSON or a non-array top
/// level (including a wrapped `{"markers": [...]}` object — that
/// shape is not a snapshot); individually invalid entries inside the
/// array are skipped, not errors (see
/// [`markers_from_json_with_report`] for the per-entry rules). Input
/// order is preserved (no sorting).
pub fn markers_from_json(text: &str) -> Result<Vec<MarkerView>, String> {
    Ok(markers_from_json_with_report(text)?.0)
}

/// Result of [`markers_from_json_with_report`]: the imported
/// markers and the number of skipped entries.
pub type MarkersJsonReport = (Vec<MarkerView>, usize);

/// Like [`markers_from_json`], but also returns the number of skipped
/// entries: `Ok((markers, skipped))`.
///
/// Per-item tolerant import (input order preserved, never sorted):
///
/// - the entry must be a JSON object, otherwise it is skipped;
/// - `time_sec` (kept verbatim from the view field; the model wire
///   name `time` is *not* recognized) must be a JSON number passing
///   `valid_time_sec` — finite and `>= 0.0`, normalized so `-0.0`
///   becomes `0.0`; a missing, non-number, negative, or non-finite
///   `time_sec` skips the entry (this is the only per-field cause of
///   skipping);
/// - `id`/`label`/`color`: a present string is taken verbatim (no
///   trimming, no color sanitizing, no default label — so a valid
///   marker snapshot round trips exactly, including a blank label or
///   a non-canonical color); a missing/`null`/non-string value
///   defaults to `""` rather than skipping the entry. `label` is also
///   the T1852 note text (see [`set_marker_note`]).
///
/// Any other keys are ignored. `Err` only for malformed JSON or a
/// non-array top level.
pub fn markers_from_json_with_report(
    text: &str,
) -> Result<MarkersJsonReport, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|err| format!("invalid markers JSON: {err}"))?;
    let array = value.as_array().ok_or_else(|| {
        "invalid markers JSON: expected a top-level array".to_string()
    })?;
    let mut markers: Vec<MarkerView> = Vec::new();
    let mut skipped: usize = 0;
    for entry in array {
        match marker_view_from_json_value(entry) {
            Some(marker) => markers.push(marker),
            None => skipped += 1,
        }
    }
    Ok((markers, skipped))
}

/// One snapshot entry → [`MarkerView`], or `None` when the entry must
/// be skipped (see [`markers_from_json_with_report`]): only a missing/
/// invalid `time_sec` (or a non-object entry) skips.
fn marker_view_from_json_value(entry: &serde_json::Value) -> Option<MarkerView> {
    let object = entry.as_object()?;
    let time_sec = valid_time_sec(object.get("time_sec")?.as_f64()?)?;
    Some(MarkerView {
        id: json_string_field_or_empty(object, "id"),
        time_sec,
        label: json_string_field_or_empty(object, "label"),
        color: json_string_field_or_empty(object, "color"),
    })
}

/// Snapshot string field: the value verbatim when it is a JSON
/// string, else `""` (missing/`null`/non-string).
fn json_string_field_or_empty(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> String {
    match object.get(key) {
        Some(serde_json::Value::String(raw)) => raw.clone(),
        _ => String::new(),
    }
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
        id: String::new(),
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
// Sorted list operations: add / remove / move / rename / range query
// ---------------------------------------------------------------------------

/// Add a marker to `markers`, keeping the list sorted by `time_sec`, and
/// return the new marker's index.
///
/// Validation/normalization:
/// - `time_sec` must be finite and `>= 0.0` (see `valid_time_sec`);
///   otherwise `None` is returned and `markers` is left unchanged.
/// - `label` is trimmed; a blank label falls back to
///   [`default_label_for_count`] of the current count (e.g. `"Marker 1"`),
///   matching [`add_marker_at_playhead_with_label`].
/// - `color` is sanitized to lowercase `#rrggbb` (bare `rrggbb` accepted);
///   invalid values fall back to [`DEFAULT_MARKER_COLOR`]
///   (`sanitize_marker_color`).
///
/// Insertion is stable for equal times: the new marker lands *after* any
/// existing markers at the same time. The list is sorted first
/// ([`sort_markers`]), so the result is sorted even if the input was not.
pub fn add_marker(
    markers: &mut Vec<MarkerView>,
    time_sec: f64,
    label: &str,
    color: &str,
) -> Option<usize> {
    let time_sec = valid_time_sec(time_sec)?;
    let trimmed = label.trim();
    let label = if trimmed.is_empty() {
        default_label_for_count(markers.len())
    } else {
        trimmed.to_string()
    };
    let marker = MarkerView {
        id: String::new(),
        time_sec,
        label,
        color: sanitize_marker_color(color),
    };
    sort_markers(markers);
    let index = markers
        .iter()
        .position(|existing| existing.time_sec > time_sec)
        .unwrap_or(markers.len());
    markers.insert(index, marker);
    Some(index)
}

/// Remove the marker at `index`, returning it; `None` (list unchanged) when
/// `index` is out of bounds. The [`MarkersPanelState`] wrapper
/// ([`MarkersPanelState::remove_marker_at`]) additionally adjusts the
/// selection; this free operation is the pure list operation (the same
/// removal as [`delete_marker`]).
pub fn remove_marker_at(markers: &mut Vec<MarkerView>, index: usize) -> Option<MarkerView> {
    delete_marker(markers, index)
}

/// Move the marker at `index` to `new_time_sec`, re-sorting the list, and
/// return the marker's new index. Placement at the new time is stable for
/// equals: the moved marker lands *after* any other markers already at
/// `new_time_sec` (as in [`add_marker`]).
///
/// Returns `None` (list unchanged) when `index` is out of bounds or
/// `new_time_sec` is not finite/`>= 0.0` (see `valid_time_sec`).
pub fn move_marker(
    markers: &mut Vec<MarkerView>,
    index: usize,
    new_time_sec: f64,
) -> Option<usize> {
    let new_time_sec = valid_time_sec(new_time_sec)?;
    if index >= markers.len() {
        return None;
    }
    let mut marker = markers.remove(index);
    marker.time_sec = new_time_sec;
    sort_markers(markers);
    let new_index = markers
        .iter()
        .position(|existing| existing.time_sec > new_time_sec)
        .unwrap_or(markers.len());
    markers.insert(new_index, marker);
    Some(new_index)
}

/// Rename the marker at `index` to `label` (stored trimmed) and return
/// `true`. A blank (empty/whitespace-only) label is rejected and an
/// out-of-bounds `index` fails: both return `false` with the list
/// unchanged. (Unlike [`add_marker`], a blank rename never falls back to
/// a default label.)
pub fn rename_marker(markers: &mut Vec<MarkerView>, index: usize, label: &str) -> bool {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return false;
    }
    match markers.get_mut(index) {
        Some(marker) => {
            marker.label = trimmed.to_string();
            true
        }
        None => false,
    }
}

/// Set the note text of the marker at `index`, returning `true`.
///
/// `MarkerView` has no dedicated note/comment field — its only
/// free-text field is `label` (see the struct docs: `model::Marker`'s
/// `comment` is deliberately not mirrored onto the view), so these
/// note helpers operate on `label` and no new field is added. The
/// note is stored trimmed (interior whitespace preserved verbatim);
/// unlike [`rename_marker`], a blank note is not rejected — it is
/// stored as `""` (the same state [`clear_marker_note`] produces). An
/// out-of-bounds `index` returns `false` with the slice unchanged.
pub fn set_marker_note(markers: &mut [MarkerView], index: usize, note: &str) -> bool {
    match markers.get_mut(index) {
        Some(marker) => {
            marker.label = note.trim().to_string();
            true
        }
        None => false,
    }
}

/// The note text of the marker at `index` (its `label` — see
/// [`set_marker_note`]), or `None` when `index` is out of bounds.
/// Pure.
pub fn marker_note(markers: &[MarkerView], index: usize) -> Option<&str> {
    markers.get(index).map(|marker| marker.label.as_str())
}

/// Clear the note text of the marker at `index` (its `label` — see
/// [`set_marker_note`]), setting it to `""`, and return `true`. An
/// out-of-bounds `index` returns `false` with the slice unchanged.
pub fn clear_marker_note(markers: &mut [MarkerView], index: usize) -> bool {
    match markers.get_mut(index) {
        Some(marker) => {
            marker.label.clear();
            true
        }
        None => false,
    }
}

/// Cloned markers whose time falls in the half-open range
/// `[start_sec, end_sec)` — a marker exactly at `start_sec` is included,
/// a marker exactly at `end_sec` is excluded — sorted ascending by time
/// (stable for equal times, see [`sort_markers`]); the input slice is not
/// modified. An invalid bound (non-finite or negative), an empty range
/// (`end_sec <= start_sec`), or a reversed range yields an empty vec.
pub fn markers_between(markers: &[MarkerView], start_sec: f64, end_sec: f64) -> Vec<MarkerView> {
    let (Some(start_sec), Some(end_sec)) = (valid_time_sec(start_sec), valid_time_sec(end_sec))
    else {
        return Vec::new();
    };
    if end_sec <= start_sec {
        return Vec::new();
    }
    let mut result: Vec<MarkerView> = markers
        .iter()
        .filter(|marker| marker.time_sec >= start_sec && marker.time_sec < end_sec)
        .cloned()
        .collect();
    sort_markers(&mut result);
    result
}

// ---------------------------------------------------------------------------
// Range query helpers: indices in range / nearest / at-or-before
// ---------------------------------------------------------------------------
//
// Index-returning companions to [`markers_between`] (which clones and
// sorts). These operate directly on a `&[MarkerView]` slice (the panel
// view type; its time field is `time_sec`) and return positions in that
// slice, so callers can map hits back to selection/panel rows without
// cloning. All three share the file's validation rule, `valid_time_sec`:
// a time is usable only when finite and `>= 0.0` (`-0.0` normalizes to
// `0.0`). Invalid *stored* marker times are skipped entirely — never
// coerced to `0.0` via `sanitize_sec` — so a corrupt `NaN`/`-inf` marker
// cannot spuriously match a range starting at `0.0`.

/// Indices (in ascending slice-index order) of the markers whose
/// sanitized time falls in the half-open range `[start_sec, end_sec)`:
/// a marker exactly at `start_sec` is included, a marker exactly at
/// `end_sec` is excluded. The input slice is not modified or sorted;
/// when the slice is kept sorted by time (the panel order, see
/// [`sort_markers`]) the indices are therefore also in time order.
/// Cf. [`markers_between`], the clone-and-sort counterpart: for a
/// sorted slice of valid markers, mapping these indices through the
/// slice yields exactly `markers_between(markers, start_sec, end_sec)`.
///
/// An invalid bound (non-finite or negative, per [`valid_time_sec`]),
/// an empty range (`end_sec == start_sec`), or a swapped range
/// (`end_sec < start_sec`) yields an empty vec. Markers whose stored
/// time is invalid are skipped. Pure.
pub fn marker_indices_in_range(
    markers: &[MarkerView],
    start_sec: f64,
    end_sec: f64,
) -> Vec<usize> {
    let (Some(start_sec), Some(end_sec)) = (valid_time_sec(start_sec), valid_time_sec(end_sec))
    else {
        return Vec::new();
    };
    if end_sec <= start_sec {
        return Vec::new();
    }
    markers
        .iter()
        .enumerate()
        .filter_map(|(index, marker)| {
            let time_sec = valid_time_sec(marker.time_sec)?;
            (time_sec >= start_sec && time_sec < end_sec).then_some(index)
        })
        .collect()
}

/// Index of the marker nearest to `time_sec`, by absolute distance
/// `|marker_time - time_sec|` over sanitized times (see the section
/// docs): the smallest distance wins, and an exact tie goes to the
/// *earlier* index in slice order (the scan only replaces the best on a
/// strictly smaller distance, as in [`remove_beat_at`]). Works on any
/// slice order — no sorting assumption is needed.
///
/// Returns `None` for an empty slice, a slice with no marker at a valid
/// time, or an invalid query time (non-finite or negative per
/// `valid_time_sec`; `-0.0` is valid and queries `0.0`). Pure.
pub fn nearest_marker_index(markers: &[MarkerView], time_sec: f64) -> Option<usize> {
    let query_sec = valid_time_sec(time_sec)?;
    let mut best: Option<(usize, f64)> = None;
    for (index, marker) in markers.iter().enumerate() {
        let Some(marker_sec) = valid_time_sec(marker.time_sec) else {
            continue;
        };
        let distance = (marker_sec - query_sec).abs();
        if distance.is_finite()
            && best.is_none_or(|(_, best_distance)| distance < best_distance)
        {
            best = Some((index, distance));
        }
    }
    best.map(|(index, _)| index)
}

/// Index of the last marker at or before `time_sec`: the last marker in
/// slice order whose sanitized time is `<= time_sec` (inclusive).
///
/// Sorted assumption: this is designed for slices sorted ascending by
/// time (the panel order maintained by [`sort_markers`] /
/// [`sorted_markers`]); on such a slice the result is the greatest
/// marker time `<= time_sec`, and among markers sharing that exact
/// time it is the last duplicate. On an unsorted slice the documented
/// fallback is the literal slice-order meaning — the last index whose
/// time satisfies `<= time_sec`, which need not be the greatest such
/// time — so sort first (e.g. [`sorted_markers`]) if temporal semantics
/// are needed on unordered input.
///
/// Returns `None` when no valid marker time is `<= time_sec` (in
/// particular for an empty slice, a slice whose valid markers all lie
/// after `time_sec`, or a slice with no valid marker times), or when
/// the query time is invalid (non-finite or negative per
/// `valid_time_sec`; `-0.0` is valid and queries `0.0`). Pure.
pub fn marker_at_or_before(markers: &[MarkerView], time_sec: f64) -> Option<usize> {
    let query_sec = valid_time_sec(time_sec)?;
    markers
        .iter()
        .rposition(|marker| valid_time_sec(marker.time_sec).is_some_and(|t| t <= query_sec))
}

// ---------------------------------------------------------------------------
// Beat markers: cadence list operations on `model::TimelineBeatMarker`
// ---------------------------------------------------------------------------
//
// `Timeline.beat_markers` is `Option<Vec<TimelineBeatMarker>>`; these
// operations work on a plain `Vec<BeatMarker>` and leave the `Option`
// wrapping to the caller/integrator (which owns the project). The model
// type (`model.rs`, `TimelineBeatMarker`) has no `id`/`label` fields —
// only `time`/`strength`/`index`/`is_downbeat` (+ flattened `extra`) —
// so no fresh id is minted for beats and the generated sequence
// identity is `index` (see [`beats_from_times`] / [`add_beat_marker`]).

/// Persistence-model beat marker: alias of [`model::TimelineBeatMarker`]
/// (`time`/`strength`/`index`/`is_downbeat`, no `id`, no `label`). The
/// alias exists so beat signatures read naturally next to the marker
/// APIs; it is the exact model type, not a distinct view type.
pub type BeatMarker = model::TimelineBeatMarker;

/// Beat dedupe/remove tolerance in seconds: a proposed beat within this
/// distance of an existing beat is the same beat (see [`add_beat_at`]),
/// and [`remove_beat_at`] only removes a beat this close to its target.
pub const BEAT_DEDUPE_EPSILON_SEC: f64 = 1e-3;

/// Alias of [`BEAT_DEDUPE_EPSILON_SEC`] for the remove-by-time operation
/// (same tolerance: dedupe and nearest-remove agree on "same beat").
pub const BEAT_REMOVE_EPSILON_SEC: f64 = BEAT_DEDUPE_EPSILON_SEC;

/// `strength` given to a manually added / builder-created beat with no
/// analysis strength of its own. (Analysis-derived beats keep whatever
/// strength the analysis produced; only new beats created here use it.)
pub const DEFAULT_BEAT_STRENGTH: f64 = 1.0;

/// Build one beat marker as stored by the beat operations: `extra` empty,
/// non-finite `strength` falls back to [`DEFAULT_BEAT_STRENGTH`]. The
/// caller is responsible for `time_sec` validation (see
/// `valid_time_sec`) — this helper stores the time as given.
fn beat_marker_with(
    time_sec: f64,
    strength: f64,
    index: i64,
    is_downbeat: bool,
) -> BeatMarker {
    BeatMarker {
        time: time_sec,
        strength: if strength.is_finite() {
            strength
        } else {
            DEFAULT_BEAT_STRENGTH
        },
        index,
        is_downbeat,
        extra: BTreeMap::new(),
    }
}

/// Next `index` for a manually added beat: one past the largest existing
/// `index` (`0` for an empty list). Manual adds therefore never renumber
/// existing beats — `index` is a creation ordinal here, not a sorted
/// position (cf. [`beats_from_times`], whose fresh grid uses sorted
/// positions). Saturates at `i64::MAX` rather than wrapping.
fn next_beat_index(markers: &[BeatMarker]) -> i64 {
    markers
        .iter()
        .map(|beat| beat.index)
        .max()
        .map(|max| max.saturating_add(1))
        .unwrap_or(0)
}

/// Whether any beat is within `epsilon_sec` of `time_sec` (inclusive).
/// Beats with a non-finite stored time never match.
fn beat_within_eps(markers: &[BeatMarker], time_sec: f64, epsilon_sec: f64) -> bool {
    markers
        .iter()
        .any(|beat| (beat.time - time_sec).abs() <= epsilon_sec)
}

/// Add a beat at `time_sec` with the given analysis fields, keeping the
/// list sorted by time, and return `true`; return `false` (list
/// completely unchanged — not even re-sorted) when the add is rejected:
///
/// - `time_sec` must pass `valid_time_sec` (finite, `>= 0.0`; `-0.0` is
///   normalized to `0.0`), or
/// - a beat already exists within [`BEAT_DEDUPE_EPSILON_SEC`] (1e-3 s):
///   the duplicate is a **no-op**, not a replace — the existing beat's
///   `time`/`strength`/`index`/`is_downbeat`/`extra` are preserved
///   verbatim, so an add can never destroy analysis metadata.
///
/// On a successful add the new beat gets `index` = `next_beat_index`
/// (max existing + 1, or `0` when empty; existing beats are never
/// renumbered), the given `is_downbeat`, empty `extra`, and `strength`
/// as given except that a non-finite strength falls back to
/// [`DEFAULT_BEAT_STRENGTH`]. The list is sorted first (see
/// [`sort_beats`]), so the result is sorted even if the input was not.
///
/// There is no `id` field on [`BeatMarker`] to mint (unlike markers);
/// `index` is the generated identity. This is the full-field form of
/// [`add_beat_at`].
pub fn add_beat_marker(
    markers: &mut Vec<BeatMarker>,
    time_sec: f64,
    strength: f64,
    is_downbeat: bool,
) -> bool {
    let Some(time_sec) = valid_time_sec(time_sec) else {
        return false;
    };
    if beat_within_eps(markers, time_sec, BEAT_DEDUPE_EPSILON_SEC) {
        return false;
    }
    let marker = beat_marker_with(
        time_sec,
        strength,
        next_beat_index(markers),
        is_downbeat,
    );
    sort_beats(markers);
    let index = markers
        .iter()
        .position(|existing| existing.time > time_sec)
        .unwrap_or(markers.len());
    markers.insert(index, marker);
    true
}

/// Add a manual beat at `time_sec` (see [`add_beat_marker`] for the full
/// validation/dedupe contract): strength [`DEFAULT_BEAT_STRENGTH`],
/// not a downbeat (a manual tap carries no bar-position information).
/// Returns `true` iff a beat was actually inserted.
pub fn add_beat_at(markers: &mut Vec<BeatMarker>, time_sec: f64) -> bool {
    add_beat_marker(markers, time_sec, DEFAULT_BEAT_STRENGTH, false)
}

/// Remove the beat nearest to `time_sec`, returning `true` iff one was
/// removed. Only a beat within [`BEAT_REMOVE_EPSILON_SEC`] (1e-3 s,
/// inclusive) of the target is eligible — this is a by-time removal, not
/// a nearest-beat snap (cf. the web `getNearestBeat`, which returns the
/// nearest beat at any distance). Ties go to the earliest beat in slice
/// order. `time_sec` must pass `valid_time_sec`; invalid input, an
/// empty list, or no beat within epsilon returns `false` with the list
/// unchanged. Beats with non-finite stored times are never nearest.
/// Remaining beats are not re-sorted or renumbered.
pub fn remove_beat_at(markers: &mut Vec<BeatMarker>, time_sec: f64) -> bool {
    let Some(time_sec) = valid_time_sec(time_sec) else {
        return false;
    };
    let mut best: Option<(usize, f64)> = None;
    for (idx, beat) in markers.iter().enumerate() {
        let distance = (beat.time - time_sec).abs();
        if distance.is_finite() && distance <= BEAT_REMOVE_EPSILON_SEC {
            let improves = best.is_none_or(|(_, best_distance)| distance < best_distance);
            if improves {
                best = Some((idx, distance));
            }
        }
    }
    match best {
        Some((idx, _)) => {
            markers.remove(idx);
            true
        }
        None => false,
    }
}

/// Remove the beat at `index`, returning `true` iff it was in bounds.
/// This is the exact-removal form used by the panel's per-row Delete
/// buttons (no epsilon ambiguity when two stored beats are close);
/// remaining beats keep their order and `index` values.
pub fn remove_beat_at_index(markers: &mut Vec<BeatMarker>, index: usize) -> bool {
    if index < markers.len() {
        markers.remove(index);
        true
    } else {
        false
    }
}

/// Sort beats by `time` ascending (stable for equal times; non-finite
/// times compare equal and keep their relative order — the same rule as
/// [`sort_markers`]). Only ordering changes: no beat's
/// `strength`/`index`/`is_downbeat`/`extra` is touched.
pub fn sort_beats(markers: &mut [BeatMarker]) {
    markers.sort_by(|a, b| {
        a.time.partial_cmp(&b.time).unwrap_or(Ordering::Equal)
    });
}

/// Whether `beats` is stored in non-decreasing `time` order. Every
/// stored time must first pass [`valid_time_sec`] (finite and
/// `>= 0.0`, with `-0.0` sanitized to `0.0`, so `-0.0` and `0.0` in
/// either order are non-decreasing); empty and single-valid-beat
/// lists are `true`. Any invalid stored time — non-finite (`NaN` /
/// `±inf`) or negative — makes the result `false`, wherever it sits.
///
/// This agrees exactly with [`sort_beats`] on all-valid lists: the
/// output of `sort_beats` always satisfies this predicate, and any
/// descent in valid times fails it. It is deliberately stricter for
/// invalid times, where `sort_beats` (like [`sort_markers`]) maps a
/// non-finite comparison to `Ordering::Equal` and so can leave such a
/// beat in place — sorting alone does not sanitize stored times.
/// Pure.
pub fn beats_are_sorted(beats: &[BeatMarker]) -> bool {
    let mut previous: Option<f64> = None;
    for beat in beats {
        let Some(time_sec) = valid_time_sec(beat.time) else {
            return false;
        };
        if previous.is_some_and(|prev| time_sec < prev) {
            return false;
        }
        previous = Some(time_sec);
    }
    true
}

/// Build a beat grid from raw detected/manual times: keep the times that
/// pass `valid_time_sec` (finite, `>= 0.0`; `-0.0` normalized to `0.0`),
/// sort ascending, and drop any time within [`BEAT_DEDUPE_EPSILON_SEC`]
/// of the last kept time (earliest wins). Kept beats are then numbered
/// `index` = `0, 1, 2, …` in sorted order with
/// `is_downbeat = index % 4 == 0` (the web interval-grid convention:
/// `generateBeatMarkersAtInterval` in `beat-sync-bridge.ts` marks every
/// fourth beat a downbeat), strength [`DEFAULT_BEAT_STRENGTH`], and
/// empty `extra`.
///
/// There is no `id` field on [`BeatMarker`] to mint into (verified
/// against `model::TimelineBeatMarker`), so — unlike markers, which
/// mint via `crate::project_io::fresh_id("marker")` at the persistence
/// boundary — no id is generated here; `index` is the generated
/// identity. Empty or all-invalid input yields an empty vec.
pub fn beats_from_times(times: &[f64]) -> Vec<BeatMarker> {
    let mut valid: Vec<f64> = times
        .iter()
        .filter_map(|&time_sec| valid_time_sec(time_sec))
        .collect();
    valid.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut kept: Vec<f64> = Vec::with_capacity(valid.len());
    for time_sec in valid {
        let duplicate = kept
            .last()
            .is_some_and(|&last| (time_sec - last).abs() <= BEAT_DEDUPE_EPSILON_SEC);
        if !duplicate {
            kept.push(time_sec);
        }
    }
    kept.iter()
        .enumerate()
        .map(|(position, &time_sec)| {
            let index = i64::try_from(position).unwrap_or(i64::MAX);
            beat_marker_with(
                time_sec,
                DEFAULT_BEAT_STRENGTH,
                index,
                index % 4 == 0,
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Beat snap targets (T2788; T2785 audit slice A0, pure core only)
// ---------------------------------------------------------------------------
//
// Coordinate warning (audit T2785 §2.2, load-bearing): native stored beats
// are FILE-relative (whole-file decode), while drag/trim/blade consumers
// need TIMELINE times. The web live flow avoids the mismatch by analyzing
// only the trimmed range and re-basing (`beat + audioStartTime`,
// `audio-text-sync-engine.ts:96,232-234`). Here the transform is applied
// at the consumer: [`beat_target_times`] / [`resolve_snap_target`] map
// each stored beat with `timeline_start + (beat.time - in_point)` (the
// music clip's `start_time` / `in_point`). [`snap_time_to_nearest_beat`]
// is domain-agnostic — it compares `time` against `beat.time` verbatim —
// so feeding it a timeline time against file-relative beats does NOT
// yield a timeline beat; use [`resolve_snap_target`] for that.
//
// Web snap windows read for the defaults below (audit §1B): legacy bridge
// `snapThreshold = 0.1` (`beat-sync-bridge.ts:28-35`, engine default
// `beat-detection-engine.ts:353`), `snapClipToNearestBeat` max snap
// distance 0.2 (`audio-text-sync-engine.ts:214-218`). The native px
// threshold at default zoom (8 px / 80 px-per-sec = 0.1 s, `timeline.rs`)
// coincides with the 0.1 default. Nearest-wins with strict `<` scans and
// an inclusive (`<=`) window mirror the web loops
// (`beat-detection-engine.ts:350-369`, `beat-sync-bridge.ts:292-307`).

/// Default beat-snap window in seconds: the web legacy bridge / engine
/// default `snapThreshold` (0.1 s, see the section docs), which coincides
/// with the native px snap threshold at default zoom. Used by
/// [`SnapConfig::default`]; callers wired to `timeline.rs` drags may
/// instead pass that zoom-derived threshold per frame.
pub const DEFAULT_BEAT_SNAP_MAX_SEC: f64 = 0.1;

/// Upper clamp for a beat-snap window in seconds. Finite windows above
/// this are clamped down to it (see `sanitize_beat_snap_max_sec`); the
/// largest web snap window is 0.2 s, so 1.0 s is a generous ceiling that
/// still rejects absurd whole-timeline windows from corrupt config.
pub const MAX_BEAT_SNAP_SEC: f64 = 1.0;

/// Sanitize a beat-snap window: `Some(min(max_snap_sec, MAX_BEAT_SNAP_SEC))`
/// for a finite, non-negative input (`-0.0` reads as `0.0`); `None` for a
/// non-finite (`NaN`/`±inf`) or negative input — corrupt config fails
/// closed (no snapping) rather than coercing to some invented window,
/// mirroring `valid_time_sec`'s reject-don't-coerce rule. A `0.0` window
/// is valid and matches only an exact-time beat (distance `<= 0.0`).
fn sanitize_beat_snap_max_sec(max_snap_sec: f64) -> Option<f64> {
    if !max_snap_sec.is_finite() || max_snap_sec < 0.0 {
        None
    } else {
        Some(max_snap_sec.min(MAX_BEAT_SNAP_SEC))
    }
}

/// Minimal beat-snap configuration (T2788): whether snapping is on, and
/// the maximum distance in seconds a time may be from a beat and still
/// snap to it. Stored verbatim (see [`SnapConfig::new`]); the effective
/// window is [`SnapConfig::sanitized_max_distance_sec`].
///
/// `#[derive(Default)]` is deliberately *not* used: the manual default
/// is disabled (see [`Default`]) — the web legacy default `snapToBeats:
/// true` is dead code with zero callers (audit §1B), so native opts in
/// explicitly (audit slice A1's default-off recommendation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapConfig {
    /// Master gate: when `false`, [`should_snap`] is `false` and
    /// [`resolve_snap_target`] is `None` regardless of beats/window.
    /// Timeline wiring should additionally gate on the existing generic
    /// `TimelineState::snap_enabled` (the `N`/Snap master toggle).
    pub enabled: bool,
    /// Maximum snap distance in seconds (inclusive). Sanitized per
    /// `sanitize_beat_snap_max_sec`: non-finite/negative disables
    /// snapping, finite values clamp to [`MAX_BEAT_SNAP_SEC`].
    pub max_distance_sec: f64,
}

impl SnapConfig {
    /// Config storing both fields verbatim (no sanitizing; see
    /// [`Self::sanitized_max_distance_sec`] for the effective window).
    pub fn new(enabled: bool, max_distance_sec: f64) -> Self {
        Self {
            enabled,
            max_distance_sec,
        }
    }

    /// Effective snap window: `Some` sanitized window (finite,
    /// `0.0..=MAX_BEAT_SNAP_SEC`) or `None` when `max_distance_sec` is
    /// non-finite or negative (snapping disabled, fail closed).
    pub fn sanitized_max_distance_sec(&self) -> Option<f64> {
        sanitize_beat_snap_max_sec(self.max_distance_sec)
    }
}

impl Default for SnapConfig {
    /// Disabled, with the web/native-coincident default window
    /// ([`DEFAULT_BEAT_SNAP_MAX_SEC`]): snapping is opt-in (see the
    /// struct docs on the dead web default).
    fn default() -> Self {
        Self {
            enabled: false,
            max_distance_sec: DEFAULT_BEAT_SNAP_MAX_SEC,
        }
    }
}

/// Nearest beat to `time` within `max_snap_sec`, in the beats' own time
/// domain (no transform — see the section docs' coordinate warning).
/// Returns a clone of the winning beat (all fields preserved verbatim),
/// or `None` when there is no candidate.
///
/// Rules (mirroring the web `snapTimeToNearestBeat`/`getNearestBeat`
/// scans):
///
/// - candidates are beats whose stored time passes `valid_time_sec`
///   (finite, `>= 0.0`); invalid stored times are skipped, never coerced
///   to `0.0`. The query `time` must likewise pass `valid_time_sec`
///   (`-0.0` queries `0.0`), else `None`.
/// - the window is sanitized by `sanitize_beat_snap_max_sec`
///   (non-finite/negative → `None`; finite above [`MAX_BEAT_SNAP_SEC`]
///   clamps to it; `0.0` matches only an exact time). A beat at distance
///   exactly equal to the window *does* snap (`<=`, inclusive edge).
/// - nearest absolute distance wins. Ties go to the *earliest entry in
///   slice order* (the scan only replaces the best on a strictly smaller
///   distance) — for the normally sorted stored list that is the earlier
///   beat time, but on unsorted input slice order, not time order,
///   decides. Duplicate times likewise resolve to the first entry.
/// - empty input (or no valid beat in window) → `None`.
///
/// Works on any slice order — no sorting assumption. Pure.
pub fn snap_time_to_nearest_beat(
    time: f64,
    beats: &[BeatMarker],
    max_snap_sec: f64,
) -> Option<BeatMarker> {
    let query_sec = valid_time_sec(time)?;
    let max_snap_sec = sanitize_beat_snap_max_sec(max_snap_sec)?;
    let mut best: Option<(&BeatMarker, f64)> = None;
    for beat in beats {
        let Some(beat_sec) = valid_time_sec(beat.time) else {
            continue;
        };
        let distance = (beat_sec - query_sec).abs();
        if distance.is_finite()
            && distance <= max_snap_sec
            && best.is_none_or(|(_, best_distance)| distance < best_distance)
        {
            best = Some((beat, distance));
        }
    }
    best.map(|(beat, _)| beat.clone())
}

/// Timeline-domain snap targets for `beats` under
/// `transform = (timeline_start, in_point)`: each stored beat maps to
/// `timeline_start + (beat.time - in_point)` — the music clip's
/// `start_time` + (file-relative beat − its `in_point`), per the
/// section docs' coordinate warning. Results are sorted ascending with
/// exact duplicates removed.
///
/// Filtering (all silent, pure):
///
/// - an invalid transform component (non-finite or negative per
///   `valid_time_sec`; `-0.0` normalized) yields an empty vec;
/// - beats whose stored time fails `valid_time_sec` are skipped;
/// - beats with `beat.time < in_point` are dropped: trimmed out of the
///   source range they never sound on the timeline, so mapping them
///   would invent phantom targets before the music clip starts (this
///   also covers negative mapped results);
/// - mapped times failing `valid_time_sec` (negative, or non-finite via
///   overflow) are dropped — only finite, `>= 0.0` timeline times are
///   returned.
///
/// The tuple carries no out-point/duration, so beats past the clip's
/// audible end (`beat.time > out_point`) still map to timeline times
/// after the clip ends; a caller needing the audible span must
/// pre-filter `beats` to `[in_point, out_point]` itself. Pure.
pub fn beat_target_times(beats: &[BeatMarker], transform: (f64, f64)) -> Vec<f64> {
    let (timeline_start, in_point) = transform;
    let (Some(timeline_start), Some(in_point)) =
        (valid_time_sec(timeline_start), valid_time_sec(in_point))
    else {
        return Vec::new();
    };
    let mut targets: Vec<f64> = beats
        .iter()
        .filter_map(|beat| {
            let beat_sec = valid_time_sec(beat.time)?;
            if beat_sec < in_point {
                return None;
            }
            valid_time_sec(timeline_start + (beat_sec - in_point))
        })
        .collect();
    targets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    targets.dedup();
    targets
}

/// Whether `time` would snap to some beat in `beats` under `config`, in
/// the beats' own time domain (no transform — the raw-domain companion
/// of [`resolve_snap_target`]): `config.enabled` and
/// [`snap_time_to_nearest_beat`] finding a candidate within the
/// sanitized window. A disabled config, an invalid window
/// (non-finite/negative), an invalid query time, or no beat in window
/// is `false`. Pure.
pub fn should_snap(config: &SnapConfig, time: f64, beats: &[BeatMarker]) -> bool {
    config.enabled
        && snap_time_to_nearest_beat(time, beats, config.max_distance_sec).is_some()
}

/// Timeline-domain snap target for a desired timeline `time` (a drag
/// start, a trim edge, or a blade click): the nearest value of
/// [`beat_target_times`] applied to `(beats, transform)` within
/// `config`'s sanitized window, or `None` when snapping does not apply
/// (the caller then uses `time` unmodified, subject to its own clamps).
///
/// This is the consumer-side entry point for the coordinate transform
/// (`timeline_start + (beat.time - in_point)` — see the section docs):
/// `time` is a timeline time and the returned target is a timeline
/// time. Rules:
///
/// - `config.enabled == false`, an invalid query time (per
///   `valid_time_sec`), an invalid window (non-finite/negative), an
///   invalid transform, or no beats/targets → `None`;
/// - nearest target within the window wins, window edge inclusive;
///   ties go to the *earlier timeline target* (targets are sorted, and
///   the scan only replaces on a strictly smaller distance) regardless
///   of the input beat order. Pure.
pub fn resolve_snap_target(
    time: f64,
    beats: &[BeatMarker],
    config: &SnapConfig,
    transform: (f64, f64),
) -> Option<f64> {
    if !config.enabled {
        return None;
    }
    let query_sec = valid_time_sec(time)?;
    let max_snap_sec = sanitize_beat_snap_max_sec(config.max_distance_sec)?;
    let mut best: Option<(f64, f64)> = None;
    for target in beat_target_times(beats, transform) {
        let distance = (target - query_sec).abs();
        if distance.is_finite()
            && distance <= max_snap_sec
            && best.is_none_or(|(_, best_distance)| distance < best_distance)
        {
            best = Some((target, distance));
        }
    }
    best.map(|(target, _)| target)
}

// ---------------------------------------------------------------------------
// Beat-sync planner (T2794; T2785 audit slice B, pure core only)
// ---------------------------------------------------------------------------
//
// Port of the web *live* beat-sync flow only (audit §1A, §3 slice B):
// the pure planner `BeatSyncEngine.calculateSyncedTimings`
// (`packages/core/src/text/audio-text-sync-engine.ts:67-148`, with
// `calculateBeatCuts` :150-186 and `getSubdividedBeats` :188-212), the
// config type/defaults (:11-27), the bridge's target-clip refusals
// (`apps/web/src/bridges/audio-text-sync-bridge.ts:149-154`), and the
// panel's first-5 numeric preview shape
// (`apps/web/src/components/editor/inspector/AudioTextSyncPanel.tsx:305-331`).
// The dead legacy bridge (audit §1B) and `AutoEditPanel` (§1C) are not
// ported. Behavior this slice deliberately does *not* do: no timeline
// writes (the bulk move + in-point-preserving trim is the integrator's
// apply, web bridge :265-281), no preview UI, no config persistence
// (web parity: config is ephemeral bridge state, audit §1A.6).
//
// Timeline-domain adaptation (the one coordinate decision, audit
// §2.2/§3-B1): the web planner receives trim-relative beats plus an
// `audioStartTime` and adds `audioStartTime + offset` to every boundary
// (:96, :173). Here the caller transforms stored beats first —
// `timeline_beat = music.start + (beat.time - music.in_point)` via
// [`beat_target_times`] — so [`calculate_synced_timings`] takes beats
// already in the timeline domain and adds only the config offset to
// each boundary; `audioStartTime` is *not* added again. The web
// cut-to-beats upper filter `time + offset <= analysis.duration`
// (:162) has no counterpart parameter here: the caller must pre-filter
// beats to the music clip's audible span `[in_point, out_point]`
// before transforming ([`beat_target_times`] already drops beats
// before `in_point`; its docs flag the missing audible-end filter).
//
// Deliberate deviations, each pinned by a test:
// - Refusals (speed != 1, reversed, freeze-framed, grouped,
//   has-transition) apply in *every* mode. On web the bridge checks
//   them only for cut-to-beats target clips (:149-154); the task spec
//   for this slice rejects the five classes outright, which is also
//   the safer reading for grouped/transition clips in any mode.
// - Cut-to-beats treats the whole `clips` slice as one sequence sorted
//   by start (:167-168 per track on web). The input carries no track
//   id, so the web per-track beat restart (:165-184, parallel tracks
//   each starting at beat 0) cannot be reproduced here: the caller
//   invokes the planner once per track sequence. (The three non-cut
//   modes are already a single global sequence on web, :81-93.)
// - Downbeats-only filters `index % 4 == 0` over the cleaned, sorted
//   timeline beat slice (:192-194 on web, over the analysis beat
//   list). A bare `&[f64]` carries no `is_downbeat` flags, so bar
//   phase is whatever the caller's slice starts at — dropping beats
//   before `in_point` in the transform shifts the phase. Callers
//   needing analysis-phase downbeats must slice accordingly.
// - Boundaries shifted before t=0 by a negative offset are dropped
//   in every mode (web does this only in cut-to-beats, :162; the
//   non-cut web path can emit negative starts when the music clip
//   starts near 0). A non-cut planner result therefore never starts
//   before the timeline origin.
// - Invalid `beats_per_clip` (not 1|2|4|8) / `beat_subdivision`
//   (not 1|2|4) sanitize to the web defaults (4 / 1) instead of the
//   web cut-mode throw (:157) — see [`BeatSyncConfig::sanitize`].
//
// `in_point` is validated but not used arithmetically by the planner:
// durations are timeline seconds (speed == 1 is enforced by refusal),
// and preserving the source in-point (`out = in_point + new_duration`,
// web bridge :273-275) is the apply step's job, not the planner's.

/// Web default `beatsPerClip` (`DEFAULT_BEAT_SYNC_CONFIG`,
/// `audio-text-sync-engine.ts:21-27`): 4.
pub const DEFAULT_BEAT_SYNC_BEATS_PER_CLIP: u8 = 4;

/// Web default `beatSubdivision`: 1.
pub const DEFAULT_BEAT_SYNC_SUBDIVISION: u8 = 1;

/// Largest |offset| in seconds: the web offset slider range is
/// ±500 ms (`AudioTextSyncPanel.tsx:278-286`, `offsetMs`).
pub const MAX_BEAT_SYNC_OFFSET_SEC: f64 = 0.5;

/// Minimum beat-span duration in seconds (web: cut mode throws below
/// 0.1 s, :178-180; the non-cut modes floor durations at 0.1 via
/// `Math.max(0.1, …)`, :121, :139).
pub const MIN_BEAT_SYNC_DURATION_SEC: f64 = 0.1;

/// `beatsPerClip` values the web cut-to-beats stride accepts
/// (`audio-text-sync-engine.ts:157`; panel buttons :210).
pub const BEAT_SYNC_BEATS_PER_CLIP_OPTIONS: [u8; 4] = [1, 2, 4, 8];

/// `beatSubdivision` values the web panel offers (`1/1, 1/2, 1/4`,
/// `AudioTextSyncPanel.tsx:270`).
pub const BEAT_SYNC_SUBDIVISION_OPTIONS: [u8; 3] = [1, 2, 4];

/// Rows shown by the web preview list before the
/// `...and {remaining} more` line (`AudioTextSyncPanel.tsx:311,324`).
pub const BEAT_SYNC_PREVIEW_MAX_ROWS: usize = 5;

/// Sanitize a `beats_per_clip` stride: the web-accepted values
/// ([`BEAT_SYNC_BEATS_PER_CLIP_OPTIONS`]) pass through; anything else
/// falls back to the web default ([`DEFAULT_BEAT_SYNC_BEATS_PER_CLIP`]).
fn sanitize_beats_per_clip(beats_per_clip: u8) -> u8 {
    if BEAT_SYNC_BEATS_PER_CLIP_OPTIONS.contains(&beats_per_clip) {
        beats_per_clip
    } else {
        DEFAULT_BEAT_SYNC_BEATS_PER_CLIP
    }
}

/// Sanitize a `beat_subdivision`: the web values
/// ([`BEAT_SYNC_SUBDIVISION_OPTIONS`]) pass through; anything else
/// falls back to the web default ([`DEFAULT_BEAT_SYNC_SUBDIVISION`]).
fn sanitize_beat_subdivision(beat_subdivision: u8) -> u8 {
    if BEAT_SYNC_SUBDIVISION_OPTIONS.contains(&beat_subdivision) {
        beat_subdivision
    } else {
        DEFAULT_BEAT_SYNC_SUBDIVISION
    }
}

/// Sanitize a beat-sync offset in seconds: non-finite becomes `0.0`;
/// finite values clamp to ±[`MAX_BEAT_SYNC_OFFSET_SEC`] (the web
/// ±500 ms slider range); `-0.0` normalizes to `0.0`.
fn sanitize_beat_sync_offset_sec(offset_sec: f64) -> f64 {
    if !offset_sec.is_finite() {
        0.0
    } else {
        let clamped = offset_sec.clamp(-MAX_BEAT_SYNC_OFFSET_SEC, MAX_BEAT_SYNC_OFFSET_SEC);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    }
}

/// Beat-sync mode: the web `SyncMode` union
/// (`audio-text-sync-engine.ts:11`), spelled `cut-to-beats` /
/// `smart` / `one-per-beat` / `preserve-duration` (see
/// [`BeatSyncMode::web_spelling`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeatSyncMode {
    /// Web `cut-to-beats` (default): per sequence, each clip takes the
    /// next `beats_per_clip` beat interval, contiguous from the first
    /// beat (:150-186).
    CutToBeats,
    /// Web `smart`: each clip spans `round(duration / avgBeatInterval)`
    /// beats (:127-143).
    Smart,
    /// Web `one-per-beat`: each clip spans exactly one beat interval
    /// (:111-125).
    OnePerBeat,
    /// Web `preserve-duration`: move the start to the next beat, keep
    /// the clip duration (:99-109).
    PreserveDuration,
}

impl BeatSyncMode {
    /// All modes in web panel order (`AudioTextSyncPanel.tsx:243-248`),
    /// for radio-card UIs.
    pub const ALL: [BeatSyncMode; 4] = [
        BeatSyncMode::CutToBeats,
        BeatSyncMode::Smart,
        BeatSyncMode::OnePerBeat,
        BeatSyncMode::PreserveDuration,
    ];

    /// The web `SyncMode` spelling (`audio-text-sync-engine.ts:11`):
    /// `cut-to-beats` / `smart` / `one-per-beat` / `preserve-duration`.
    pub fn web_spelling(self) -> &'static str {
        match self {
            BeatSyncMode::CutToBeats => "cut-to-beats",
            BeatSyncMode::Smart => "smart",
            BeatSyncMode::OnePerBeat => "one-per-beat",
            BeatSyncMode::PreserveDuration => "preserve-duration",
        }
    }

    /// Parse a web `SyncMode` spelling (exact match, case-sensitive);
    /// `None` for anything else.
    pub fn from_web_spelling(spelling: &str) -> Option<BeatSyncMode> {
        match spelling {
            "cut-to-beats" => Some(BeatSyncMode::CutToBeats),
            "smart" => Some(BeatSyncMode::Smart),
            "one-per-beat" => Some(BeatSyncMode::OnePerBeat),
            "preserve-duration" => Some(BeatSyncMode::PreserveDuration),
            _ => None,
        }
    }
}

/// Beat-sync configuration: the native mirror of the web
/// `BeatSyncConfig` (`audio-text-sync-engine.ts:13-27`), with the web
/// `offsetMs` expressed in seconds (`offset_sec`, clamped to ±0.5 by
/// [`BeatSyncConfig::sanitize`]) and `snapToDownbeats` as
/// `downbeats_only`. Stored verbatim (see [`BeatSyncConfig::new`]);
/// [`calculate_synced_timings`] sanitizes internally, so a corrupt
/// config can never produce a corrupt plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatSyncConfig {
    /// Web `syncMode` (default [`BeatSyncMode::CutToBeats`]).
    pub sync_mode: BeatSyncMode,
    /// Web `beatsPerClip` (1|2|4|8, default 4): cut-to-beats stride
    /// only; ignored by the other modes.
    pub beats_per_clip: u8,
    /// Web `beatSubdivision` (1|2|4, default 1): non-cut modes only.
    pub beat_subdivision: u8,
    /// Web `offsetMs` / 1000 (default 0.0, sanitized to ±0.5): added
    /// to every beat boundary before clip starts are read off.
    pub offset_sec: f64,
    /// Web `snapToDownbeats` (default false): non-cut modes only —
    /// use only every 4th beat (see the section docs on phase).
    pub downbeats_only: bool,
}

impl BeatSyncConfig {
    /// Config storing all fields verbatim (no sanitizing; see
    /// [`Self::sanitize`] for the effective config).
    pub fn new(
        sync_mode: BeatSyncMode,
        beats_per_clip: u8,
        beat_subdivision: u8,
        offset_sec: f64,
        downbeats_only: bool,
    ) -> Self {
        Self {
            sync_mode,
            beats_per_clip,
            beat_subdivision,
            offset_sec,
            downbeats_only,
        }
    }

    /// The effective config: `beats_per_clip` restricted to
    /// 1|2|4|8 (else the default 4), `beat_subdivision` to 1|2|4
    /// (else the default 1), `offset_sec` clamped to ±0.5 with
    /// non-finite becoming 0.0 (`-0.0` → `0.0`); `sync_mode` and
    /// `downbeats_only` pass through. Pure.
    pub fn sanitize(&self) -> Self {
        Self {
            sync_mode: self.sync_mode,
            beats_per_clip: sanitize_beats_per_clip(self.beats_per_clip),
            beat_subdivision: sanitize_beat_subdivision(self.beat_subdivision),
            offset_sec: sanitize_beat_sync_offset_sec(self.offset_sec),
            downbeats_only: self.downbeats_only,
        }
    }
}

impl Default for BeatSyncConfig {
    /// The web defaults (`DEFAULT_BEAT_SYNC_CONFIG`,
    /// `audio-text-sync-engine.ts:21-27`): cut-to-beats, 4 beats per
    /// clip, subdivision 1, offset 0, all beats.
    fn default() -> Self {
        Self {
            sync_mode: BeatSyncMode::CutToBeats,
            beats_per_clip: DEFAULT_BEAT_SYNC_BEATS_PER_CLIP,
            beat_subdivision: DEFAULT_BEAT_SYNC_SUBDIVISION,
            offset_sec: 0.0,
            downbeats_only: false,
        }
    }
}

/// One clip considered by [`calculate_synced_timings`]: the fields the
/// web `ClipInfo` carries (`id`/`startTime`/`duration`,
/// `audio-text-sync-engine.ts:37-42`) plus the model fields the web
/// bridge's refusal checks and apply read (`in_point`, and the
/// retime/group/transition classes, folded per clip by the caller).
/// All times are timeline seconds except `in_point` (source seconds,
/// validated but unused by the planner — see the section docs).
#[derive(Debug, Clone, PartialEq)]
pub struct BeatSyncClipInput {
    /// Model clip id (the timing's match key on apply).
    pub id: String,
    /// Timeline start (`startTime`).
    pub start: f64,
    /// Timeline duration; at speed == 1 this equals the source span.
    pub duration: f64,
    /// Source in-point; preserved by the eventual apply, not moved
    /// or consumed by the planner.
    pub in_point: f64,
    /// Playback speed; anything `!= 1.0` (including NaN) is refused.
    pub speed: f64,
    /// Reversed playback is refused.
    pub reversed: bool,
    /// Freeze-framed clip is refused.
    pub frozen: bool,
    /// Clip on a grouped track is refused.
    pub grouped: bool,
    /// Clip whose track carries transitions is refused.
    pub has_transition: bool,
}

impl BeatSyncClipInput {
    /// A plain clip: speed 1, not reversed/frozen/grouped, no
    /// transitions. The caller sets the refusal fields from the model
    /// (track `group_id`/transitions fold into `grouped` /
    /// `has_transition` per clip).
    pub fn new(
        id: impl Into<String>,
        start: f64,
        duration: f64,
        in_point: f64,
    ) -> BeatSyncClipInput {
        BeatSyncClipInput {
            id: id.into(),
            start,
            duration,
            in_point,
            speed: 1.0,
            reversed: false,
            frozen: false,
            grouped: false,
            has_transition: false,
        }
    }
}

/// Planned placement for one clip: the native mirror of the web
/// `ClipTiming`'s output fields (`newStartTime`/`newDuration`,
/// `audio-text-sync-engine.ts:3-9`). `new_duration` is in timeline
/// seconds; the apply step writes `out_point = in_point +
/// new_duration` (in-point preserved) except in preserve-duration
/// mode, where it equals the clip's original duration.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncedTiming {
    /// [`BeatSyncClipInput::id`] of the planned clip.
    pub clip_id: String,
    /// New timeline start.
    pub new_start: f64,
    /// New timeline duration.
    pub new_duration: f64,
}

/// The web `getSubdividedBeats` (`audio-text-sync-engine.ts:188-212`)
/// over an already-cleaned (valid, sorted, deduped) timeline beat
/// slice: first the downbeats-only filter (`index % 4 == 0`, the web
/// 4/4 phase over the given list — see the section docs' phase
/// limitation), then subdivision — for each consecutive pair, emit
/// `subdivision` points `start + j * (interval / subdivision)` for
/// `j` in `0..<subdivision`, and finally the last beat. Subdivision
/// 1 (or fewer than 2 beats) returns the filtered list unchanged.
/// `config` is assumed sanitized (see [`BeatSyncConfig::sanitize`]).
fn subdivided_beat_times(beats: &[f64], config: &BeatSyncConfig) -> Vec<f64> {
    let filtered: Vec<f64> = if config.downbeats_only {
        beats
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 4 == 0)
            .map(|(_, time)| *time)
            .collect()
    } else {
        beats.to_vec()
    };
    let subdivision = usize::from(config.beat_subdivision.max(1));
    if subdivision == 1 || filtered.len() < 2 {
        return filtered;
    }
    let mut times = Vec::with_capacity((filtered.len() - 1) * subdivision + 1);
    for pair in filtered.windows(2) {
        let start = pair[0];
        let sub_interval = (pair[1] - pair[0]) / subdivision as f64;
        for step in 0..subdivision {
            times.push(start + step as f64 * sub_interval);
        }
    }
    if let Some(&last) = filtered.last() {
        times.push(last);
    }
    times
}

/// Plan beat-synced timings for `clips` against timeline-domain beat
/// times — the pure port of `BeatSyncEngine.calculateSyncedTimings`
/// (web cites in the section docs). The caller transforms stored
/// beats with [`beat_target_times`] first and passes one track's
/// sequence per call (see the section docs); `config` is sanitized
/// internally. Returns timings in clip-start order (the web sorted
/// order). Pure; writes nothing.
///
/// Math (web parity, adapted per the section docs):
///
/// - Common: beats are cleaned (finite, `>= 0.0`, sorted, exact
///   duplicates removed — the web cut path's Set/sort/filter,
///   :159-161, applied uniformly). Empty `clips` or no usable beats
///   yields `Ok(vec![])` (:73-75). The sanitized offset is added to
///   every boundary; boundaries shifted before 0 are dropped.
/// - Cut-to-beats (:150-186): stride = sanitized `beats_per_clip`.
///   Clip `i` (in start order) starts at boundary `i * stride` and
///   spans to boundary `(i + 1) * stride` (offset cancels in the
///   duration). Fewer than `clips * stride + 1` boundaries is a
///   whole-plan `Err` ("Not enough beats…"); a span longer than the
///   clip's duration (+1e-6) is a whole-plan `Err` ("Clip {i} is too
///   short…"); a span under 0.1 s is a whole-plan `Err`.
///   `beat_subdivision`/`downbeats_only` are ignored in this mode
///   (web `calculateBeatCuts` never subdivides).
/// - Preserve-duration (:99-109): start at the next boundary, keep
///   the clip's duration; advance one boundary per clip.
/// - One-per-beat (:111-125): start at the next boundary, duration =
///   span to the following boundary floored at 0.1 s (a clip landing
///   on the last boundary gets the 0.1 s floor — the web quirk,
///   pinned by a test); advance one boundary per clip.
/// - Smart (:127-143): span `round(duration / avg_interval)` beats
///   (avg over the subdivided list, :90; minimum 1), duration to
///   that boundary floored at 0.1 s; the next clip starts at the
///   boundary this clip ended on (shared boundary).
///
/// Non-cut modes stop when boundaries run out (web `break`, :94):
/// fewer timings than clips is `Ok`, never an error. Fewer than 2
/// subdivided boundaries is `Ok(vec![])` (:86-88).
///
/// Refusals (whole-plan `Err`, no partial timings — the `Err` names
/// the clip and its class): a clip with `speed != 1.0` (speed-keyframed
/// clips have no field here; the caller folds that model state into
/// one of the refusal fields), reversed, frozen, grouped, or
/// has-transition; a clip with no id; or invalid clip geometry
/// (non-finite/negative `start`/`in_point`, non-finite/negative
/// `duration`). Refusal/geometry checks run after the empty-beats
/// early return, matching the web empty result.
pub fn calculate_synced_timings(
    clips: &[BeatSyncClipInput],
    beats_timeline_domain: &[f64],
    config: &BeatSyncConfig,
) -> Result<Vec<SyncedTiming>, String> {
    if clips.is_empty() {
        return Ok(Vec::new());
    }
    // Cleaned timeline beats: valid times only, sorted, deduped
    // (web cut path :159-161, applied to every mode).
    let mut beats: Vec<f64> = beats_timeline_domain
        .iter()
        .filter_map(|&time| valid_time_sec(time))
        .collect();
    beats.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    beats.dedup();
    if beats.is_empty() {
        return Ok(Vec::new());
    }
    let config = config.sanitize();

    // Whole-plan refusals, in input order (web bridge :149-154,
    // extended to every mode — see the section docs).
    for clip in clips {
        if clip.id.is_empty() {
            return Err("beat sync refused for a clip with no id".to_string());
        }
        let id = clip.id.as_str();
        if clip.speed != 1.0 {
            return Err(format!(
                "clip {id}: speed-retimed clips cannot be beat-synced (speed = {}); reset speed to 1 before beat sync",
                clip.speed
            ));
        }
        if clip.reversed {
            return Err(format!(
                "clip {id}: reversed clips cannot be beat-synced; reset reverse before beat sync"
            ));
        }
        if clip.frozen {
            return Err(format!(
                "clip {id}: freeze-framed clips cannot be beat-synced; reset freeze frames before beat sync"
            ));
        }
        if clip.grouped {
            return Err(format!(
                "clip {id}: grouped clips cannot be beat-synced; ungroup the track before beat sync"
            ));
        }
        if clip.has_transition {
            return Err(format!(
                "clip {id}: clips on tracks with transitions cannot be beat-synced; remove track transitions before beat sync"
            ));
        }
        if valid_time_sec(clip.start).is_none()
            || valid_time_sec(clip.in_point).is_none()
            || !clip.duration.is_finite()
            || clip.duration < 0.0
        {
            return Err(format!(
                "clip {id}: invalid clip timing for beat sync (start = {}, duration = {}, in_point = {})",
                clip.start, clip.duration, clip.in_point
            ));
        }
    }

    // Web sorts a copy by start time (:81, :168); stable for ties.
    let mut sorted: Vec<&BeatSyncClipInput> = clips.iter().collect();
    sorted.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(Ordering::Equal));

    if config.sync_mode == BeatSyncMode::CutToBeats {
        let stride = usize::from(config.beats_per_clip);
        // Shifted boundaries; the web upper filter
        // (`time + offset <= duration`, :162) has no parameter here —
        // the caller pre-filters to the audible span (section docs).
        let boundaries: Vec<f64> = beats
            .iter()
            .map(|time| time + config.offset_sec)
            .filter(|time| time.is_finite() && *time >= 0.0)
            .collect();
        let needed = sorted.len().saturating_mul(stride).saturating_add(1);
        if boundaries.len() < needed {
            return Err(
                "Not enough beats for every clip. Choose fewer beats per clip or a longer music clip."
                    .to_string(),
            );
        }
        let mut timings = Vec::with_capacity(sorted.len());
        for (index, clip) in sorted.iter().enumerate() {
            let start_index = index * stride;
            let end_index = (index + 1) * stride;
            let new_start = boundaries[start_index];
            let new_duration = boundaries[end_index] - boundaries[start_index];
            if new_duration > clip.duration + 0.000001 {
                return Err(format!(
                    "Clip {} is too short for {stride} beats. Extend its trim or choose fewer beats per clip.",
                    index + 1
                ));
            }
            if !new_start.is_finite() || new_start < 0.0 || new_duration < MIN_BEAT_SYNC_DURATION_SEC {
                return Err(
                    "Beat intervals must be at least 0.1 seconds and start on the timeline."
                        .to_string(),
                );
            }
            timings.push(SyncedTiming {
                clip_id: clip.id.clone(),
                new_start,
                new_duration,
            });
        }
        return Ok(timings);
    }

    // Non-cut modes: subdivide/downbeat-filter first (:82, :188-212),
    // then shift by the offset (:96) — here the beats are already
    // timeline-domain, so only the offset is added.
    let subdivided = subdivided_beat_times(&beats, &config);
    let boundaries: Vec<f64> = subdivided
        .iter()
        .map(|time| time + config.offset_sec)
        .filter(|time| time.is_finite() && *time >= 0.0)
        .collect();
    if subdivided.len() < 2 || boundaries.len() < 2 {
        return Ok(Vec::new());
    }
    // Web average over the (pre-offset, pre-filter) subdivided list
    // (:90); the offset cancels in the subtraction.
    let avg_beat_interval = (subdivided[subdivided.len() - 1] - subdivided[0])
        / (subdivided.len() - 1) as f64;

    let mut timings: Vec<SyncedTiming> = Vec::new();
    let mut current_beat_index: usize = 0;
    for clip in &sorted {
        if current_beat_index >= boundaries.len() {
            break;
        }
        let beat_time = boundaries[current_beat_index];
        match config.sync_mode {
            BeatSyncMode::PreserveDuration => {
                timings.push(SyncedTiming {
                    clip_id: clip.id.clone(),
                    new_start: beat_time,
                    new_duration: sanitize_sec(clip.duration),
                });
                current_beat_index += 1;
            }
            BeatSyncMode::OnePerBeat => {
                let next_beat_index = (current_beat_index + 1).min(boundaries.len() - 1);
                let beat_duration = boundaries[next_beat_index] - beat_time;
                let new_duration = beat_duration.max(MIN_BEAT_SYNC_DURATION_SEC);
                if !new_duration.is_finite() {
                    return Err(
                        "Beat intervals must be at least 0.1 seconds and start on the timeline."
                            .to_string(),
                    );
                }
                timings.push(SyncedTiming {
                    clip_id: clip.id.clone(),
                    new_start: beat_time,
                    new_duration,
                });
                current_beat_index += 1;
            }
            BeatSyncMode::Smart => {
                let rounded = (clip.duration / avg_beat_interval).round();
                let beats_to_span = if !(rounded >= 1.0) {
                    1usize
                } else if rounded > usize::MAX as f64 {
                    usize::MAX
                } else {
                    rounded as usize
                };
                let end_beat_index =
                    current_beat_index.saturating_add(beats_to_span).min(boundaries.len() - 1);
                let new_duration =
                    (boundaries[end_beat_index] - beat_time).max(MIN_BEAT_SYNC_DURATION_SEC);
                if !new_duration.is_finite() {
                    return Err(
                        "Beat intervals must be at least 0.1 seconds and start on the timeline."
                            .to_string(),
                    );
                }
                timings.push(SyncedTiming {
                    clip_id: clip.id.clone(),
                    new_start: beat_time,
                    new_duration,
                });
                current_beat_index = end_beat_index;
            }
            BeatSyncMode::CutToBeats => unreachable!("cut-to-beats handled above"),
        }
    }
    Ok(timings)
}

/// Web-parity preview text for `timings`: the panel's first-5 list
/// (`AudioTextSyncPanel.tsx:305-331`) as plain lines —
/// `Clip {n}: {new_start:.2}s – {new_start + new_duration:.2}s` for
/// the first [`BEAT_SYNC_PREVIEW_MAX_ROWS`] timings (1-based, in
/// slice order), plus a trailing `...and {remaining} more` line when
/// there are more. The dash is the web's en dash with spaces; times
/// are raw seconds at 2 decimals (`toFixed(2)`), not timecodes.
/// Empty input yields `""` (the web panel shows no preview card).
/// Pure.
pub fn format_beat_sync_preview(timings: &[SyncedTiming]) -> String {
    if timings.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for (index, timing) in timings.iter().take(BEAT_SYNC_PREVIEW_MAX_ROWS).enumerate() {
        lines.push(format!(
            "Clip {}: {:.2}s – {:.2}s",
            index + 1,
            timing.new_start,
            timing.new_start + timing.new_duration
        ));
    }
    if timings.len() > BEAT_SYNC_PREVIEW_MAX_ROWS {
        lines.push(format!(
            "...and {} more",
            timings.len() - BEAT_SYNC_PREVIEW_MAX_ROWS
        ));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Beat detection: pure-core port of the web `BeatDetectionEngine`
// ---------------------------------------------------------------------------
//
// Web sources read for this port (no autocorrelation and no spectral flux
// anywhere in the web engine — contrary to the brief's first guess):
//
// - `packages/core/src/audio/beat-detection-engine.ts`
//   `DEFAULT_BEAT_DETECTION_CONFIG` (minBpm 60, maxBpm 200, sensitivity
//   0.5, windowSize 2048, hopSize 512); `detectOnsets` (RMS energies ->
//   smoothing -> per-frame adaptive threshold -> peak rules + 100 ms
//   minimum spacing; onset time = frame start `i * hopSize / sampleRate`);
//   `calculateAdaptiveThreshold` (window ±50 frames, median/mean blend);
//   `calculateBpm` (onset-interval histogram voting at 1 bpm resolution
//   with double-tempo weight 0.5 and half-tempo weight 0.3, confidence
//   from expected-vs-actual beat counts); `generateBeats` (phase from the
//   first onset, grid step `60 / bpm`, snap to the nearest onset within
//   `0.3 * beatInterval`, strength 1 snapped / 0.5 grid-only);
//   `detectDownbeats` (every 4th beat from the first strong beat).
// - `packages/core/src/wasm/beat-detection/assembly/index.ts` (and its JS
//   fallback twin in `.../wasm/beat-detection/index.ts`):
//   `computeRMSEnergies` = sqrt(mean of squares over the window) with
//   `numFrames = floor((samples - window) / hop)` (no `+1` frame);
//   `smoothArray` 5-tap mean with edge clamping (still divided by 5);
//   `calculateMedian` / `calculateMean` over the threshold window.
// - `apps/web/src/bridges/beat-sync-bridge.ts` `convertToBeatMarkers`:
//   the final persisted flag is
//   `downbeatSet.has(beat.time) || beat.index % 4 === 0` — i.e. the raw
//   `detectDownbeats` phase *unioned* with the plain index-%4 grid rule.
//
// Deliberate native deviations (each pinned by a test):
//
// - Silence / steady tone / too few onsets yield *no* beats
//   (`detect_beats` -> `None`, `estimate_tempo_bpm` -> `None`,
//   `beats_from_tempo` with no onsets -> empty). The web engine instead
//   falls back to `{ bpm: 120, confidence: 0 }` and `generateBeats` then
//   fabricates a full-strength-0.5 grid even for silence; the native
//   contract (silence -> empty, steady tone -> no beats) forbids that.
// - [`detect_beats`] time-scales the web window/hop *durations*
//   (2048/512 samples at the 44.1 kHz reference rate) to the caller's
//   sample rate. The web sample counts are only meaningful near their
//   AudioBuffer rate: at the app's 8 kHz mono decode, a 2048-sample
//   window / 512-sample hop (256 ms / 64 ms) smears clicks so completely
//   that the (otherwise exact) web peak rules find no onsets at all.
//   [`onset_strength`] itself keeps the web counts' ratio: the caller
//   picks `hop` (in samples) and the window is `4 * hop` (2048/512).
// - Non-finite samples contribute 0 to the RMS sums (web propagates
//   them); arithmetic otherwise mirrors the web in `f64` over the same
//   `f32` envelope values.

/// Web engine tempo range lower bound (`minBpm` in
/// `beat-detection-engine.ts` `DEFAULT_BEAT_DETECTION_CONFIG`): 60 bpm.
pub const BEAT_MIN_BPM: f64 = 60.0;

/// Web engine tempo range upper bound (`maxBpm`): 200 bpm.
pub const BEAT_MAX_BPM: f64 = 200.0;

/// Web engine default onset sensitivity (`sensitivity`): 0.5.
pub const BEAT_DEFAULT_SENSITIVITY: f64 = 0.5;

/// Web engine default analysis window in samples (`windowSize`): 2048,
/// at the reference rate below.
pub const BEAT_DEFAULT_WINDOW_SIZE: usize = 2048;

/// Web engine default hop in samples (`hopSize`): 512, at the reference
/// rate below. The window/hop ratio is 4 (see [`onset_strength`]).
pub const BEAT_DEFAULT_HOP_SIZE: usize = 512;

/// Sample rate the web window/hop counts are calibrated for (the typical
/// web `AudioBuffer` rate the counts were tuned at). [`detect_beats`]
/// preserves the window/hop *durations* implied by these counts.
pub const BEAT_REFERENCE_SAMPLE_RATE: f64 = 44100.0;

/// Web `smoothArray` window in frames (the engine smooths with 5).
pub const BEAT_SMOOTH_WINDOW: usize = 5;

/// Minimum spacing between detected onsets, in seconds (web: 100 ms, to
/// avoid echoes/reverb registering as separate onsets).
pub const BEAT_MIN_ONSET_SPACING_SEC: f64 = 0.1;

/// Strength of a grid beat snapped to a nearby onset (web
/// `generateBeats`: `strength = nearestOnset !== null ? 1 : 0.5`).
pub const BEAT_ONSET_STRENGTH: f64 = 1.0;

/// Strength of a grid beat with no onset within the snap tolerance
/// (web `generateBeats`: 0.5).
pub const BEAT_GRID_STRENGTH: f64 = 0.5;

/// One tempo estimate: the winning histogram tempo and the web
/// confidence (`1 - |expected - actual| / expected`, clamped to
/// `[0, 1]`, where expected = `duration * bpm / 60` and actual is the
/// onset count). This is the `(bpm, confidence)` half of the web
/// `calculateBpm` result, carried for the app worker to persist into
/// `Timeline.beat_analysis` (whose typed carrier does not exist yet —
/// the model field is still `Option<Value>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoEstimate {
    pub bpm: f64,
    pub confidence: f64,
}

/// Full result of [`detect_beats`], mirroring the web
/// `BeatAnalysisResult` (`bpm`/`confidence`/`beats`/`duration`/
/// `downbeats`): `beats` are the persisted-form [`BeatMarker`]s with
/// the bridge downbeat rule already merged into `is_downbeat`, and
/// `downbeat_times` are the times of the beats so flagged (the union
/// of the web `detectDownbeats` phase and `index % 4 == 0` — see the
/// section docs). `duration_sec` is the decoded sample duration.
#[derive(Debug, Clone, PartialEq)]
pub struct BeatDetectionResult {
    pub bpm: f64,
    pub confidence: f64,
    pub beats: Vec<BeatMarker>,
    pub duration_sec: f64,
    pub downbeat_times: Vec<f64>,
}

/// RMS energies of `samples` exactly as the web WASM/JS
/// `computeRMSEnergies`: frame `f` covers
/// `samples[f * hop .. f * hop + window]`, energy =
/// `sqrt(sum(s^2) / window)`, and the frame count is
/// `floor((len - window) / hop)` — note *no* `+1`, so the final partial
/// frame (starting at `len - window`) is dropped, matching the web.
/// Empty when `window`/`hop` is 0 or `samples` is shorter than `window`
/// (the web would throw constructing a negative-length array; the
/// native core returns no frames). Non-finite samples count as 0.
/// Sums accumulate in `f64` (the web accumulates in `f32`; the values
/// agree to `f32` rounding of the result).
fn rms_energies(samples: &[f32], window: usize, hop: usize) -> Vec<f32> {
    if window == 0 || hop == 0 || samples.len() < window {
        return Vec::new();
    }
    let num_frames = (samples.len() - window) / hop;
    let mut energies = Vec::with_capacity(num_frames);
    for frame in 0..num_frames {
        let start = frame * hop;
        let mut sum = 0.0_f64;
        for &sample in &samples[start..start + window] {
            if sample.is_finite() {
                let value = f64::from(sample);
                sum += value * value;
            }
        }
        energies.push((sum / window as f64).sqrt() as f32);
    }
    energies
}

/// The web `smoothArray`: a moving average of `window` taps (5), with
/// out-of-range indices clamped to the nearest edge value and the sum
/// still divided by the full `window` (edges are biased toward the
/// edge value, not renormalized).
fn smooth_envelope(energies: &[f32], window: usize) -> Vec<f32> {
    if energies.is_empty() || window == 0 {
        return Vec::new();
    }
    let half = window >> 1;
    let len = energies.len();
    let mut smoothed = Vec::with_capacity(len);
    for i in 0..len {
        let start = i as i64 - half as i64;
        let end = i as i64 + half as i64;
        let mut total = 0.0_f64;
        for j in start..=end {
            let idx = j.clamp(0, len as i64 - 1) as usize;
            total += f64::from(energies[idx]);
        }
        smoothed.push((total / window as f64) as f32);
    }
    smoothed
}

/// Median of one threshold window (web `calculateMedian`): odd lengths
/// take the middle value, even lengths average the two middle values.
fn median_of(values: &[f32]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mid = sorted.len() >> 1;
    if sorted.len() % 2 == 1 {
        f64::from(sorted[mid])
    } else {
        (f64::from(sorted[mid - 1]) + f64::from(sorted[mid])) * 0.5
    }
}

/// Per-frame adaptive thresholds exactly as the web
/// `calculateAdaptiveThreshold`: for frame `i` the context is
/// `energies[max(0, i - 50) .. min(len, i + 50)]` (JS `slice(start, end)`
/// semantics — `end` exclusive, so an interior window holds 99 values),
/// `threshold = median + (mean - median) * (1 - sensitivity)`, finally
/// scaled by `(1.5 - sensitivity * 0.5)`.
fn adaptive_thresholds(energies: &[f32], sensitivity: f64) -> Vec<f64> {
    const MEDIAN_WINDOW: usize = 50;
    let mut thresholds = Vec::with_capacity(energies.len());
    for i in 0..energies.len() {
        let start = i.saturating_sub(MEDIAN_WINDOW);
        let end = (i + MEDIAN_WINDOW).min(energies.len());
        let context = &energies[start..end];
        let median = median_of(context);
        let mean = if context.is_empty() {
            0.0
        } else {
            context.iter().map(|&v| f64::from(v)).sum::<f64>() / context.len() as f64
        };
        let threshold = median + (mean - median) * (1.0 - sensitivity);
        thresholds.push(threshold * (1.5 - sensitivity * 0.5));
    }
    thresholds
}

/// Web onset peak-picking over an onset-strength envelope (the second
/// half of `detectOnsets`): a frame is an onset when it is a local
/// maximum (`> prev` and `>= next`), exceeds its adaptive threshold,
/// rises over the previous frame by more than `0.3 * threshold`, and is
/// at least `floor(fps * 0.1)` frames after the previous onset
/// (`lastOnsetFrame` starts at -10, as in the web). Onset times are
/// frame starts: `index / fps`.
fn onset_times_from_envelope(envelope: &[f32], fps: f64) -> Vec<f64> {
    if !fps.is_finite() || fps <= 0.0 || envelope.len() < 3 {
        return Vec::new();
    }
    let thresholds = adaptive_thresholds(envelope, BEAT_DEFAULT_SENSITIVITY);
    let min_frames_between = (fps * BEAT_MIN_ONSET_SPACING_SEC).floor() as i64;
    let mut onsets = Vec::new();
    let mut last_onset_frame: i64 = -10;
    for i in 1..envelope.len() - 1 {
        let current = f64::from(envelope[i]);
        let prev = f64::from(envelope[i - 1]);
        let next = f64::from(envelope[i + 1]);
        let local_threshold = thresholds[i];
        let is_local_max = current > prev && current >= next;
        let is_above_threshold = current > local_threshold;
        let has_rise = current - prev > local_threshold * 0.3;
        let not_too_close = i as i64 - last_onset_frame >= min_frames_between;
        if is_local_max && is_above_threshold && has_rise && not_too_close {
            onsets.push(i as f64 / fps);
            last_onset_frame = i as i64;
        }
    }
    onsets
}

/// Onset-strength envelope of mono `samples`: the web RMS energies
/// (`computeRMSEnergies`) smoothed with the web 5-tap `smoothArray`, at
/// one value per hop. This is the envelope the web feeds to its peak
/// picker — *not* a spectral-flux difference (the web's rise rule
/// `current - prev > 0.3 * threshold` supplies the flux-like gating at
/// peak-picking time).
///
/// `hop` is in *samples*; the analysis window is `4 * hop` (the web
/// 2048/512 ratio), so at 44.1 kHz the web defaults are reproduced by
/// `hop = 512`, while e.g. an 8 kHz stream wants `hop ≈ 93` for the
/// same ~11.6 ms hop time. Frame `i` starts at sample `i * hop`
/// (time `i * hop / sample_rate`); the frame count is
/// `floor((len - window) / hop)` (see `rms_energies`). Returns empty
/// for `sample_rate == 0`, `hop == 0`, or audio shorter than one
/// window. Non-finite samples count as 0. Pure.
pub fn onset_strength(samples: &[f32], sample_rate: u32, hop: usize) -> Vec<f32> {
    if sample_rate == 0 || hop == 0 {
        return Vec::new();
    }
    let window = hop.saturating_mul(4);
    let energies = rms_energies(samples, window, hop);
    smooth_envelope(&energies, BEAT_SMOOTH_WINDOW)
}

/// Detected onset times (seconds, ascending) in mono `samples`: the
/// web `detectOnsets` pipeline — [`onset_strength`] envelope plus the
/// adaptive-threshold peak rules (see `onset_times_from_envelope`).
/// `hop` is in samples (window `4 * hop`, as in [`onset_strength`]);
/// onset times are frame starts `i * hop / sample_rate`. Empty for
/// invalid parameters and for silence / steady tones (no frame passes
/// the local-maximum + rise rules). Pure.
pub fn detect_onset_times(samples: &[f32], sample_rate: u32, hop: usize) -> Vec<f64> {
    if sample_rate == 0 || hop == 0 {
        return Vec::new();
    }
    let envelope = onset_strength(samples, sample_rate, hop);
    let fps = f64::from(sample_rate) / hop as f64;
    onset_times_from_envelope(&envelope, fps)
}

/// One tempo-histogram candidate: `(bpm, accumulated_weight)`.
type BpmCandidate = (i64, f64);

/// One histogram vote (web `calculateBpm`): round to the nearest integer
/// bpm (1 bpm resolution) and accumulate `weight` when it falls inside
/// the web `[60, 200]` range. Candidates keep first-insertion order so
/// the strict-`>` winner scan breaks ties exactly like the web `Map`.
fn add_bpm_candidate(candidates: &mut Vec<BpmCandidate>, bpm: f64, weight: f64) {
    let rounded = bpm.round();
    if !(BEAT_MIN_BPM..=BEAT_MAX_BPM).contains(&rounded) {
        return;
    }
    let rounded = rounded as i64;
    match candidates.iter_mut().find(|(best, _)| *best == rounded) {
        Some(entry) => entry.1 += weight,
        None => candidates.push((rounded, weight)),
    }
}

/// Web `calculateBpm` core over onset *times*: consecutive intervals
/// inside `[60 / maxBpm, 60 / minBpm]` (0.3–1.0 s) vote for
/// `round(60 / interval)` (weight 1), `round(120 / interval)` (0.5) and
/// `round(30 / interval)` (0.3); the highest score wins (earliest
/// inserted on ties). Confidence is the web expected-vs-actual ratio.
///
/// Native gate (deliberate deviation, see the section docs): fewer
/// than 4 onsets, or fewer than 3 in-range intervals, yields `None`
/// instead of the web's fabricated `{ bpm: 120, confidence: 0 }`.
fn tempo_from_onset_times(onsets: &[f64], duration_sec: f64) -> Option<TempoEstimate> {
    if onsets.len() < 4 || !duration_sec.is_finite() || duration_sec <= 0.0 {
        return None;
    }
    let min_interval = 60.0 / BEAT_MAX_BPM;
    let max_interval = 60.0 / BEAT_MIN_BPM;
    let valid_intervals: Vec<f64> = onsets
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|interval| *interval >= min_interval && *interval <= max_interval)
        .collect();
    if valid_intervals.len() < 3 {
        return None;
    }
    let mut candidates: Vec<BpmCandidate> = Vec::new();
    for interval in &valid_intervals {
        add_bpm_candidate(&mut candidates, 60.0 / interval, 1.0);
        add_bpm_candidate(&mut candidates, 120.0 / interval, 0.5);
        add_bpm_candidate(&mut candidates, 30.0 / interval, 0.3);
    }
    let mut best_bpm = 120_i64;
    let mut best_score = 0.0_f64;
    for &(bpm, score) in &candidates {
        if score > best_score {
            best_score = score;
            best_bpm = bpm;
        }
    }
    let bpm = best_bpm as f64;
    let expected_beats = duration_sec * bpm / 60.0;
    let confidence = if expected_beats > 0.0 {
        (1.0 - (expected_beats - onsets.len() as f64).abs() / expected_beats)
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(TempoEstimate { bpm, confidence })
}

/// Tempo estimate from an onset-strength envelope: peak-pick the
/// envelope with the web rules (see `onset_times_from_envelope`, at
/// `fps` frames per second = `sample_rate / hop`), then run the web
/// interval-histogram vote ([`tempo_from_onset_times`], with the
/// envelope duration `len / fps` standing in for the audio duration).
///
/// Note this is the web's *interval voting*, not an autocorrelation of
/// the envelope: the envelope only supplies onset times. Returns
/// `None` for an invalid `fps` and whenever the web gates trip
/// (silence, steady tone, < 4 onsets, < 3 in-range intervals) — never
/// the web's fallback 120 bpm. Pure.
pub fn estimate_tempo(onset_env: &[f32], fps: f64) -> Option<TempoEstimate> {
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    let onsets = onset_times_from_envelope(onset_env, fps);
    let duration_sec = onset_env.len() as f64 / fps;
    tempo_from_onset_times(&onsets, duration_sec)
}

/// BPM-only form of [`estimate_tempo`]: `Some(bpm)` in the web range
/// `[60, 200]` at 1 bpm resolution, or `None` when no tempo can be
/// estimated (see [`estimate_tempo`] for the gates). Pure.
pub fn estimate_tempo_bpm(onset_env: &[f32], fps: f64) -> Option<f64> {
    estimate_tempo(onset_env, fps).map(|estimate| estimate.bpm)
}

/// Nearest onset to `time` strictly within `tolerance` (web
/// `findNearestOnset`: the running minimum starts at the tolerance and
/// only a strictly smaller distance replaces it, so a distance exactly
/// equal to the tolerance does *not* snap).
fn nearest_onset(time: f64, onsets: &[f64], tolerance: f64) -> Option<f64> {
    let mut nearest = None;
    let mut min_dist = tolerance;
    for &onset in onsets {
        let dist = (onset - time).abs();
        if dist < min_dist {
            min_dist = dist;
            nearest = Some(onset);
        }
    }
    nearest
}

/// Beat grid for a known `bpm` over `[0, duration_sec)`, phase-aligned
/// and snapped to `onsets` exactly as the web `generateBeats` +
/// `detectDownbeats` + bridge `convertToBeatMarkers`:
///
/// - Phase: `first = onsets[0]`, shifted by whole beat intervals to
///   `first - round(first / interval) * interval`, then raised by
///   whole intervals while negative — the grid is congruent to the
///   first onset modulo the interval. The grid then steps by
///   `60 / bpm` (accumulated by repeated addition, as in the web)
///   while `< duration_sec`.
/// - Each grid point snaps to the nearest onset strictly within
///   `0.3 * interval` (its time *and* strength
///   [`BEAT_ONSET_STRENGTH`] = 1.0), else it keeps the grid time with
///   strength [`BEAT_GRID_STRENGTH`] = 0.5. `index` counts 0, 1, 2, …
/// - Downbeats: the web `detectDownbeats` phase (every 4th beat from
///   the first strong (`strength > 0.7`) beat, or from beat 0 when
///   there is none / fewer than 4 beats) unioned with the bridge rule
///   `index % 4 == 0` gives `is_downbeat`.
///
/// `onsets` are validated (`valid_time_sec`), dropped when past
/// `duration_sec`, and sorted (duplicates are harmless to the snap
/// scan). Returns an
/// empty vec when `bpm` is outside the web engine range `[60, 200]`
/// (the only range [`estimate_tempo`] can produce; manual arbitrary
/// grids remain [`beats_from_times`]' job), when `duration_sec` is not
/// positive/finite, or when no valid onset is given — a native gate
/// deviating from the web, which would fabricate a grid from nothing
/// (silence must yield no beats). Pure.
pub fn beats_from_tempo(bpm: f64, duration_sec: f64, onsets: &[f64]) -> Vec<BeatMarker> {
    if !bpm.is_finite()
        || !(BEAT_MIN_BPM..=BEAT_MAX_BPM).contains(&bpm)
        || !duration_sec.is_finite()
        || duration_sec <= 0.0
    {
        return Vec::new();
    }
    let mut valid_onsets: Vec<f64> = onsets
        .iter()
        .filter_map(|&time_sec| valid_time_sec(time_sec))
        .filter(|&time_sec| time_sec <= duration_sec)
        .collect();
    if valid_onsets.is_empty() {
        return Vec::new();
    }
    valid_onsets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

    let beat_interval = 60.0 / bpm;
    if !beat_interval.is_finite() || beat_interval <= 0.0 {
        return Vec::new();
    }
    // Web phase alignment from the first onset.
    let first_onset = valid_onsets[0];
    let offset_beats = (first_onset / beat_interval).round();
    let mut time = first_onset - offset_beats * beat_interval;
    if !time.is_finite() {
        return Vec::new();
    }
    while time < 0.0 {
        time += beat_interval;
    }

    // (time, strength, index) grid with onset snapping.
    let mut generated: Vec<(f64, f64, i64)> = Vec::new();
    let mut beat_index: i64 = 0;
    while time < duration_sec {
        let nearest = nearest_onset(time, &valid_onsets, beat_interval * 0.3);
        let (beat_time, strength) = match nearest {
            Some(onset) => (onset, BEAT_ONSET_STRENGTH),
            None => (time, BEAT_GRID_STRENGTH),
        };
        generated.push((beat_time, strength, beat_index));
        beat_index += 1;
        time += beat_interval;
    }

    // Web detectDownbeats: phase anchored at the first strong beat.
    let raw_downbeat_times: Vec<f64> = if generated.len() < 4 {
        generated
            .iter()
            .enumerate()
            .filter(|(position, _)| position % 4 == 0)
            .map(|(_, beat)| beat.0)
            .collect()
    } else {
        let first_strong_time = generated
            .iter()
            .find(|beat| beat.1 > 0.7)
            .map(|beat| beat.0);
        let first_index = match first_strong_time {
            Some(strong_time) => generated
                .iter()
                .position(|beat| beat.0 == strong_time)
                .unwrap_or(0),
            None => 0,
        };
        (first_index..generated.len())
            .step_by(4)
            .map(|position| generated[position].0)
            .collect()
    };

    // Bridge merge: raw downbeat phase union `index % 4 == 0`.
    generated
        .iter()
        .map(|&(beat_time, strength, index)| {
            let is_downbeat = raw_downbeat_times.contains(&beat_time) || index % 4 == 0;
            beat_marker_with(beat_time, strength, index, is_downbeat)
        })
        .collect()
}

/// Hop (samples) preserving the web hop *duration* (512 samples at
/// [`BEAT_REFERENCE_SAMPLE_RATE`]) at `sample_rate`, at least 1.
fn default_beat_hop(sample_rate: u32) -> usize {
    let hop = (f64::from(sample_rate) * BEAT_DEFAULT_HOP_SIZE as f64
        / BEAT_REFERENCE_SAMPLE_RATE)
        .round();
    if hop < 1.0 {
        1
    } else {
        hop as usize
    }
}

/// Detect beats in already-decoded mono `samples` at `sample_rate`:
/// the full web `analyzeAudioBuffer` pipeline (`onset_strength` ->
/// peak picking -> interval-histogram tempo -> `beats_from_tempo`),
/// with the window/hop durations time-scaled from the web reference
/// rate (see the section docs) and the web confidence computed over
/// the true sample duration.
///
/// Returns `None` — *no beats at all*, never a fabricated grid — for
/// an invalid sample rate, empty/short audio, silence, a steady tone,
/// or any signal whose onsets trip the web gates (< 4 onsets or < 3
/// in-range intervals). `Some` carries the tempo, confidence, the
/// beat grid with merged downbeat flags, and the flagged downbeat
/// times. Pure; decoding files and persisting the result into
/// `Timeline.beat_markers` / `Timeline.beat_analysis` is the app
/// worker's job (see the module docs).
pub fn detect_beats(samples: &[f32], sample_rate: u32) -> Option<BeatDetectionResult> {
    if sample_rate == 0 || samples.is_empty() {
        return None;
    }
    let duration_sec = samples.len() as f64 / f64::from(sample_rate);
    let hop = default_beat_hop(sample_rate);
    let envelope = onset_strength(samples, sample_rate, hop);
    if envelope.is_empty() {
        return None;
    }
    let fps = f64::from(sample_rate) / hop as f64;
    let onsets = onset_times_from_envelope(&envelope, fps);
    let tempo = tempo_from_onset_times(&onsets, duration_sec)?;
    let beats = beats_from_tempo(tempo.bpm, duration_sec, &onsets);
    if beats.is_empty() {
        return None;
    }
    let downbeat_times = beats
        .iter()
        .filter(|beat| beat.is_downbeat)
        .map(|beat| beat.time)
        .collect();
    Some(BeatDetectionResult {
        bpm: tempo.bpm,
        confidence: tempo.confidence,
        beats,
        duration_sec,
        downbeat_times,
    })
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// Which tab of the markers panel is showing (T3089; T3054 audit S4,
/// web `markerScope: "sequence" | "clips"` in
/// `editor-workspace-store.ts:71-73`). This is the *panel display*
/// scope and is distinct from [`ClipMarkerScope`], which says where
/// an individual resolved clip marker came from (the media item's
/// master list vs the clip instance's own list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkersPanelScope {
    /// The sequence (`project.timeline.markers`) list — the panel's
    /// original and default view.
    #[default]
    Sequence,
    /// The flattened clip+master marker list (see
    /// [`flatten_clip_markers`]), seeded into
    /// [`MarkersPanelState::clip_rows`] by the caller.
    Clips,
}

impl MarkersPanelScope {
    /// Both tabs, in tab-bar order.
    pub const ALL: [Self; 2] = [Self::Sequence, Self::Clips];

    /// Whether this is the Clips tab.
    pub fn is_clips(self) -> bool {
        self == Self::Clips
    }

    /// Whether this is the Sequence tab.
    pub fn is_sequence(self) -> bool {
        self == Self::Sequence
    }

    /// Tab-bar label (`"Sequence"` / `"Clips"`, web
    /// `MarkersPanel.tsx:202-216`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Sequence => "Sequence",
            Self::Clips => "Clips",
        }
    }

    /// Web store spelling (`"sequence"` / `"clips"`).
    pub fn web_spelling(self) -> &'static str {
        match self {
            Self::Sequence => "sequence",
            Self::Clips => "clips",
        }
    }

    /// Parse a web store spelling; `None` for anything else (case
    /// matters, matching the web union type).
    pub fn from_web_spelling(spelling: &str) -> Option<Self> {
        match spelling {
            "sequence" => Some(Self::Sequence),
            "clips" => Some(Self::Clips),
            _ => None,
        }
    }
}

/// The list a clip marker must be written back to (T3054 audit S2/S4):
/// a clip-scope row routes to its clip instance, a master-scope row
/// to its media item (`targetOf` in web `ClipMarkersList.tsx:42-49`).
/// The panel only ever *produces* these targets (in
/// [`ClipMarkersPanelOutcome`]); resolving them against the typed
/// project is the app's write-back job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipMarkerTarget {
    /// `Clip.markers` of the clip instance with this id.
    Clip(String),
    /// `MediaItem.markers` of the media item with this id.
    Media(String),
}

impl ClipMarkerTarget {
    /// The clip or media id, whichever variant this is.
    pub fn id(&self) -> &str {
        match self {
            Self::Clip(id) | Self::Media(id) => id.as_str(),
        }
    }

    /// Whether this targets a media item's master list.
    pub fn is_media(self) -> bool {
        matches!(self, Self::Media(_))
    }
}

/// Stable identity of one flattened clip-marker row (T3089): the clip
/// instance, the scope list the marker came from, and the marker id.
/// The clip id + scope are load-bearing because the *same* master
/// marker repeats once per instance (and could in principle share an
/// id with a clip-own marker on the same instance) — a bare marker id
/// (or a row index into a per-frame re-derived list) does not
/// identify a row across frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipMarkerRowKey {
    /// Clip instance the row was resolved against (`clip.id`).
    pub clip_id: String,
    /// Which list the marker came from.
    pub scope: ClipMarkerScope,
    /// Stored marker id (`marker.id`).
    pub marker_id: String,
}

/// A clip-marker rename requested from the panel (T3089): apply
/// `label` to the marker `marker_id` in the list `target` points at.
/// Produced by the Clips-scope label editor; the app applies it to
/// the typed model (STOP-report T3089 — no model access exists in
/// this module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipMarkerRename {
    /// List to rename in (clip instance or media item).
    pub target: ClipMarkerTarget,
    /// Stored marker to rename.
    pub marker_id: String,
    /// New label (already trimmed by the panel; blank renames are
    /// rejected panel-side and never produce this).
    pub label: String,
}

/// A clip-marker deletion requested from the panel (T3089): remove
/// the marker `marker_id` from the list `target` points at. For a
/// master row the target is the media item, so every instance loses
/// the marker on the next flatten — the panel-local row removal is
/// only the immediate display mirror of that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipMarkerDelete {
    /// List to delete from (clip instance or media item).
    pub target: ClipMarkerTarget,
    /// Stored marker to remove.
    pub marker_id: String,
}

/// What one frame of the Clips-scope panel asked for (T3054 audit
/// S4 §3.5): a seek the caller applies to the playhead, and at most
/// one rename and one delete for the caller's typed-model write-back
/// to apply. `render_clip_markers_panel` returns this directly;
/// `render_markers_panel` (whose signature returns only the seek)
/// stashes the rename/delete in the panel state's pending slots for
/// [`MarkersPanelState::take_pending_clip_outcome`] to drain.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClipMarkersPanelOutcome {
    /// Timeline seconds a clicked clip row seeks to (clamped to the
    /// timeline duration the panel was given).
    pub seek_timeline_sec: Option<f64>,
    /// Rename requested by the selected-row label editor, if any.
    pub rename: Option<ClipMarkerRename>,
    /// Deletion requested by a row/selected Delete button, if any.
    pub delete: Option<ClipMarkerDelete>,
}

/// State for the markers panel prototype: the marker list, the selected
/// marker index, and the draft label for the add-at-playhead row,
/// plus (T3089) the Sequence/Clips display scope and the Clips-scope
/// rows snapshot with its key-based selection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MarkersPanelState {
    pub markers: Vec<MarkerView>,
    /// Index into `markers` of the selected marker, if any (always in
    /// bounds after every mutating method on this type).
    pub selected: Option<usize>,
    /// Draft label for the next added marker; blank falls back to
    /// [`default_label_for_count`]. Cleared after a successful add.
    pub draft_label: String,
    /// Active panel tab (Sequence by default). Switching tabs keeps
    /// both selections and both lists intact.
    pub scope: MarkersPanelScope,
    /// Panel-local snapshot of the flattened clip+master rows shown
    /// in Clips scope, in [`flatten_clip_markers`] order (timeline
    /// time ascending, master markers repeated per instance). This
    /// is a *display cache*, not persistence: the caller re-derives
    /// it from the typed model via [`flatten_clip_markers`] and
    /// seeds it with [`Self::set_clip_rows`] (per frame in the app
    /// host). Panel rename/delete mutate this snapshot immediately
    /// as the display mirror of the pending outcome below; the next
    /// re-seed reflects the typed model again, so edits only stick
    /// once the app applies the outcome (STOP-report T3089).
    pub clip_rows: Vec<FlattenedClipMarker>,
    /// Key of the selected Clips-scope row, if any (see
    /// [`ClipMarkerRowKey`] for why this is not an index).
    pub selected_clip_row: Option<ClipMarkerRowKey>,
    /// Label draft for the selected clip row's editor (seeded from
    /// the row's label on click; cleared when the selection clears).
    pub clip_label_draft: String,
    /// Rename requested in Clips scope this frame, not yet drained
    /// by the caller (see [`ClipMarkersPanelOutcome`]). Mirrors the
    /// sequence panel's mutate-in-place mechanics: the sequence
    /// list itself is the pending change the app snapshot-compares,
    /// while clip rows are re-derived from the model, so the request
    /// is recorded explicitly here for the app to apply.
    pub pending_clip_rename: Option<ClipMarkerRename>,
    /// Delete requested in Clips scope this frame, not yet drained.
    pub pending_clip_delete: Option<ClipMarkerDelete>,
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
            // A freshly seeded panel always opens on the Sequence
            // tab with no clip rows (the app seeds those per frame
            // via `set_clip_rows` when a typed project is present).
            scope: MarkersPanelScope::Sequence,
            clip_rows: Vec::new(),
            selected_clip_row: None,
            clip_label_draft: String::new(),
            pending_clip_rename: None,
            pending_clip_delete: None,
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

    /// Add a marker at `time_sec` (see [`add_marker`] for
    /// validation/normalization) and select it, returning its index. On
    /// rejection (`None`, unchanged) any stale out-of-bounds selection is
    /// cleared and a valid selection is preserved.
    pub fn add_marker(&mut self, time_sec: f64, label: &str, color: &str) -> Option<usize> {
        let valid_selected = self.selected.filter(|idx| *idx < self.markers.len());
        match add_marker(&mut self.markers, time_sec, label, color) {
            Some(index) => {
                self.selected = Some(index);
                Some(index)
            }
            None => {
                self.selected = valid_selected;
                None
            }
        }
    }

    /// Remove the marker at `index` (see [`remove_marker_at`]) and adjust
    /// the selection: a selection after `index` shifts down by one (same
    /// marker), a selection on the removed marker moves to the marker
    /// that took its index or to the new last marker, or `None` when the
    /// list is empty. An out-of-bounds `index` returns `None`, preserving
    /// a valid selection and clearing a stale one.
    pub fn remove_marker_at(&mut self, index: usize) -> Option<MarkerView> {
        let valid_selected = self.selected.filter(|idx| *idx < self.markers.len());
        let removed = remove_marker_at(&mut self.markers, index);
        let Some(removed) = removed else {
            self.selected = valid_selected;
            return None;
        };
        self.selected = match valid_selected {
            Some(selected) if index < selected => Some(selected - 1),
            Some(selected) if index == selected => {
                if self.markers.is_empty() {
                    None
                } else {
                    Some(selected.min(self.markers.len() - 1))
                }
            }
            other => other,
        };
        Some(removed)
    }

    /// Move the marker at `index` to `new_time_sec` (see [`move_marker`])
    /// and return its new index. The selection follows its marker: a
    /// moved selected marker is reselected at its new index, another
    /// selected marker is tracked by value across the re-sort (as in
    /// [`Self::sort_markers`]). On rejection (`None`, unchanged) a valid
    /// selection is preserved and a stale one cleared.
    pub fn move_marker(&mut self, index: usize, new_time_sec: f64) -> Option<usize> {
        let valid_selected = self.selected.filter(|idx| *idx < self.markers.len());
        let selected_view = valid_selected
            .and_then(|idx| self.markers.get(idx))
            .cloned();
        let moved_was_selected = valid_selected == Some(index);
        match move_marker(&mut self.markers, index, new_time_sec) {
            Some(new_index) => {
                self.selected = if moved_was_selected {
                    Some(new_index)
                } else {
                    selected_view
                        .and_then(|view| self.markers.iter().position(|m| *m == view))
                };
                Some(new_index)
            }
            None => {
                self.selected = valid_selected;
                None
            }
        }
    }

    /// Rename the marker at `index` (see [`rename_marker`]); the index
    /// (and thus a valid selection in bounds) is unchanged, while a stale
    /// selection is cleared even when the rename is rejected.
    pub fn rename_marker(&mut self, index: usize, label: &str) -> bool {
        let valid_selected = self.selected.filter(|idx| *idx < self.markers.len());
        let renamed = rename_marker(&mut self.markers, index, label);
        self.selected = valid_selected;
        renamed
    }

    /// Markers in `[start_sec, end_sec)`; see [`markers_between`].
    pub fn markers_between(&self, start_sec: f64, end_sec: f64) -> Vec<MarkerView> {
        markers_between(&self.markers, start_sec, end_sec)
    }

    /// Delete the selected marker and return it (`None` when nothing valid
    /// is selected; a stale out-of-bounds selection is cleared in that
    /// case). Selection moves to the marker that took the deleted
    /// marker's index, or to the new last marker, or `None` when the list
    /// is empty.
    pub fn delete_selected(&mut self) -> Option<MarkerView> {
        let idx = match self.selected.filter(|idx| *idx < self.markers.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return None;
            }
        };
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

    /// Switch the panel tab (T3089). Both scopes' selections, drafts
    /// and lists are preserved across the switch, so tabbing away
    /// and back is a display-only round trip.
    pub fn set_scope(&mut self, scope: MarkersPanelScope) {
        self.scope = scope;
    }

    /// Whether the Clips tab is showing.
    pub fn is_clips_scope(&self) -> bool {
        self.scope.is_clips()
    }

    /// Replace the Clips-scope rows snapshot (the caller derives it
    /// per frame from the typed model via [`flatten_clip_markers`];
    /// see the `clip_rows` field docs). The selected row is preserved
    /// *by key* when an identical row (same clip instance, scope and
    /// marker id) is still present, and its label draft is kept as-is
    /// (an in-progress edit survives a re-seed); otherwise the
    /// selection and draft are cleared. Pending rename/delete
    /// requests are *not* cleared — drain them with
    /// [`Self::take_pending_clip_outcome`] before re-seeding.
    pub fn set_clip_rows(&mut self, rows: Vec<FlattenedClipMarker>) {
        self.clip_rows = rows;
        let still_present = self.selected_clip_row.as_ref().is_some_and(|key| {
            self.clip_rows
                .iter()
                .any(|row| &row.row_key() == key)
        });
        if self.selected_clip_row.is_some() && !still_present {
            self.selected_clip_row = None;
            self.clip_label_draft.clear();
        }
    }

    /// Index of the selected clip row within `clip_rows`, or `None`
    /// when nothing is selected or the key no longer resolves
    /// (stale after a re-seed that dropped the row).
    pub fn selected_clip_row_index(&self) -> Option<usize> {
        let key = self.selected_clip_row.as_ref()?;
        self.clip_rows.iter().position(|row| &row.row_key() == key)
    }

    /// The selected flattened clip row, if the selection resolves.
    pub fn selected_clip_marker(&self) -> Option<&FlattenedClipMarker> {
        self.selected_clip_row_index()
            .and_then(|idx| self.clip_rows.get(idx))
    }

    /// Click the clip row at `index`: select it by key, seed the
    /// label draft from its marker, and return its seek target
    /// clamped to `duration_sec` (see [`clamp_time_sec`]) — the
    /// Clips-scope mirror of [`Self::click_marker_clamped`]. An
    /// out-of-bounds `index` clears the clip selection and draft
    /// and returns `None`, exactly as the sequence click does.
    pub fn click_clip_row(&mut self, index: usize, duration_sec: f64) -> Option<f64> {
        match self.clip_rows.get(index) {
            Some(row) => {
                let key = row.row_key();
                let seek = row.seek_target_clamped(duration_sec);
                self.clip_label_draft = row.resolved.marker.label.clone();
                self.selected_clip_row = Some(key);
                Some(seek)
            }
            None => {
                self.selected_clip_row = None;
                self.clip_label_draft.clear();
                None
            }
        }
    }

    /// Rename the clip row at `index` to `label` (stored trimmed on
    /// the panel-local row clone, mirroring [`rename_marker`]) and
    /// record the pending [`ClipMarkerRename`] for the app to apply
    /// to the typed model. A blank label or an out-of-bounds `index`
    /// returns `false` with nothing recorded. The selection is not
    /// moved (an index-based stale selection cannot occur here: the
    /// selection is key-based).
    pub fn rename_clip_row(&mut self, index: usize, label: &str) -> bool {
        let trimmed = label.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(row) = self.clip_rows.get_mut(index) else {
            return false;
        };
        let rename = ClipMarkerRename {
            target: row.target(),
            marker_id: row.resolved.marker.id.clone(),
            label: trimmed.to_string(),
        };
        row.resolved.marker.label = trimmed.to_string();
        self.pending_clip_rename = Some(rename);
        true
    }

    /// Rename the selected clip row (see [`Self::rename_clip_row`]).
    /// A selection whose key no longer resolves is cleared (with its
    /// draft) and returns `false`, mirroring the sequence rename's
    /// stale-selection handling.
    pub fn rename_selected_clip_row(&mut self, label: &str) -> bool {
        match self.selected_clip_row_index() {
            Some(index) => self.rename_clip_row(index, label),
            None => {
                if self.selected_clip_row.is_some() {
                    self.selected_clip_row = None;
                    self.clip_label_draft.clear();
                }
                false
            }
        }
    }

    /// Remove the clip row at `index` from the panel-local snapshot
    /// and record the pending [`ClipMarkerDelete`] (target + marker
    /// id) for the app to apply to the typed model. Removing the
    /// selected row clears the selection and draft; removing any
    /// other row keeps the (key-based) selection on its row. Only
    /// this instance's *row* is removed locally — for a master row
    /// the other instances' rows stay until the app applies the
    /// delete to the media item and the next flatten re-derives
    /// them away. Out-of-bounds returns `None`, state unchanged.
    pub fn delete_clip_row(&mut self, index: usize) -> Option<FlattenedClipMarker> {
        if index >= self.clip_rows.len() {
            return None;
        }
        let removed = self.clip_rows.remove(index);
        self.pending_clip_delete = Some(ClipMarkerDelete {
            target: removed.target(),
            marker_id: removed.resolved.marker.id.clone(),
        });
        if self.selected_clip_row.as_ref() == Some(&removed.row_key()) {
            self.selected_clip_row = None;
            self.clip_label_draft.clear();
        }
        Some(removed)
    }

    /// Delete the selected clip row (see [`Self::delete_clip_row`]);
    /// `None` when nothing valid is selected.
    pub fn delete_selected_clip_row(&mut self) -> Option<FlattenedClipMarker> {
        let index = self.selected_clip_row_index()?;
        self.delete_clip_row(index)
    }

    /// Drain the pending Clips-scope rename/delete recorded since
    /// the last drain, as a [`ClipMarkersPanelOutcome`] (seek is
    /// never pending — seeks are returned directly from the render).
    /// This is the panel-side mirror of the sequence write-back's
    /// snapshot consumption: the app calls it each frame after
    /// rendering and applies a present rename/delete to the typed
    /// model (STOP-report T3089). Draining an empty state returns
    /// the default outcome.
    pub fn take_pending_clip_outcome(&mut self) -> ClipMarkersPanelOutcome {
        ClipMarkersPanelOutcome {
            seek_timeline_sec: None,
            rename: self.pending_clip_rename.take(),
            delete: self.pending_clip_delete.take(),
        }
    }

    /// Render the panel into `ui`; see [`render_markers_panel`].
    pub fn ui(&mut self, ui: &mut Ui, playhead_sec: f64, duration_sec: f64) -> Option<f64> {
        render_markers_panel(ui, self, playhead_sec, duration_sec)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the Sequence/Clips tab bar (T3089; T3054 audit S4): two
/// `selectable_value` tabs in [`MarkersPanelScope::ALL`] order.
/// Factored out so the app host can render the tabs itself
/// (audit §3.5 puts them in `markers_window`, above the panel body)
/// while [`render_markers_panel`] renders them too — a host that
/// draws its own tabs should keep a single source of truth in
/// `state.scope` and not render this helper twice.
pub fn render_markers_panel_scope_tabs(ui: &mut Ui, scope: &mut MarkersPanelScope) {
    ui.horizontal(|ui| {
        for tab in MarkersPanelScope::ALL {
            ui.selectable_value(scope, tab, tab.label());
        }
    });
}

/// Render the markers panel: the Sequence/Clips tabs, then, in
/// Sequence scope, the draft + "Add marker at playhead" row, the
/// sorted marker list (timecode + label + color; clicking a row
/// selects it and seeks, each row also has a "Delete" button
/// removing that marker), and — for the selected marker — a label
/// edit field plus "Delete marker". In Clips scope the panel
/// instead renders the flattened clip+master rows from
/// `state.clip_rows` (see [`render_clip_markers_panel`]); the
/// sequence add row, list and editor are hidden, as in web.
///
/// `playhead_sec`/`duration_sec` are the current transport playhead and
/// timeline duration, used by the add button (clamped via
/// [`clamp_time_sec`]) and to clamp the seek target returned on a row
/// click. Returns `Some(time_sec)` when a marker row was clicked this
/// frame (either scope): the seek target the caller should apply to
/// the playhead. Clips-scope rename/delete cannot ride this return
/// channel: they mutate the panel-local rows and are recorded in
/// `state.pending_clip_rename` / `state.pending_clip_delete` for
/// [`MarkersPanelState::take_pending_clip_outcome`] (STOP-report
/// T3089 — applying them to the typed model is the app's job).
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
    render_markers_panel_scope_tabs(ui, &mut state.scope);

    // Clips scope (T3089): flattened clip+master rows from the
    // panel-local snapshot; the sequence body below is skipped
    // entirely (web hides the sequence chrome in this scope).
    if state.scope.is_clips() {
        let ClipMarkersPanelOutcome {
            seek_timeline_sec,
            rename,
            delete,
        } = render_clip_markers_panel_rows(ui, state, duration_sec);
        if rename.is_some() {
            state.pending_clip_rename = rename;
        }
        if delete.is_some() {
            state.pending_clip_delete = delete;
        }
        return seek_timeline_sec;
    }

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
                let mut row_clicked = false;
                let mut row_delete = false;
                ui.horizontal(|ui| {
                    row_clicked = ui.selectable_label(is_selected, label).clicked();
                    row_delete = ui
                        .small_button("Delete")
                        .on_hover_text("Delete this marker")
                        .clicked();
                });
                if row_clicked {
                    seek_target = state.click_marker_clamped(idx, duration_sec);
                }
                if row_delete {
                    // Indices after this row shift; stop iterating this frame.
                    state.remove_marker_at(idx);
                    break;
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

/// Render the Clips-scope body over the panel-local rows snapshot
/// (`state.clip_rows`): clicking a row selects it (by key, seeding
/// the label draft) and yields its clamped seek in the outcome;
/// per-row Delete and the selected-row editor's Delete button
/// remove the local row and record the delete; the selected-row
/// label editor renames the local row. Renames/deletes are also
/// mirrored into the state's pending slots by
/// [`render_markers_panel`]'s Clips branch. See
/// [`render_clip_markers_panel`] for the row-by-row contract.
fn render_clip_markers_panel_rows(
    ui: &mut Ui,
    state: &mut MarkersPanelState,
    duration_sec: f64,
) -> ClipMarkersPanelOutcome {
    let MarkersPanelState {
        clip_rows,
        selected_clip_row,
        clip_label_draft,
        ..
    } = state;
    render_clip_marker_rows_inner(
        ui,
        clip_rows,
        selected_clip_row,
        clip_label_draft,
        duration_sec,
    )
}

/// Render the Clips-scope clip-marker list over caller-derived
/// `rows` (T3089; T3054 audit S4 §3.5 — the audit's
/// `render_clip_markers_panel(ui, &rows, selected_key, edit_draft,
/// …) -> ClipMarkersPanelOutcome` shape, with the selection key and
/// edit draft held on `state` per the panel-state pattern):
///
/// - rows are shown in slice order (the caller derives them with
///   [`flatten_clip_markers`], already timeline-sorted with master
///   markers repeated per instance); each row is
///   [`clip_marker_row_text`] with a per-row "Delete" button;
/// - clicking a row selects it by [`ClipMarkerRowKey`], seeds
///   `state.clip_label_draft` from its label, and returns its
///   clamped seek in `outcome.seek_timeline_sec`;
/// - the selected row gets a label `TextEdit` (mirroring the
///   sequence panel's live editor): a change renames the working
///   row (trimmed; a blank draft is rejected) and records the
///   rename in the outcome — the caller applies it to the typed
///   list `target` points at (STOP-report T3089);
/// - Delete (per-row or selected-row) records the delete in the
///   outcome and stops the row iteration for that frame, as in
///   [`render_markers_panel`].
///
/// This slice form never mutates `rows` or the pending slots: it
/// renders over a working clone and reports everything through the
/// outcome, so a caller that derives rows each frame (the audit's
/// intended host pattern) applies the outcome to the model and the
/// next frame's rows already reflect it. The stored-snapshot form
/// used inside [`render_markers_panel`] is
/// `render_clip_markers_panel_rows` above.
pub fn render_clip_markers_panel(
    ui: &mut Ui,
    state: &mut MarkersPanelState,
    rows: &[FlattenedClipMarker],
    duration_sec: f64,
) -> ClipMarkersPanelOutcome {
    let mut working = rows.to_vec();
    render_clip_marker_rows_inner(
        ui,
        &mut working,
        &mut state.selected_clip_row,
        &mut state.clip_label_draft,
        duration_sec,
    )
}

/// Shared Clips-scope body for [`render_clip_markers_panel`] and
/// [`render_clip_markers_panel_rows`]: renders `rows` (mutating the
/// working copy on rename/delete), tracks the key-based selection
/// and label draft, and reports seek/rename/delete as an outcome.
fn render_clip_marker_rows_inner(
    ui: &mut Ui,
    rows: &mut Vec<FlattenedClipMarker>,
    selected: &mut Option<ClipMarkerRowKey>,
    clip_label_draft: &mut String,
    duration_sec: f64,
) -> ClipMarkersPanelOutcome {
    let mut outcome = ClipMarkersPanelOutcome::default();

    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if rows.is_empty() {
                ui.label("No clip markers");
                ui.weak("Clip markers appear here once a clip or its media has markers.");
                return;
            }
            for idx in 0..rows.len() {
                let (text, is_selected) = {
                    let row = &rows[idx];
                    (
                        clip_marker_row_text(row),
                        selected.as_ref() == Some(&row.row_key()),
                    )
                };
                let mut row_clicked = false;
                let mut row_delete = false;
                ui.horizontal(|ui| {
                    row_clicked = ui.selectable_label(is_selected, text).clicked();
                    row_delete = ui
                        .small_button("Delete")
                        .on_hover_text("Delete this clip marker")
                        .clicked();
                });
                if row_clicked {
                    let row = &rows[idx];
                    *selected = Some(row.row_key());
                    *clip_label_draft = row.resolved.marker.label.clone();
                    outcome.seek_timeline_sec =
                        Some(row.seek_target_clamped(duration_sec));
                }
                if row_delete {
                    // Indices after this row shift; stop iterating
                    // this frame (as in `render_markers_panel`).
                    let removed = rows.remove(idx);
                    if selected.as_ref() == Some(&removed.row_key()) {
                        *selected = None;
                        clip_label_draft.clear();
                    }
                    outcome.delete = Some(ClipMarkerDelete {
                        target: removed.target(),
                        marker_id: removed.resolved.marker.id.clone(),
                    });
                    break;
                }
            }
        });

    // Selected-row editor + delete (mirrors the sequence panel).
    let selected_idx = selected
        .as_ref()
        .and_then(|key| rows.iter().position(|row| &row.row_key() == key));
    match selected_idx {
        Some(idx) => {
            ui.label("Selected clip marker");
            let response = ui.add(egui::TextEdit::singleline(&mut *clip_label_draft));
            if response.changed() {
                // Live edit, trimmed on the working row; a blank
                // draft is rejected (no rename recorded), mirroring
                // `rename_marker`. The draft itself is left as typed.
                let trimmed = clip_label_draft.trim().to_string();
                if !trimmed.is_empty() {
                    let row = &mut rows[idx];
                    row.resolved.marker.label = trimmed.clone();
                    outcome.rename = Some(ClipMarkerRename {
                        target: row.target(),
                        marker_id: row.resolved.marker.id.clone(),
                        label: trimmed,
                    });
                }
            }
            if ui.button("Delete marker").clicked() {
                let removed = rows.remove(idx);
                outcome.delete = Some(ClipMarkerDelete {
                    target: removed.target(),
                    marker_id: removed.resolved.marker.id.clone(),
                });
                *selected = None;
                clip_label_draft.clear();
            }
        }
        None => {
            if selected.is_some() {
                *selected = None;
                clip_label_draft.clear();
            }
            ui.label("Select a clip marker to edit");
        }
    }

    outcome
}

/// Render the beat-markers section (migration 3.4.12 partial): an
/// "Add beat at playhead" button, then the sorted beat list (timecode +
/// strength, with a `downbeat` suffix for downbeats) where each row has
/// a "Delete" button removing that beat. Mirrors the
/// [`render_markers_panel`] styling/structure.
///
/// The list is always shown (and kept) sorted by time via [`sort_beats`]
/// (existing beats are never renumbered). The add button calls
/// [`add_beat_at`] with `playhead_sec` as-is — there is no duration
/// parameter here, so unlike the markers panel's add (clamped via
/// [`clamp_time_sec`]) a negative/non-finite playhead or a playhead
/// within [`BEAT_DEDUPE_EPSILON_SEC`] of an existing beat is a no-op.
/// Row deletes remove by position ([`remove_beat_at_index`]) and stop
/// the row iteration for that frame, as in [`render_markers_panel`].
/// Returns nothing: rows are display-only (no seek target), so applying
/// any playhead change is the caller's job. The integrator owns
/// transport between this section and `Timeline.beat_markers` (the
/// `Option<Vec<..>>` wrapping is theirs).
pub fn render_beat_markers_section(
    ui: &mut Ui,
    markers: &mut Vec<BeatMarker>,
    playhead_sec: f64,
) {
    // The list is always shown (and kept) sorted by time.
    sort_beats(markers);

    ui.heading("Beat markers");

    if ui.button("Add beat at playhead").clicked() {
        add_beat_at(markers, playhead_sec);
    }

    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if markers.is_empty() {
                ui.label("No beat markers");
            }
            for idx in 0..markers.len() {
                let text = {
                    let beat = &markers[idx];
                    let downbeat_suffix = if beat.is_downbeat { "  downbeat" } else { "" };
                    format!(
                        "{}  strength {:.2}{}",
                        crate::preview::format_timecode(beat.time),
                        beat.strength,
                        downbeat_suffix
                    )
                };
                let mut row_delete = false;
                ui.horizontal(|ui| {
                    ui.label(text);
                    row_delete = ui
                        .small_button("Delete")
                        .on_hover_text("Delete this beat")
                        .clicked();
                });
                if row_delete {
                    // Indices after this row shift; stop iterating this frame.
                    remove_beat_at_index(markers, idx);
                    break;
                }
            }
        });
}

// ---------------------------------------------------------------------------
// Clip markers (T3060 S1 pure core; T3054 audit §3.2)
// ---------------------------------------------------------------------------
//
// Port of web `packages/core/src/editing/clip-markers.ts:24-92` (cited as
// `clip-markers.ts:<line>` below) and the covering-clip rule in
// `apps/web/src/services/clip-marker-commands.ts:34-49` (`clipForMarker`).
// Marker times on a clip (`Clip.markers`) or media item
// (`MediaItem.markers`) are SOURCE-media seconds, not timeline seconds
// (`timeline.ts:477-478`, `clip-markers.ts:5-9`), so resolved markers
// follow footage through trims, speed changes and reverse.
//
// Decision D4 (audit §3.0): the mapping is CONSTANT-SPEED ONLY, ported
// verbatim — `speedOf`/`isReversed` and the two direction formulas below
// are the web formulas with no ramp integral. Speed keyframes and freeze
// frames are deliberately NOT modelled (web does not model them either);
// deliberately do not reroute through `speed::source_time_at_timeline_time`.
//
// Deliberate deviations from the web text (each pinned by a test):
// - Degenerate source range: when `!(out_point > in_point)` (equal,
//   inverted, or a non-finite in/out) [`resolve_clip_markers`] returns
//   empty. Web would still emit markers for a point range; a zero/negative
//   source span has no meaningful timeline placement, so native skips.
// - Non-finite markers: a marker whose `time` — or computed source end
//   `time + duration` — is non-finite is skipped. Web's comparisons let
//   `NaN` through to a `NaN` timeline time (and Rust `f64::max`/`min`
//   would otherwise manufacture an in-range anchor from it).
// - [`source_time_for_timeline_marker`] returns `None` when the mapped
//   source time is `NaN` (web returns `NaN`); Rust `max`/`min` would
//   otherwise silently clamp it to `in_point`.
// - Range clipping is in SOURCE terms exactly like web (`:64-68`): the
//   visible source span is clipped to `[in_point, out_point]`, so the
//   timeline span is `[start, start + (out-in)/speed]` — equal to
//   `[start, start + duration]` only for a well-formed clip whose
//   `duration` matches its source span. `clip.duration` is ignored by
//   resolution (web ignores it too), and the source endpoints are
//   INCLUSIVE ±[`CLIP_MARKER_EPS`] (`:46-48,64`): a marker exactly at
//   `out_point` resolves to the timeline end, not excluded before it.
// - Resolved markers carry one additive field web's
//   `ResolvedClipMarker` (`:15-22`) does not: `source_time` (the clipped
//   source anchor that produced `timeline_time`); the cloned `marker`
//   itself stays verbatim (its `time` is untouched).

/// Tolerance (seconds) for clip-marker range/covering comparisons: the
/// web `EPS = 1e-6` (`clip-markers.ts:11`, reused inline at `:39` of the
/// commands file).
pub const CLIP_MARKER_EPS: f64 = 1e-6;

/// Effective constant speed of a clip: `|speed|` with `None` treated as
/// `1`, and a zero (or `NaN`, which never compares `> 0`) effective speed
/// falling back to `1` — web `speedOf` (`clip-markers.ts:24-27`). Pure.
pub fn clip_marker_speed_of(clip: &model::Clip) -> f64 {
    let speed = clip.speed.unwrap_or(1.0).abs();
    if speed > 0.0 {
        speed
    } else {
        1.0
    }
}

/// Whether a clip plays reversed: the `reversed` flag, or a negative
/// `speed` (a negative speed alone reverses even when `reversed` is
/// `Some(false)`) — web `isReversed` (`clip-markers.ts:29`). Pure.
pub fn clip_marker_is_reversed(clip: &model::Clip) -> bool {
    clip.reversed == Some(true) || clip.speed.unwrap_or(1.0) < 0.0
}

/// Timeline time at which `clip` plays `source_time` (source seconds);
/// NOT clamped to the clip — web `sourceToTimelineTime`
/// (`clip-markers.ts:32-36`). Pure.
pub fn source_to_timeline_time(clip: &model::Clip, source_time: f64) -> f64 {
    let offset = if clip_marker_is_reversed(clip) {
        clip.out_point - source_time
    } else {
        source_time - clip.in_point
    };
    clip.start_time + offset / clip_marker_speed_of(clip)
}

/// Source time (source seconds) that `clip` plays at timeline `time`;
/// NOT clamped to the clip — web `timelineToSourceTime`
/// (`clip-markers.ts:39-43`). Pure.
pub fn timeline_to_source_time(clip: &model::Clip, time: f64) -> f64 {
    let local = (time - clip.start_time) * clip_marker_speed_of(clip);
    if clip_marker_is_reversed(clip) {
        clip.out_point - local
    } else {
        clip.in_point + local
    }
}

/// True when `source_time` lies inside the clip's `in..out` source range,
/// endpoints inclusive ±[`CLIP_MARKER_EPS`] — web `sourceTimeInClip`
/// (`clip-markers.ts:46-48`). Pure.
pub fn source_time_in_clip(clip: &model::Clip, source_time: f64) -> bool {
    source_time >= clip.in_point - CLIP_MARKER_EPS
        && source_time <= clip.out_point + CLIP_MARKER_EPS
}

/// The source time a timeline marker placed at `time` on `clip` would
/// carry: `None` when `time` is outside
/// `[start_time − EPS, start_time + duration + EPS]` (both ends
/// inclusive), else the mapped source time clamped into
/// `[in_point, out_point]` — web `sourceTimeForTimelineMarker`
/// (`clip-markers.ts:77-81`), plus the documented `NaN` guard above.
/// Pure.
pub fn source_time_for_timeline_marker(clip: &model::Clip, time: f64) -> Option<f64> {
    if time < clip.start_time - CLIP_MARKER_EPS
        || time > clip.start_time + clip.duration + CLIP_MARKER_EPS
    {
        return None;
    }
    let source = timeline_to_source_time(clip, time);
    if source.is_nan() {
        return None;
    }
    Some(source.max(clip.in_point).min(clip.out_point))
}

/// Whether `playhead` covers `clip` for marker placement:
/// `playhead ∈ [start − EPS, start + duration + EPS]` (both ends
/// inclusive) — the `covers` predicate of web `clipForMarker`
/// (`clip-marker-commands.ts:39`). A `NaN` playhead or geometry covers
/// nothing (every comparison is false, as in web). Pure; `clip.duration`
/// is used verbatim (not `Clip::end_time`'s non-finite fallback), as web
/// uses `startTime + duration`.
pub fn clip_covers_playhead(clip: &model::Clip, playhead: f64) -> bool {
    playhead >= clip.start_time - CLIP_MARKER_EPS
        && playhead <= clip.start_time + clip.duration + CLIP_MARKER_EPS
}

/// Which list a resolved marker came from: the media item's master-clip
/// markers (`"master"`, shown on every timeline instance) or the clip's
/// own markers (`"clip"`, this instance only) — web `ClipMarkerScope`
/// (`clip-markers.ts:13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipMarkerScope {
    /// The clip instance's own `Clip.markers` (`"clip"`).
    Clip,
    /// The media item's `MediaItem.markers` (`"master"`).
    Master,
}

impl ClipMarkerScope {
    /// Whether this is a master-clip (media-item) marker.
    pub fn is_master(self) -> bool {
        self == Self::Master
    }

    /// Web spelling (`"clip"` / `"master"`, `clip-markers.ts:13`).
    pub fn web_spelling(self) -> &'static str {
        match self {
            Self::Clip => "clip",
            Self::Master => "master",
        }
    }
}

/// One clip/master marker mapped into timeline time for one clip
/// instance — native mirror of web `ResolvedClipMarker`
/// (`clip-markers.ts:15-22`) plus the additive `source_time` (see the
/// section docs). `marker` is a verbatim clone of the stored marker
/// (its `time` stays in source seconds; range markers keep their
/// original, unclipped `duration`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedClipMarker {
    /// Stored marker, cloned verbatim (scope-owning list entry).
    pub marker: model::Marker,
    /// Whether `marker` came from the media item or this clip.
    pub scope: ClipMarkerScope,
    /// Timeline seconds of the marker's (visible) start — for a
    /// reversed clip, where its clipped source end plays
    /// (`clip-markers.ts:18,65-68`).
    pub timeline_time: f64,
    /// Timeline length of a range marker after source clipping and
    /// speed scaling (`0` for a point marker).
    pub timeline_duration: f64,
    /// Clipped visible source anchor (source seconds) that maps to
    /// `timeline_time`: the clipped source start, or — for a reversed
    /// clip — the clipped source end. Additive vs web; `marker.time`
    /// remains verbatim for the unclipped value.
    pub source_time: f64,
}

/// Resolve one clip instance's markers: `media_markers` (the media
/// item's master markers, `None` when unresolved) merged with the
/// clip's own, each mapped to timeline time and filtered/clipped to
/// the visible source range `[in_point, out_point]` — web
/// `resolveClipMarkers` (`clip-markers.ts:55-74`), with the documented
/// degenerate-range / non-finite deviations (section docs).
///
/// Per marker: skip when the source span `[time, time + duration]`
/// misses `[in − EPS, out + EPS]` (`end < in − EPS || start > out + EPS`,
/// `:64`; endpoints inclusive); clip both ends to the range, map them,
/// and take `timeline_time = min(a, b)`,
/// `timeline_duration = |b − a|` (`:65-68`, which is what puts a
/// reversed range at its earliest timeline time). Master markers are
/// added before clip markers (web `add` order, `:71-72`), then the
/// result is sorted by `timeline_time` ascending, stable for ties
/// (`:73`). Pure; the input clip/markers are never mutated.
pub fn resolve_clip_markers(
    clip: &model::Clip,
    media_markers: Option<&[model::Marker]>,
) -> Vec<ResolvedClipMarker> {
    // Degenerate source range (equal/inverted/non-finite in/out): skip.
    if !(clip.out_point > clip.in_point) {
        return Vec::new();
    }
    let reversed = clip_marker_is_reversed(clip);
    let mut resolved: Vec<ResolvedClipMarker> = Vec::new();
    for (markers, scope) in [
        (media_markers, ClipMarkerScope::Master),
        (clip.markers.as_deref(), ClipMarkerScope::Clip),
    ] {
        let Some(markers) = markers else {
            continue;
        };
        for marker in markers {
            let src_start = marker.time;
            let src_end = src_start + marker.duration.unwrap_or(0.0);
            if !src_start.is_finite() || !src_end.is_finite() {
                continue;
            }
            if src_end < clip.in_point - CLIP_MARKER_EPS
                || src_start > clip.out_point + CLIP_MARKER_EPS
            {
                continue;
            }
            let a_src = src_start.max(clip.in_point);
            let b_src = src_end.min(clip.out_point);
            let a = source_to_timeline_time(clip, a_src);
            let b = source_to_timeline_time(clip, b_src);
            resolved.push(ResolvedClipMarker {
                marker: marker.clone(),
                scope,
                timeline_time: a.min(b),
                timeline_duration: (b - a).abs(),
                source_time: if reversed { b_src } else { a_src },
            });
        }
    }
    resolved.sort_by(|x, y| {
        x.timeline_time
            .partial_cmp(&y.timeline_time)
            .unwrap_or(Ordering::Equal)
    });
    resolved
}

/// A resolved marker together with the clip instance it was resolved
/// against (web `flattenClipMarkers` row shape, `clip-markers.ts:84-92`,
/// adapted to carry `media_id` so panel rows can route master markers
/// back to their media item — audit §3.5).
#[derive(Debug, Clone, PartialEq)]
pub struct FlattenedClipMarker {
    /// Id of the clip instance (`clip.id`).
    pub clip_id: String,
    /// Media id of the instance (`clip.media_id`).
    pub media_id: String,
    /// The marker resolved against that instance.
    pub resolved: ResolvedClipMarker,
}

/// Every marker visible on the clips of `tracks`, resolved per instance
/// (master markers repeat once per instance) and sorted by timeline
/// time, stable for ties — web `flattenClipMarkers`
/// (`clip-markers.ts:84-92`) adapted from a flat clip slice to tracks
/// (audit §3.2; the app wire resolves `media_markers_for` from the
/// media library). Pure.
pub fn flatten_clip_markers<'a>(
    tracks: &'a [model::Track],
    media_markers_for: impl Fn(&str) -> Option<&'a [model::Marker]>,
) -> Vec<FlattenedClipMarker> {
    let mut flattened: Vec<FlattenedClipMarker> = Vec::new();
    for track in tracks {
        for clip in &track.clips {
            for resolved in resolve_clip_markers(clip, media_markers_for(&clip.media_id)) {
                flattened.push(FlattenedClipMarker {
                    clip_id: clip.id.clone(),
                    media_id: clip.media_id.clone(),
                    resolved,
                });
            }
        }
    }
    flattened.sort_by(|x, y| {
        x.resolved
            .timeline_time
            .partial_cmp(&y.resolved.timeline_time)
            .unwrap_or(Ordering::Equal)
    });
    flattened
}

impl FlattenedClipMarker {
    /// The list this row's marker must be written back to: master
    /// rows route to the media item (`MediaItem.markers`, so the edit
    /// shows on every instance), clip rows to the clip instance
    /// (`Clip.markers`) — web `targetOf` (`ClipMarkersList.tsx:42-49`).
    pub fn target(&self) -> ClipMarkerTarget {
        match self.resolved.scope {
            ClipMarkerScope::Master => ClipMarkerTarget::Media(self.media_id.clone()),
            ClipMarkerScope::Clip => ClipMarkerTarget::Clip(self.clip_id.clone()),
        }
    }

    /// This row's stable panel identity (see [`ClipMarkerRowKey`]):
    /// distinguishes the same master marker repeated per instance.
    pub fn row_key(&self) -> ClipMarkerRowKey {
        ClipMarkerRowKey {
            clip_id: self.clip_id.clone(),
            scope: self.resolved.scope,
            marker_id: self.resolved.marker.id.clone(),
        }
    }

    /// Scope tag shown on the panel row (`"Master"` / `"Clip"`, web
    /// `ClipMarkersList.tsx:100-106`).
    pub fn scope_tag(&self) -> &'static str {
        match self.resolved.scope {
            ClipMarkerScope::Master => "Master",
            ClipMarkerScope::Clip => "Clip",
        }
    }

    /// Playhead position a click on this row seeks to: the resolved
    /// timeline time, sanitized (see [`sanitize_sec`]). The resolved
    /// time already is `sourceToTimelineTime` clamped into the
    /// clip's visible source range by [`resolve_clip_markers`], which
    /// is the web `seekToClipMarker` mapping
    /// (`clip-marker-commands.ts:116-122`). Pure.
    pub fn seek_target(&self) -> f64 {
        sanitize_sec(self.resolved.timeline_time)
    }

    /// Seek target additionally clamped to `duration_sec` (see
    /// [`clamp_time_sec`]). Pure.
    pub fn seek_target_clamped(&self, duration_sec: f64) -> f64 {
        clamp_time_sec(self.resolved.timeline_time, duration_sec)
    }
}

/// Display text for one Clips-scope panel row (T3089): timeline
/// timecode (from `resolved.timeline_time` via
/// `preview::format_timecode`), label (`<untitled>` when blank,
/// mirroring the sequence list), the marker colour when non-empty,
/// then `"{clip_id} · {Master|Clip}"`. The flattened row carries
/// the clip *id*, not a clip name — [`FlattenedClipMarker`] has no
/// name field — so the id stands in for the web row's clip name.
pub fn clip_marker_row_text(row: &FlattenedClipMarker) -> String {
    let marker = &row.resolved.marker;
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
    format!(
        "{}  {}{}  {} · {}",
        crate::preview::format_timecode(row.resolved.timeline_time),
        text,
        color_suffix,
        row.clip_id,
        row.scope_tag()
    )
}

/// The clip a new clip marker at `playhead` lands on (audit §1.3,
/// §3.2): first the selected clip covering the playhead (tracks in
/// project order, clips in order, NO track-type filter in this pass),
/// else the topmost covering clip (first track in project order —
/// OpenReel composites the first track on top — whose type is
/// `video`/`audio`/`image`, first covering clip on it). No
/// hidden/locked/muted gate in either pass. Ports web `clipForMarker`
/// (`clip-marker-commands.ts:35-49`) exactly. Pure; the app wire maps
/// its selection to `selected_clip_ids` (ids that match no track clip,
/// e.g. text/shape ids, simply never win, as in web).
pub fn clip_for_marker_at<'a>(
    tracks: &'a [model::Track],
    selected_clip_ids: &HashSet<String>,
    playhead: f64,
) -> Option<&'a model::Clip> {
    for track in tracks {
        for clip in &track.clips {
            if selected_clip_ids.contains(&clip.id) && clip_covers_playhead(clip, playhead) {
                return Some(clip);
            }
        }
    }
    for track in tracks {
        if !matches!(
            track.track_type,
            model::TrackType::Video | model::TrackType::Audio | model::TrackType::Image
        ) {
            continue;
        }
        if let Some(clip) = track
            .clips
            .iter()
            .find(|clip| clip_covers_playhead(clip, playhead))
        {
            return Some(clip);
        }
    }
    None
}

/// Label for the next clip marker on a target whose current list has
/// `existing_count` markers: `"Marker {n}"` with `n = existing_count + 1`
/// (per-target count, so labels can repeat after deletions) — web
/// `addClipMarker` (`clip-marker-commands.ts:60`). Same rule as
/// [`default_label_for_count`], named for the clip-marker call sites.
/// Pure.
pub fn next_clip_marker_label(existing_count: usize) -> String {
    default_label_for_count(existing_count)
}

/// [`next_clip_marker_label`] for a clip's own list (`0` when the clip
/// has no markers yet). Pure.
pub fn next_clip_marker_label_for_clip(clip: &model::Clip) -> String {
    next_clip_marker_label(clip.markers.as_ref().map_or(0, Vec::len))
}

/// Fresh clip-marker id, minted the way this module mints every marker
/// id: [`crate::project_io::fresh_id`] with the `"marker"` prefix
/// (`"marker-<pid>-<nanos>-<counter>"`, matching the sequence-marker
/// path in [`apply_markers_to_project`]). Web mints `"marker-" +
/// crypto.randomUUID()` (`clip-marker-commands.ts:18,58`); the native
/// `fresh_id` shape is the deliberate crate-wide substitute (this crate
/// has no uuid dependency).
pub fn new_clip_marker_id() -> String {
    crate::project_io::fresh_id("marker")
}

/// A new point clip marker at `source_time` (source seconds, clamped to
/// `>= 0` as in web `addClipMarker`, `clip-marker-commands.ts:59` —
/// Rust `f64::max` also maps a `NaN` input to `0.0`, where web's
/// `Math.max(0, NaN)` is `NaN`; the S2 add-op only passes clamped
/// finite times), labelled [`next_clip_marker_label`] for
/// `existing_count`, coloured [`DEFAULT_MARKER_COLOR`], with a fresh
/// [`new_clip_marker_id`] and every optional field empty (point
/// marker: no `duration`). Pure except for the id mint.
pub fn make_clip_marker(source_time: f64, existing_count: usize) -> model::Marker {
    model::Marker {
        id: new_clip_marker_id(),
        time: source_time.max(0.0),
        label: next_clip_marker_label(existing_count),
        color: DEFAULT_MARKER_COLOR.to_string(),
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

/// [`make_clip_marker`] labelled by `clip`'s current marker count
/// (its own list only — master markers on the media item do not count
/// toward a clip marker's label, per web's per-target list,
/// `clip-marker-commands.ts:56-60`). Pure except for the id mint.
pub fn make_clip_marker_for_clip(clip: &model::Clip, source_time: f64) -> model::Marker {
    let existing_count = clip.markers.as_ref().map_or(0, Vec::len);
    make_clip_marker(source_time, existing_count)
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

    /// A second model marker with distinct id/comment/extra, so tests
    /// can tell whether unmapped fields travel with the id.
    fn second_model_marker() -> model::Marker {
        let mut marker = model_marker();
        marker.id = "m-2".to_string();
        marker.time = 20.0;
        marker.label = "Second".to_string();
        marker.comment = Some("second comment".to_string());
        marker.extra.insert(
            "reviewNote".to_string(),
            serde_json::Value::String("second keep".to_string()),
        );
        marker
    }

    fn project_with_markers(markers: Vec<model::Marker>) -> model::Project {
        let mut file = crate::project_io::default_project_file(
            crate::welcome::NewProjectSpec::horizontal(),
        );
        file.project.timeline.markers = markers;
        file.project
    }

    // -- conversion round trips --------------------------------------------

    #[test]
    fn conversion_roundtrip_model_view_model_preserves_unmapped_fields() {
        let original = model_marker();
        let view = MarkerView::from_model(&original);
        assert_eq!(view.id, "m-1", "from_model now carries the model id");
        assert_eq!(view.time_sec, 2.5);
        assert_eq!(view.label, "Intro");
        assert_eq!(view.color, "#ef4444");

        // Applying the (unedited) view back onto the original restores it
        // exactly, including duration/comment/kind/review fields the
        // view does not carry.
        let restored = view.apply_to_model(&original);
        assert_eq!(restored, original);
    }

    #[test]
    fn conversion_roundtrip_view_model_view() {
        // D1: the view carries `id`, so round-trip equality is through
        // `new_with_id` (a plain `view(..)` has id "" and no longer
        // equals a view from an `m-9` model marker).
        let view = MarkerView::new_with_id("m-9", 4.0, "Middle", "#22c55e");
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
        // Through-clone trait conversions agree; `to_model` preserves
        // the view id ("" only for id-less views).
        assert_eq!(MarkerView::from(model.clone()), view);
        assert_eq!(view.to_model().id, "m-9");
        assert_eq!(MarkerView::new(4.0, "Middle", "#22c55e").to_model().id, "");
        assert_eq!(model::Marker::from(view.clone()).id, "m-9");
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

    // -- project snapshot / apply (MARKERS-APPLY-DESIGN §5 core subset)------

    #[test]
    fn snapshot_from_project_preserves_model_order_and_ids() {
        let project = project_with_markers(vec![second_model_marker(), model_marker()]);
        let snapshot = markers_snapshot_from_project(&project);
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].id, "m-2", "model order, not sorted");
        assert_eq!(snapshot[0].time_sec, 20.0);
        assert_eq!(snapshot[1].id, "m-1");
        assert_eq!(snapshot[1].time_sec, 2.5);
        let empty = project_with_markers(Vec::new());
        assert!(markers_snapshot_from_project(&empty).is_empty());
    }

    #[test]
    fn apply_snapshot_roundtrip_is_identity_and_preserves_unmapped_fields() {
        let original_markers = vec![model_marker(), second_model_marker()];
        let mut project = project_with_markers(original_markers.clone());
        let before = project.clone();
        let snapshot = markers_snapshot_from_project(&project);
        apply_markers_to_project(&mut project, &snapshot);
        assert_eq!(project.timeline.markers, original_markers);
        // Whole-project equality also pins "touches only timeline.markers".
        assert_eq!(project, before);
        let first = &project.timeline.markers[0];
        assert_eq!(first.duration, Some(1.25));
        assert_eq!(first.comment.as_deref(), Some("check audio"));
        assert_eq!(first.kind.as_deref(), Some("chapter"));
        assert_eq!(first.author.as_deref(), Some("Ada"));
        assert_eq!(first.status.as_deref(), Some("open"));
        assert!(first.replies.is_some());
        assert_eq!(first.created_at, Some(123));
        assert_eq!(
            first.extra.get("reviewNote").cloned(),
            Some(serde_json::Value::String("keep me".to_string()))
        );
    }

    #[test]
    fn apply_edited_view_overwrites_only_time_label_color() {
        let original = model_marker();
        let mut project = project_with_markers(vec![original.clone()]);
        let mut views = markers_snapshot_from_project(&project);
        views[0].time_sec = 9.0;
        views[0].label = "Edited".to_string();
        views[0].color = "#facc15".to_string();
        apply_markers_to_project(&mut project, &views);
        let edited = &project.timeline.markers[0];
        assert_eq!(
            (edited.time, edited.label.as_str(), edited.color.as_str()),
            (9.0, "Edited", "#facc15")
        );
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
    fn apply_matches_by_id_not_index_when_reordered() {
        let first = model_marker();
        let second = second_model_marker();
        let mut project = project_with_markers(vec![first.clone(), second.clone()]);
        let mut views = markers_snapshot_from_project(&project);
        views.reverse();
        views[0].label = "Second-edited".to_string(); // m-2, now first
        apply_markers_to_project(&mut project, &views);
        assert_eq!(project.timeline.markers.len(), 2);
        assert_eq!(project.timeline.markers[0].id, "m-2");
        assert_eq!(project.timeline.markers[0].label, "Second-edited");
        assert_eq!(project.timeline.markers[0].comment, second.comment);
        assert_eq!(project.timeline.markers[0].extra, second.extra);
        assert_eq!(project.timeline.markers[1].id, "m-1");
        assert_eq!(project.timeline.markers[1].label, "Intro");
        assert_eq!(project.timeline.markers[1].comment, first.comment);
        assert_eq!(project.timeline.markers[1].extra, first.extra);
    }

    #[test]
    fn apply_new_empty_and_unknown_id_views_mint_fresh_unique_ids() {
        let mut project = project_with_markers(Vec::new());
        let views = vec![
            view(1.0, "A", "#111111"),
            MarkerView::new_with_id("ghost", 2.0, "B", "#222222"),
            view(3.0, "C", "#333333"),
        ];
        apply_markers_to_project(&mut project, &views);
        let markers = &project.timeline.markers;
        assert_eq!(markers.len(), 3);
        for marker in markers.iter() {
            assert!(!marker.id.is_empty(), "minted id is non-empty");
            assert!(
                marker.id.starts_with("marker-"),
                "minted id has marker- prefix: {}",
                marker.id
            );
            assert_ne!(marker.id, "ghost", "supplied unknown id not preserved");
            assert_eq!(marker.duration, None);
            assert_eq!(marker.comment, None);
            assert_eq!(marker.kind, None);
            assert_eq!(marker.author, None);
            assert_eq!(marker.status, None);
            assert_eq!(marker.replies, None);
            assert_eq!(marker.created_at, None);
            assert!(marker.extra.is_empty());
        }
        assert_ne!(markers[0].id, markers[1].id);
        assert_ne!(markers[0].id, markers[2].id);
        assert_ne!(markers[1].id, markers[2].id);
        // Second pass via snapshot keeps minted ids stable (no re-mint).
        let minted = project.timeline.markers.clone();
        let snapshot = markers_snapshot_from_project(&project);
        apply_markers_to_project(&mut project, &snapshot);
        assert_eq!(project.timeline.markers, minted);
    }

    #[test]
    fn apply_deletion_removes_absent_markers_and_empty_clears() {
        let mut project = project_with_markers(vec![model_marker(), second_model_marker()]);
        let snapshot = markers_snapshot_from_project(&project);
        let kept = vec![snapshot[0].clone()]; // m-1 only; m-2 deleted
        apply_markers_to_project(&mut project, &kept);
        assert_eq!(project.timeline.markers.len(), 1);
        assert_eq!(project.timeline.markers[0].id, "m-1");
        apply_markers_to_project(&mut project, &[]);
        assert!(project.timeline.markers.is_empty());
    }

    #[test]
    fn apply_ordering_is_panel_order_not_sorted() {
        let mut project = project_with_markers(Vec::new());
        let views = vec![
            view(9.0, "nine", "#111111"),
            view(1.0, "one", "#222222"),
            view(5.0, "five", "#333333"),
        ];
        apply_markers_to_project(&mut project, &views);
        let times: Vec<f64> = project.timeline.markers.iter().map(|m| m.time).collect();
        assert_eq!(times, vec![9.0, 1.0, 5.0], "apply never sorts");
        let labels: Vec<&str> = project
            .timeline
            .markers
            .iter()
            .map(|m| m.label.as_str())
            .collect();
        assert_eq!(labels, ["nine", "one", "five"]);
    }

    #[test]
    fn apply_duplicate_model_ids_first_wins() {
        let first = model_marker();
        let mut dup = model_marker();
        dup.label = "Duplicate".to_string();
        dup.comment = Some("dup comment".to_string());
        dup.extra.insert(
            "reviewNote".to_string(),
            serde_json::Value::String("dup keep".to_string()),
        );
        let mut project = project_with_markers(vec![first.clone(), dup]);
        let views = vec![MarkerView::new_with_id("m-1", 2.5, "Edited", "#ef4444")];
        apply_markers_to_project(&mut project, &views);
        assert_eq!(project.timeline.markers.len(), 1);
        assert_eq!(project.timeline.markers[0].label, "Edited");
        assert_eq!(project.timeline.markers[0].comment, first.comment);
        assert_eq!(project.timeline.markers[0].extra, first.extra);
    }

    #[test]
    fn apply_duplicate_view_ids_first_wins_unmatched_duplicates_mint() {
        let mut project = project_with_markers(vec![model_marker()]);
        let views = vec![
            MarkerView::new_with_id("m-1", 2.5, "First", "#111111"),
            MarkerView::new_with_id("m-1", 3.5, "Second", "#222222"),
            MarkerView::new_with_id("ghost", 4.5, "G1", "#333333"),
            MarkerView::new_with_id("ghost", 5.5, "G2", "#444444"),
        ];
        apply_markers_to_project(&mut project, &views);
        let markers = &project.timeline.markers;
        assert_eq!(markers.len(), 3);
        assert_eq!(markers[0].id, "m-1");
        assert_eq!(markers[0].label, "First", "first matched view wins");
        assert_eq!(markers[1].label, "G1");
        assert_eq!(markers[2].label, "G2");
        assert_ne!(markers[1].id, "ghost");
        assert_ne!(markers[2].id, "ghost");
        assert_ne!(
            markers[1].id, markers[2].id,
            "duplicate unmatched ids each mint a distinct id"
        );
        assert!(markers[1].id.starts_with("marker-"));
        assert!(markers[2].id.starts_with("marker-"));
    }

    #[test]
    fn apply_invalid_times_skipped_minus_zero_normalized_and_consume_nothing() {
        let first = model_marker();
        let second = second_model_marker();
        let mut project = project_with_markers(vec![first.clone(), second]);
        let views = vec![
            // Invalid m-1 views: skipped, consume nothing...
            MarkerView::new_with_id("m-1", f64::NAN, "Bad", "#000000"),
            MarkerView::new_with_id("m-1", f64::INFINITY, "Bad2", "#000000"),
            // ...so this later valid m-1 view still matches.
            MarkerView::new_with_id("m-1", 7.0, "Good", "#111111"),
            // Invalid for m-2: no valid view consumes it, so it is dropped.
            MarkerView::new_with_id("m-2", -1.0, "BadSecond", "#000000"),
            view(f64::NEG_INFINITY, "BadNew", "#000000"),
            view(-0.0, "Zero", "#222222"),
        ];
        apply_markers_to_project(&mut project, &views);
        let markers = &project.timeline.markers;
        assert_eq!(markers.len(), 2);
        assert_eq!(markers[0].id, "m-1");
        assert_eq!(markers[0].label, "Good");
        assert_eq!(markers[0].time, 7.0);
        assert_eq!(markers[0].comment, first.comment);
        assert_eq!(markers[0].extra, first.extra);
        assert_eq!(markers[1].label, "Zero");
        assert_eq!(markers[1].time, 0.0);
        assert!(!markers[1].time.is_sign_negative(), "-0.0 normalized to +0.0");
        assert!(markers[1].id.starts_with("marker-"));
        assert!(markers.iter().all(|m| m.id != "m-2"));
    }

    #[test]
    fn apply_legacy_empty_id_model_marker_is_not_matched() {
        let mut legacy = model_marker();
        legacy.id = String::new();
        let mut project = project_with_markers(vec![legacy]);
        apply_markers_to_project(&mut project, &[view(1.0, "New", "#111111")]);
        let markers = &project.timeline.markers;
        assert_eq!(markers.len(), 1);
        assert!(markers[0].id.starts_with("marker-"));
        assert!(markers[0].extra.is_empty(), "legacy extras not inherited");
        assert_eq!(markers[0].comment, None);
    }

    #[test]
    fn marker_view_id_serde_defaults_for_legacy_json() {
        let parsed: MarkerView =
            serde_json::from_str(r##"{"time_sec":1.0,"label":"a","color":"#111111"}"##)
                .expect("legacy MarkerView JSON parses");
        assert_eq!(parsed.id, "");
        assert_eq!(parsed, view(1.0, "a", "#111111"));
    }

    #[test]
    fn panel_add_then_apply_mints_delete_then_apply_removes() {
        let mut project = project_with_markers(Vec::new());
        let mut state = MarkersPanelState::default();
        state.add_marker_at_playhead(2.0, 60.0);
        apply_markers_to_project(&mut project, &state.markers);
        assert_eq!(project.timeline.markers.len(), 1);
        assert_eq!(project.timeline.markers[0].label, "Marker 1");
        assert!(project.timeline.markers[0].id.starts_with("marker-"));
        assert!(state.delete_selected().is_some());
        apply_markers_to_project(&mut project, &state.markers);
        assert!(project.timeline.markers.is_empty());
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

    // -- sorted list ops: add / remove / move / rename / between -----------

    #[test]
    fn add_marker_inserts_sorted_before_between_after_and_after_equals() {
        // Before everything.
        let mut markers = vec![view(5.0, "b", "#111111"), view(10.0, "c", "#222222")];
        assert_eq!(add_marker(&mut markers, 1.0, "a", "#000000"), Some(0));
        assert_eq!(markers[0].label, "a");

        // Between existing markers.
        let mut markers = vec![view(1.0, "a", "#111111"), view(10.0, "c", "#222222")];
        assert_eq!(add_marker(&mut markers, 5.0, "b", "#000000"), Some(1));
        assert_eq!(markers[1].label, "b");

        // After everything.
        let mut markers = vec![view(1.0, "a", "#111111"), view(5.0, "b", "#222222")];
        assert_eq!(add_marker(&mut markers, 9.0, "c", "#000000"), Some(2));
        assert_eq!(markers[2].label, "c");

        // Equal time: inserted after the existing marker at that time.
        let mut markers = vec![
            view(1.0, "a", "#111111"),
            view(5.0, "orig-at-5", "#222222"),
            view(9.0, "c", "#333333"),
        ];
        assert_eq!(add_marker(&mut markers, 5.0, "new-at-5", "#000000"), Some(2));
        let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["a", "orig-at-5", "new-at-5", "c"]);
    }

    #[test]
    fn add_marker_rejects_bad_times_and_normalizes_label_and_color() {
        let mut markers = vec![view(1.0, "existing", "#111111")];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(add_marker(&mut markers, bad, "x", "#000000"), None, "{bad}");
            assert_eq!(markers.len(), 1, "rejected add leaves the list unchanged");
        }
        // Zero is a valid time and lands first.
        assert_eq!(add_marker(&mut markers, 0.0, "zero", "#000000"), Some(0));
        assert_eq!(markers[0].time_sec, 0.0);

        // Label is trimmed; a valid color is normalized to lowercase #rrggbb.
        let idx = add_marker(&mut markers, 4.0, "  Chapter 1  ", "#ABCDEF").expect("added");
        assert_eq!(markers[idx].label, "Chapter 1");
        assert_eq!(markers[idx].color, "#abcdef");
        // Bare rrggbb (no '#') is accepted and gains the prefix.
        let idx = add_marker(&mut markers, 6.0, "bare", "00FF00").expect("added");
        assert_eq!(markers[idx].color, "#00ff00");

        // Blank label falls back to the default for the current count;
        // an invalid color falls back to DEFAULT_MARKER_COLOR.
        let expected_label = default_label_for_count(markers.len());
        let idx = add_marker(&mut markers, 8.0, "   ", "not-a-color").expect("added");
        assert_eq!(markers[idx].label, expected_label);
        assert_eq!(markers[idx].color, DEFAULT_MARKER_COLOR);
        let idx = add_marker(&mut markers, 9.0, "short", "#abc").expect("added");
        assert_eq!(markers[idx].color, DEFAULT_MARKER_COLOR);
    }

    #[test]
    fn remove_marker_at_removes_in_bounds_and_rejects_out_of_bounds() {
        let mut markers = vec![
            view(0.0, "a", "#111111"),
            view(5.0, "b", "#222222"),
            view(10.0, "c", "#333333"),
        ];
        assert_eq!(remove_marker_at(&mut markers, 3), None, "index == len is out of bounds");
        assert_eq!(remove_marker_at(&mut markers, 99), None);
        assert_eq!(markers.len(), 3, "failed removal leaves the list unchanged");

        assert_eq!(
            remove_marker_at(&mut markers, 1),
            Some(view(5.0, "b", "#222222"))
        );
        let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["a", "c"]);

        let mut empty: Vec<MarkerView> = Vec::new();
        assert_eq!(remove_marker_at(&mut empty, 0), None);
        // The pre-existing delete_marker alias keeps working identically.
        assert_eq!(delete_marker(&mut markers, 0), Some(view(0.0, "a", "#111111")));
    }

    #[test]
    fn move_marker_reindexes_resorts_after_equals_and_rejects_bad_input() {
        let mut markers = vec![
            view(0.0, "a", "#111111"),
            view(5.0, "b", "#222222"),
            view(10.0, "c", "#333333"),
            view(15.0, "d", "#444444"),
        ];
        // a: 0 -> 12 lands between c (10) and d (15).
        assert_eq!(move_marker(&mut markers, 0, 12.0), Some(2));
        let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["b", "c", "a", "d"]);
        assert_eq!(markers[2].time_sec, 12.0);

        // d: 15 -> 5 lands after the existing marker at 5 (stable for equals).
        assert_eq!(move_marker(&mut markers, 3, 5.0), Some(1));
        let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["b", "d", "c", "a"]);

        // Bad times and out-of-bounds indices are rejected, list unchanged.
        let snapshot = markers.clone();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -2.0] {
            assert_eq!(move_marker(&mut markers, 0, bad), None, "{bad}");
        }
        assert_eq!(move_marker(&mut markers, 99, 1.0), None);
        assert_eq!(move_marker(&mut markers, 4, 1.0), None, "index == len");
        assert_eq!(markers, snapshot);
    }

    #[test]
    fn rename_marker_trims_and_rejects_blank_and_out_of_bounds() {
        let mut markers = vec![view(0.0, "a", "#111111"), view(5.0, "b", "#222222")];
        assert!(rename_marker(&mut markers, 1, "  New name  "));
        assert_eq!(markers[1].label, "New name");

        assert!(!rename_marker(&mut markers, 1, "   "), "blank rejected");
        assert!(!rename_marker(&mut markers, 1, ""), "empty rejected");
        assert_eq!(markers[1].label, "New name", "rejected rename unchanged");
        assert!(!rename_marker(&mut markers, 99, "x"), "out of bounds");
        assert!(!rename_marker(&mut markers, 2, "x"), "index == len");
    }

    #[test]
    fn marker_note_helpers_trim_assign_clear_and_reject_out_of_bounds() {
        // MarkerView's only free-text field is `label`, so the note
        // helpers read/write it (no dedicated note field is added).
        let mut markers = vec![view(0.0, "a", "#111111"), view(5.0, "b", "#222222")];
        assert_eq!(marker_note(&markers, 0), Some("a"));
        assert_eq!(marker_note(&markers, 1), Some("b"));

        // Trimmed on assignment; interior spacing preserved verbatim.
        assert!(set_marker_note(&mut markers, 1, "  keep  inner  spaces  "));
        assert_eq!(markers[1].label, "keep  inner  spaces");
        assert_eq!(marker_note(&markers, 1), Some("keep  inner  spaces"));
        // Only the target's text changes.
        assert_eq!(markers[1].time_sec, 5.0);
        assert_eq!(markers[1].color, "#222222");
        assert_eq!(markers[0].label, "a");

        // Unlike rename_marker, a blank note is stored trimmed ("")
        // rather than rejected.
        assert!(set_marker_note(&mut markers, 1, "   "));
        assert_eq!(marker_note(&markers, 1), Some(""));
        assert!(set_marker_note(&mut markers, 1, ""));
        assert_eq!(markers[1].label, "");

        // Out-of-bounds writes fail and leave the slice untouched.
        assert!(set_marker_note(&mut markers, 1, "  note  "));
        let before = markers.clone();
        assert!(!set_marker_note(&mut markers, 2, "z"), "index == len");
        assert!(!set_marker_note(&mut markers, 99, "z"), "out of bounds");
        assert!(!clear_marker_note(&mut markers, 2), "index == len");
        assert!(!clear_marker_note(&mut markers, 99), "out of bounds");
        assert_eq!(markers, before, "failed writes leave the slice unchanged");
        assert_eq!(marker_note(&markers, 2), None, "index == len reads as None");
        assert_eq!(marker_note(&markers, 99), None);

        // Clear empties only the target's note and reports success.
        assert!(clear_marker_note(&mut markers, 1));
        assert_eq!(marker_note(&markers, 1), Some(""));
        assert_eq!(markers[0].label, "a", "clear touches only its target");

        // Empty slice: every access is out of bounds.
        let mut empty: Vec<MarkerView> = Vec::new();
        assert!(!set_marker_note(&mut empty, 0, "x"));
        assert!(!clear_marker_note(&mut empty, 0));
        assert_eq!(marker_note(&empty, 0), None);
        assert!(empty.is_empty());
    }

    #[test]
    fn markers_between_is_start_inclusive_end_exclusive_and_sorted() {
        // Deliberately unsorted input: the result is sorted by time, stable
        // for the two markers at 5.0 (input order preserved).
        let markers = vec![
            view(9.0, "at-end", "#111111"),
            view(2.0, "at-start", "#222222"),
            view(5.0, "first-at-5", "#333333"),
            view(0.0, "before", "#444444"),
            view(5.0, "second-at-5", "#555555"),
            view(12.0, "after", "#666666"),
        ];
        let between = markers_between(&markers, 2.0, 9.0);
        let labels: Vec<&str> = between.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["at-start", "first-at-5", "second-at-5"]);

        // Results are clones: editing one does not touch the input.
        let mut between = between;
        between[0].label = "edited".to_string();
        assert_eq!(
            markers.iter().find(|m| m.time_sec == 2.0).map(|m| m.label.as_str()),
            Some("at-start")
        );

        // Empty / reversed / invalid ranges yield nothing.
        assert!(markers_between(&markers, 5.0, 5.0).is_empty(), "empty range");
        assert!(markers_between(&markers, 9.0, 2.0).is_empty(), "reversed range");
        assert!(markers_between(&markers, f64::NAN, 9.0).is_empty(), "NaN start");
        assert!(markers_between(&markers, 0.0, f64::INFINITY).is_empty(), "infinite end");
        assert!(markers_between(&markers, -1.0, 9.0).is_empty(), "negative start");
        // A range covering everything returns every marker, sorted.
        let all = markers_between(&markers, 0.0, 13.0);
        assert_eq!(all.len(), markers.len());
        assert_eq!(all[0].label, "before");
        assert_eq!(all[all.len() - 1].label, "after");
    }

    // -- range query helpers: indices / nearest / at-or-before --------------

    #[test]
    fn marker_indices_in_range_table_half_open_invalid_swapped_and_edges() {
        // Sorted: indices 0..=5 at times 0, 2, 5, 5, 9, 12.
        let markers = vec![
            view(0.0, "a", "#111111"),
            view(2.0, "b", "#222222"),
            view(5.0, "c-first", "#333333"),
            view(5.0, "c-second", "#444444"),
            view(9.0, "d", "#555555"),
            view(12.0, "e", "#666666"),
        ];
        let cases: &[(f64, f64, &[usize])] = &[
            (2.0, 9.0, &[1, 2, 3]),       // start inclusive, end exclusive, both dups
            (0.0, 13.0, &[0, 1, 2, 3, 4, 5]), // covers everything
            (0.0, 12.0, &[0, 1, 2, 3, 4]),    // marker exactly at end excluded
            (5.0, 6.0, &[2, 3]),              // both markers at 5.0
            (3.0, 5.0, &[]),                  // gap; 5.0 itself excluded
            (12.0, 13.0, &[5]),               // last marker, start-inclusive
            (13.0, 99.0, &[]),                // past the end
            (5.0, 5.0, &[]),                  // empty range
            (0.0, 0.0, &[]),                  // empty range at zero
            (9.0, 2.0, &[]),                  // swapped bounds -> empty
            (f64::NAN, 9.0, &[]),             // invalid bounds -> empty
            (0.0, f64::NAN, &[]),
            (0.0, f64::INFINITY, &[]),
            (f64::NEG_INFINITY, 9.0, &[]),
            (-1.0, 9.0, &[]),
            (0.0, -1.0, &[]),
            (-0.0, 2.0, &[0]), // -0.0 bound is valid, normalized to 0.0
        ];
        for &(start, end, expected) in cases {
            assert_eq!(
                marker_indices_in_range(&markers, start, end),
                expected,
                "[{start}, {end})"
            );
        }
        // Cross-check against markers_between on the sorted slice:
        // mapping the indices yields exactly the cloned+sorted result
        // (and the input was not modified).
        let before = markers.clone();
        let indices = marker_indices_in_range(&markers, 2.0, 9.0);
        let mapped: Vec<MarkerView> = indices.iter().map(|&i| markers[i].clone()).collect();
        assert_eq!(mapped, markers_between(&markers, 2.0, 9.0));
        assert_eq!(markers, before, "input slice untouched");

        assert!(marker_indices_in_range(&[], 0.0, 10.0).is_empty(), "empty slice");
    }

    #[test]
    fn marker_indices_in_range_skips_invalid_marker_times_and_keeps_slice_order() {
        // Invalid stored times are skipped (never sanitized to 0.0);
        // valid neighbors keep their original indices.
        let markers = vec![
            view(f64::NAN, "nan", "#111111"),
            view(-1.0, "neg", "#222222"),
            view(0.0, "zero", "#333333"),
            view(f64::INFINITY, "inf", "#444444"),
            view(5.0, "five", "#555555"),
            view(f64::NEG_INFINITY, "neg-inf", "#666666"),
        ];
        assert_eq!(marker_indices_in_range(&markers, 0.0, 10.0), [2, 4]);

        // Unsorted input: indices come back in slice order, not
        // re-sorted by time (unlike markers_between).
        let unsorted = vec![
            view(5.0, "five-a", "#111111"),
            view(2.0, "two", "#222222"),
            view(5.0, "five-b", "#333333"),
            view(9.0, "nine", "#444444"),
        ];
        assert_eq!(marker_indices_in_range(&unsorted, 0.0, 6.0), [0, 1, 2]);
        assert_eq!(marker_indices_in_range(&unsorted, 5.0, 9.0), [0, 2]);
    }

    #[test]
    fn nearest_marker_index_table_ties_edges_and_invalid() {
        // Sorted: indices 0..=4 at times 0, 2, 5, 9, 12.
        let markers = vec![
            view(0.0, "a", "#111111"),
            view(2.0, "b", "#222222"),
            view(5.0, "c", "#333333"),
            view(9.0, "d", "#444444"),
            view(12.0, "e", "#555555"),
        ];
        let cases: &[(f64, Option<usize>)] = &[
            (0.0, Some(0)),     // exact first
            (5.0, Some(2)),     // exact
            (12.0, Some(4)),    // exact last
            (4.0, Some(2)),     // dist 1 to 5 beats 2 to 2
            (6.0, Some(2)),     // dist 1 to 5 beats 3 to 9
            (11.0, Some(4)),    // dist 1 to 12
            (100.0, Some(4)),   // past the end -> last
            (3.5, Some(1)),     // tie 2 vs 5 (1.5 each, binary-exact) -> earlier
            (7.0, Some(2)),     // tie 5 vs 9 (2 each) -> earlier
            (1.0, Some(0)),     // tie 0 vs 2 (1 each) -> earlier
            (10.5, Some(3)),    // tie 9 vs 12 (1.5 each) -> earlier
            (-0.0, Some(0)),    // -0.0 query is valid, normalizes to 0.0
        ];
        for &(query, expected) in cases {
            assert_eq!(
                nearest_marker_index(&markers, query),
                expected,
                "query {query}"
            );
        }

        // Before the first / after the last on a shifted slice, and a
        // single-marker slice.
        let shifted = vec![view(5.0, "a", ""), view(10.0, "b", "")];
        assert_eq!(nearest_marker_index(&shifted, 0.0), Some(0));
        assert_eq!(nearest_marker_index(&shifted, 99.0), Some(1));
        assert_eq!(nearest_marker_index(&[view(3.0, "only", "")], 0.0), Some(0));

        // Duplicate times: distance ties go to the earlier index.
        let dups = vec![
            view(5.0, "first", ""),
            view(5.0, "second", ""),
            view(10.0, "third", ""),
        ];
        assert_eq!(nearest_marker_index(&dups, 5.0), Some(0), "exact dup tie");
        assert_eq!(nearest_marker_index(&dups, 6.0), Some(0), "both dups dist 1");

        // Unsorted slice: nearest by distance regardless of order.
        let unsorted = vec![view(10.0, "a", ""), view(0.0, "b", ""), view(5.0, "c", "")];
        assert_eq!(nearest_marker_index(&unsorted, 4.0), Some(2));
        assert_eq!(nearest_marker_index(&unsorted, 9.0), Some(0));
    }

    #[test]
    fn nearest_marker_index_invalid_query_empty_and_invalid_markers() {
        let markers = vec![view(0.0, "a", ""), view(5.0, "b", "")];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(nearest_marker_index(&markers, bad), None, "query {bad}");
        }
        assert_eq!(nearest_marker_index(&[], 1.0), None, "empty slice");

        // Invalid stored times are skipped, not coerced to 0.0; their
        // indices are simply never returned.
        let dirty = vec![view(f64::NAN, "nan", ""), view(5.0, "five", ""), view(-2.0, "neg", "")];
        assert_eq!(nearest_marker_index(&dirty, 0.0), Some(1));
        let all_bad = vec![
            view(f64::NAN, "nan", ""),
            view(-1.0, "neg", ""),
            view(f64::INFINITY, "inf", ""),
        ];
        assert_eq!(nearest_marker_index(&all_bad, 1.0), None, "no valid marker times");
    }

    #[test]
    fn marker_at_or_before_table_sorted_ties_and_edges() {
        // Sorted: indices 0..=4 at times 0, 5, 5, 10, 15.
        let markers = vec![
            view(0.0, "a", "#111111"),
            view(5.0, "b-first", "#222222"),
            view(5.0, "b-second", "#333333"),
            view(10.0, "c", "#444444"),
            view(15.0, "d", "#555555"),
        ];
        let cases: &[(f64, Option<usize>)] = &[
            (15.0, Some(4)),  // exact last
            (100.0, Some(4)), // past the end -> last
            (10.0, Some(3)),  // exact
            (7.0, Some(2)),   // between 5 and 10 -> last marker at 5
            (5.0, Some(2)),   // exact dup time -> last duplicate index
            (4.0, Some(0)),   // between 0 and 5
            (0.0, Some(0)),   // exact first
            (-0.0, Some(0)),  // -0.0 query is valid, normalizes to 0.0
        ];
        for &(query, expected) in cases {
            assert_eq!(
                marker_at_or_before(&markers, query),
                expected,
                "query {query}"
            );
        }
        // Label-level pin for the duplicate tie: 5.0 lands on the
        // second of the two markers at 5.0.
        let at_five = marker_at_or_before(&markers, 5.0).expect("marker at 5");
        assert_eq!(markers[at_five].label, "b-second");

        // Before the first marker: nothing is at-or-before the query.
        let shifted = vec![view(5.0, "a", ""), view(10.0, "b", "")];
        assert_eq!(marker_at_or_before(&shifted, 0.0), None);
        assert_eq!(marker_at_or_before(&shifted, 4.999), None);
        assert_eq!(marker_at_or_before(&shifted, 5.0), Some(0));
    }

    #[test]
    fn marker_at_or_before_invalid_query_empty_invalid_markers_and_unsorted_fallback() {
        let markers = vec![view(0.0, "a", ""), view(5.0, "b", "")];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(marker_at_or_before(&markers, bad), None, "query {bad}");
        }
        assert_eq!(marker_at_or_before(&[], 1.0), None, "empty slice");

        // Invalid stored times are skipped, not coerced to 0.0, so
        // they cannot satisfy a small query.
        let dirty = vec![view(f64::NAN, "nan", ""), view(5.0, "five", ""), view(10.0, "ten", "")];
        assert_eq!(marker_at_or_before(&dirty, 0.0), None);
        assert_eq!(marker_at_or_before(&dirty, 7.0), Some(1));
        assert_eq!(marker_at_or_before(&dirty, 10.0), Some(2));
        let all_bad = vec![view(f64::NAN, "nan", ""), view(-1.0, "neg", "")];
        assert_eq!(marker_at_or_before(&all_bad, 99.0), None, "no valid marker times");

        // Documented unsorted fallback (sorted slices are the
        // precondition): the literal last index in slice order whose
        // time is <= the query — here index 2 (time 0.0), even though
        // the greater time 5.0 sits at index 0. Sorting first would
        // give the temporal answer instead.
        let unsorted = vec![view(5.0, "a", ""), view(10.0, "b", ""), view(0.0, "c", "")];
        assert_eq!(marker_at_or_before(&unsorted, 7.0), Some(2));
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

    #[test]
    fn state_add_marker_selects_new_marker_and_preserves_selection_on_reject() {
        let mut state = MarkersPanelState {
            markers: vec![view(5.0, "b", "#222222")],
            selected: Some(0),
            ..MarkersPanelState::default()
        };
        assert_eq!(state.add_marker(1.0, "a", "#111111"), Some(0));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("a"));

        assert_eq!(state.add_marker(f64::NAN, "bad", "#000000"), None);
        assert_eq!(state.markers.len(), 2, "rejected add unchanged");
        assert_eq!(state.selected, Some(0), "valid selection preserved");

        assert_eq!(state.add_marker(9.0, "c", "#333333"), Some(2));
        assert_eq!(state.selected, Some(2));
    }

    #[test]
    fn state_remove_marker_at_shifts_clamps_and_clears_selection() {
        let mut state = MarkersPanelState {
            markers: vec![
                view(0.0, "a", "#111111"),
                view(5.0, "b", "#222222"),
                view(10.0, "c", "#333333"),
                view(15.0, "d", "#444444"),
            ],
            selected: Some(2), // c
            ..MarkersPanelState::default()
        };
        // Removing before the selection shifts it down, same marker.
        assert_eq!(state.remove_marker_at(0).map(|m| m.label), Some("a".to_string()));
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("c"));

        // Removing the selected marker selects the one that takes its place.
        assert_eq!(state.remove_marker_at(1).map(|m| m.label), Some("c".to_string()));
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("d"));

        // Removing the selected last marker clamps to the new last marker.
        assert_eq!(state.remove_marker_at(1).map(|m| m.label), Some("d".to_string()));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("b"));

        // Out-of-bounds removal: None, valid selection preserved...
        assert_eq!(state.remove_marker_at(99), None);
        assert_eq!(state.selected, Some(0));
        // ...but a stale selection is cleared.
        state.selected = Some(99);
        assert_eq!(state.remove_marker_at(99), None);
        assert_eq!(state.selected, None);

        // Removing the only marker clears the selection entirely.
        state.selected = Some(0);
        assert!(state.remove_marker_at(0).is_some());
        assert_eq!(state.selected, None);
    }

    #[test]
    fn state_move_marker_selection_follows_its_marker() {
        let mut state = MarkersPanelState {
            markers: vec![
                view(0.0, "a", "#111111"),
                view(5.0, "b", "#222222"),
                view(10.0, "c", "#333333"),
            ],
            selected: Some(0), // a
            ..MarkersPanelState::default()
        };
        // Moving the selected marker reselects it at its new index.
        assert_eq!(state.move_marker(0, 20.0), Some(2));
        assert_eq!(state.selected, Some(2));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("a"));

        // Moving another marker keeps the selection on its (shifted) marker.
        assert_eq!(state.move_marker(0, 25.0), Some(2)); // b to the end
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_marker().map(|m| m.label.as_str()), Some("a"));

        // Rejected moves preserve the selection.
        assert_eq!(state.move_marker(0, f64::NAN), None);
        assert_eq!(state.move_marker(99, 1.0), None);
        assert_eq!(state.selected, Some(1));
    }

    #[test]
    fn state_rename_and_between_delegate_with_selection_safety() {
        let mut state = MarkersPanelState {
            markers: vec![view(0.0, "a", "#111111"), view(5.0, "b", "#222222")],
            selected: Some(1),
            ..MarkersPanelState::default()
        };
        assert!(state.rename_marker(0, "  a-renamed  "));
        assert_eq!(state.markers[0].label, "a-renamed");
        assert_eq!(state.selected, Some(1), "selection index unchanged");
        assert!(!state.rename_marker(0, "   "), "blank rejected");
        assert_eq!(state.markers[0].label, "a-renamed");
        assert!(!state.rename_marker(99, "x"));

        // A stale selection is cleared even by a rejected rename.
        state.selected = Some(99);
        assert!(!state.rename_marker(0, " "));
        assert_eq!(state.selected, None);

        let between = state.markers_between(0.0, 5.0);
        assert_eq!(between.len(), 1, "start inclusive, end exclusive");
        assert_eq!(between[0].label, "a-renamed");
        assert_eq!(between, markers_between(&state.markers, 0.0, 5.0));
    }

    #[test]
    fn state_delete_selected_clears_stale_selection() {
        let mut state = MarkersPanelState {
            markers: vec![view(0.0, "a", "#111111")],
            selected: Some(99),
            ..MarkersPanelState::default()
        };
        assert!(state.delete_selected().is_none());
        assert_eq!(state.selected, None, "stale selection cleared, not left dangling");
        assert_eq!(state.markers.len(), 1, "nothing removed");
    }

    // -- timecode label -------------------------------------------------------

    #[test]
    fn timecode_formats_marker_time() {
        assert_eq!(view(65.5, "hi", "").timecode(), "01:05.5");
        assert_eq!(view(0.0, "hi", "").timecode(), "00:00.0");
    }

    // -- JSON snapshot ---------------------------------------------------------

    #[test]
    fn json_to_json_pretty_array_with_view_field_names() {
        // Golden: keys are the actual `MarkerView` field names —
        // `time_sec` verbatim (not the model wire name `time`) and
        // `id` included. serde_json's `Map` (no `preserve_order` in
        // this crate) orders keys alphabetically, hence
        // color/id/label/time_sec in the pretty output.
        let json = markers_to_json(&[
            MarkerView::new_with_id("m-1", 2.5, "Intro", "#ef4444"),
            view(0.0, "Start", "#3b82f6"),
        ]);
        assert_eq!(
            json,
            "[\n  {\n    \"color\": \"#ef4444\",\n    \"id\": \"m-1\",\n    \"label\": \"Intro\",\n    \"time_sec\": 2.5\n  },\n  {\n    \"color\": \"#3b82f6\",\n    \"id\": \"\",\n    \"label\": \"Start\",\n    \"time_sec\": 0.0\n  }\n]"
        );
        assert!(json.contains("\"time_sec\""), "{json}");
        assert!(!json.contains("\"time\":"), "no translated model key: {json}");
        assert!(json.contains('\n'), "pretty-printed: {json}");
    }

    #[test]
    fn json_roundtrip_valid_markers_is_identity_and_preserves_order() {
        // Deliberately unsorted, and with values the old sanitizing
        // import would have rewritten (blank label, padded label,
        // uppercase/bare color, empty id/color): a snapshot round
        // trip is verbatim for every marker with a valid time
        // (finite, >= 0.0). `label` is also the T1852 note text (see
        // `set_marker_note`), so notes round trip through it.
        let markers = vec![
            MarkerView::new_with_id("m-1", 2.5, "Intro", "#ef4444"),
            MarkerView::new_with_id("", 0.0, "", ""),
            MarkerView::new_with_id("m-3", 12.25, "  padded note  ", "#ABCDEF"),
            view(3.0, "bare", "00FF00"),
        ];
        let json = markers_to_json(&markers);
        assert_eq!(markers_from_json(&json), Ok(markers.clone()));
        assert_eq!(
            markers_from_json_with_report(&json),
            Ok((markers, 0)),
            "valid round trip skips nothing"
        );
        // Empty list round trips through the bare empty array.
        assert_eq!(markers_to_json(&[]), "[]");
        assert_eq!(markers_from_json("[]"), Ok(Vec::new()));
        assert_eq!(markers_from_json_with_report("[]"), Ok((Vec::new(), 0)));
    }

    #[test]
    fn json_roundtrip_dirty_markers_drops_invalid_times_verbatim_rest() {
        let dirty = vec![
            MarkerView::new_with_id("m-1", 1.0, "  Intro  ", "#ABCDEF"),
            view(2.0, "", "bogus"),
            view(-1.0, "Bad", "#111111"),
            view(f64::NAN, "NaN", "#111111"),
            view(f64::INFINITY, "Inf", "#111111"),
            MarkerView::new_with_id("m-2", 3.0, "Keep", "00FF00"),
        ];
        // Only time validity gates the round trip: surviving entries
        // are verbatim (no trim/default-label/color sanitizing).
        let expected = vec![
            MarkerView::new_with_id("m-1", 1.0, "  Intro  ", "#ABCDEF"),
            view(2.0, "", "bogus"),
            MarkerView::new_with_id("m-2", 3.0, "Keep", "00FF00"),
        ];
        let json = markers_to_json(&dirty);
        // Non-finite times serialize as null (via `json!`) and are
        // dropped on import, like the negative-time entry.
        assert_eq!(markers_from_json(&json), Ok(expected.clone()));
        assert_eq!(markers_from_json_with_report(&json), Ok((expected, 3)));
    }

    #[test]
    fn json_from_json_tolerant_table_and_skipped_count() {
        let json = r##"[
            {"id": "m-1", "time_sec": 1.5, "label": "  Intro  ", "color": "#ABCDEF", "extra": 1},
            {"time_sec": 2},
            {"id": 42, "time_sec": 3, "label": null, "color": 123},
            {"id": "m-4", "time_sec": 4, "label": "", "color": "not-a-color"},
            {"time_sec": -1, "label": "negative", "color": "#111111"},
            {"time_sec": "5", "label": "string-time", "color": "#111111"},
            {"time_sec": null, "label": "null-time", "color": "#111111"},
            {"label": "no-time_sec", "color": "#111111"},
            {"time": 6, "label": "legacy-time-key", "color": "#111111"},
            "not-an-object",
            42,
            {"time_sec": 7, "label": "Extra", "color": "#123456", "id": "m-9", "duration": 2.0}
        ]"##;
        let expected = vec![
            // String fields verbatim (no trim/color sanitizing); unknown keys ignored.
            MarkerView::new_with_id("m-1", 1.5, "  Intro  ", "#ABCDEF"),
            // Missing id/label/color default to "" (no default label/color).
            view(2.0, "", ""),
            // Non-string/null id/label/color also default to "" — not a skip.
            view(3.0, "", ""),
            // Blank label and non-canonical color are kept verbatim.
            MarkerView::new_with_id("m-4", 4.0, "", "not-a-color"),
            MarkerView::new_with_id("m-9", 7.0, "Extra", "#123456"),
        ];
        // Skipped (missing/invalid `time_sec` only): negative, string,
        // null, absent, legacy `time` key, and the two non-objects.
        assert_eq!(markers_from_json_with_report(json), Ok((expected.clone(), 7)));
        assert_eq!(markers_from_json(json), Ok(expected));
    }

    #[test]
    fn json_from_json_skipped_count_counts_only_invalid_time_entries() {
        let json = r##"[
            {"id": "a", "time_sec": 1, "label": "a", "color": "#111111"},
            {"time_sec": -2, "label": "b", "color": "#111111"},
            42,
            {"time_sec": 3, "label": "c", "color": "#222222"}
        ]"##;
        assert_eq!(
            markers_from_json_with_report(json),
            Ok((
                vec![
                    MarkerView::new_with_id("a", 1.0, "a", "#111111"),
                    view(3.0, "c", "#222222")
                ],
                2
            ))
        );
        // `-0.0` is a valid time and normalizes to `0.0`.
        let parsed =
            markers_from_json(r##"[{"time_sec": -0.0, "label": "z", "color": "#000000"}]"##)
                .expect("minus zero parses");
        assert_eq!(parsed, vec![view(0.0, "z", "#000000")]);
        assert!(!parsed[0].time_sec.is_sign_negative());
    }

    #[test]
    fn json_from_json_malformed_or_non_array_is_err() {
        // `Err` only on malformed JSON / non-array top level — which
        // now includes the wrapped `{"markers": [...]}` object shape.
        for bad in [
            "",
            "not json",
            "[{",
            "42",
            "\"hi\"",
            "null",
            "true",
            "{}",
            "{\"markers\": []}",
            "{\"markers\": 42}",
            "{\"markers\": null}",
            "{\"other\": []}",
        ] {
            assert!(markers_from_json(bad).is_err(), "from_json Err for {bad:?}");
            assert!(
                markers_from_json_with_report(bad).is_err(),
                "with_report Err for {bad:?}"
            );
        }
    }

    #[test]
    fn json_from_json_bare_array_full_snapshot_fields() {
        // Bare array only; all four view fields are read, unknown
        // keys ignored, order preserved.
        let json = r##"[
            {"id": "m-1", "time_sec": 1.5, "label": "Intro", "color": "#ef4444"},
            {"id": "m-2", "time_sec": 9, "label": "Outro", "color": "#111111", "comment": "x"}
        ]"##;
        let expected = vec![
            MarkerView::new_with_id("m-1", 1.5, "Intro", "#ef4444"),
            MarkerView::new_with_id("m-2", 9.0, "Outro", "#111111"),
        ];
        assert_eq!(markers_from_json(json), Ok(expected.clone()));
        assert_eq!(markers_from_json_with_report(json), Ok((expected, 0)));
        assert_eq!(markers_from_json("[]"), Ok(Vec::new()));
    }

    // -- beat markers (migration 3.4.12 partial) -----------------------------

    fn beat(time: f64, strength: f64, index: i64, is_downbeat: bool) -> BeatMarker {
        BeatMarker {
            time,
            strength,
            index,
            is_downbeat,
            extra: Map::new(),
        }
    }

    #[test]
    fn beats_from_times_sorts_dedupes_numbers_and_marks_downbeats() {
        let beats = beats_from_times(&[
            2.0,
            -0.0,
            0.5,
            f64::NAN,
            -3.0,
            1.0,
            1.0005, // within 1e-3 of 1.0: deduped, earliest kept
            0.5,    // exact duplicate
            f64::INFINITY,
            4.0,
            8.0,
            12.0,
        ]);
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.0, 0.5, 1.0, 2.0, 4.0, 8.0, 12.0]);
        assert!(!beats[0].time.is_sign_negative(), "-0.0 normalized");
        let indices: Vec<i64> = beats.iter().map(|b| b.index).collect();
        assert_eq!(indices, vec![0, 1, 2, 3, 4, 5, 6], "0-based sorted positions");
        let downbeats: Vec<bool> = beats.iter().map(|b| b.is_downbeat).collect();
        assert_eq!(
            downbeats,
            vec![true, false, false, false, true, false, false],
            "web grid convention: index % 4 == 0"
        );
        assert!(
            beats.iter().all(|b| b.strength == DEFAULT_BEAT_STRENGTH && b.extra.is_empty())
        );

        assert!(beats_from_times(&[]).is_empty());
        assert!(beats_from_times(&[f64::NAN, -1.0, f64::INFINITY]).is_empty());
    }

    // -- beat snap targets (T2788; T2785 audit slice A0) -------------------

    #[test]
    fn snap_time_to_nearest_beat_nearest_window_edge_and_ties() {
        let beats = vec![
            beat(1.0, 0.3, 10, false),
            beat(2.0, 0.9, 20, true),
            beat(4.0, 0.5, 30, false),
        ];
        // Nearest within window; the winning beat clones verbatim
        // (strength/index/is_downbeat preserved). Window edge is
        // inclusive: distance exactly 0.25 (binary-exact) snaps.
        let hit = snap_time_to_nearest_beat(1.25, &beats, 0.25).unwrap();
        assert_eq!(hit, beats[0], "edge-inclusive hit clones verbatim");
        assert_eq!(
            snap_time_to_nearest_beat(1.75, &beats, 0.25).unwrap().time,
            2.0
        );
        assert_eq!(
            snap_time_to_nearest_beat(0.75, &beats, 0.25).unwrap().index,
            10
        );
        // Beyond the window: no snap.
        assert_eq!(snap_time_to_nearest_beat(1.3, &beats, 0.25), None);
        assert_eq!(snap_time_to_nearest_beat(3.0, &beats, 0.25), None);

        // Tie (equidistant beats): earliest slice entry wins — on a
        // sorted slice that is the earlier beat time.
        let sorted = vec![beat(1.0, 1.0, 0, false), beat(2.0, 1.0, 1, false)];
        assert_eq!(
            snap_time_to_nearest_beat(1.5, &sorted, 0.5).unwrap().time,
            1.0,
            "sorted tie -> earlier time"
        );
        // On unsorted input slice order (not time order) decides.
        let unsorted = vec![beat(2.0, 1.0, 21, true), beat(1.0, 1.0, 20, false)];
        let hit = snap_time_to_nearest_beat(1.5, &unsorted, 0.5).unwrap();
        assert_eq!((hit.time, hit.index), (2.0, 21), "unsorted tie -> first entry");
        let unsorted = vec![beat(1.0, 1.0, 20, false), beat(2.0, 1.0, 21, true)];
        assert_eq!(
            snap_time_to_nearest_beat(1.5, &unsorted, 0.5).unwrap().index,
            20
        );
        // Duplicate times resolve to the first entry.
        let dupes = vec![beat(1.0, 0.3, 3, false), beat(1.0, 0.9, 4, false)];
        assert_eq!(
            snap_time_to_nearest_beat(1.0, &dupes, 0.1).unwrap().index,
            3,
            "duplicate time -> first entry"
        );
    }

    #[test]
    fn snap_time_to_nearest_beat_empty_invalid_and_sanitized_window() {
        let one = vec![beat(1.0, 1.0, 0, false)];
        assert_eq!(snap_time_to_nearest_beat(1.0, &[], 0.5), None, "empty beats");
        // No valid stored beat: invalid times are skipped, not coerced
        // to 0.0 (a coerced NaN would spuriously match this query).
        let invalid = vec![
            beat(f64::NAN, 1.0, 0, false),
            beat(-1.0, 1.0, 1, false),
            beat(f64::INFINITY, 1.0, 2, false),
        ];
        assert_eq!(snap_time_to_nearest_beat(0.0, &invalid, 0.5), None);
        let mixed = vec![beat(f64::NAN, 1.0, 9, false), beat(2.0, 1.0, 1, false)];
        assert_eq!(
            snap_time_to_nearest_beat(0.1, &mixed, 0.1),
            None,
            "NaN beat skipped; 2.0 is out of window"
        );
        // Invalid query times never snap; -0.0 is a valid 0.0 query.
        for bad_query in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(
                snap_time_to_nearest_beat(bad_query, &one, 0.5),
                None,
                "query {bad_query}"
            );
        }
        let zero = vec![beat(0.0, 1.0, 0, false)];
        assert_eq!(
            snap_time_to_nearest_beat(-0.0, &zero, 0.1).unwrap().time,
            0.0,
            "-0.0 queries 0.0"
        );

        // Invalid windows fail closed even on an exact beat; a zero
        // window is valid and matches only the exact time.
        for bad_window in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5] {
            assert_eq!(
                snap_time_to_nearest_beat(1.0, &one, bad_window),
                None,
                "window {bad_window}"
            );
        }
        assert!(snap_time_to_nearest_beat(1.0, &one, 0.0).is_some(), "0 window, exact");
        assert_eq!(snap_time_to_nearest_beat(1.25, &one, 0.0), None);
        assert!(snap_time_to_nearest_beat(1.0, &one, -0.0).is_some(), "-0.0 window = 0");

        // Finite windows clamp to MAX_BEAT_SNAP_SEC (1.0): distance 1.0
        // snaps, 1.25 does not, however large the raw window.
        let three = vec![beat(3.0, 1.0, 0, false)];
        assert!(snap_time_to_nearest_beat(2.0, &three, 5.0).is_some());
        assert_eq!(snap_time_to_nearest_beat(1.75, &three, 5.0), None);
    }

    #[test]
    fn beat_target_times_transform_mapping_and_filtering() {
        let b = |time: f64| beat(time, 1.0, 0, false);
        // Unsorted input maps and sorts: start + (beat - in_point).
        let beats = vec![b(2.5), b(0.5), b(1.5)];
        assert_eq!(
            beat_target_times(&beats, (10.0, 0.5)),
            vec![10.0, 11.0, 12.0]
        );
        // Web-test shape (music at t=5, in=2): beats rebase onto 5, 6, 7.
        let beats = vec![b(2.0), b(3.0), b(4.0)];
        assert_eq!(beat_target_times(&beats, (5.0, 2.0)), vec![5.0, 6.0, 7.0]);
        // Identity transform.
        assert_eq!(beat_target_times(&beats, (0.0, 0.0)), vec![2.0, 3.0, 4.0]);

        // Beats before in_point are trimmed out of the source: dropped
        // even when they would map to a positive timeline time (7.0).
        let beats = vec![b(2.0), b(5.0), b(6.0)];
        assert_eq!(beat_target_times(&beats, (10.0, 5.0)), vec![10.0, 11.0]);
        // Negative mapped results are dropped likewise; invalid stored
        // beats are skipped.
        let beats = vec![
            b(f64::NAN),
            b(-1.0),
            b(f64::INFINITY),
            b(4.0),
            b(5.0),
            b(6.0),
        ];
        assert_eq!(beat_target_times(&beats, (0.0, 5.0)), vec![0.0, 1.0]);

        // Invalid transform components -> no targets at all.
        let beats = vec![b(1.0)];
        for bad in [
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::INFINITY, 0.0),
            (0.0, f64::NEG_INFINITY),
            (-1.0, 0.0),
            (0.0, -1.0),
        ] {
            assert!(beat_target_times(&beats, bad).is_empty(), "transform {bad:?}");
        }
        // Non-finite mapped result (overflow) is dropped (finite only).
        let beats = vec![b(f64::MAX)];
        assert!(beat_target_times(&beats, (f64::MAX, 0.0)).is_empty());

        // -0.0 normalizes to 0.0; exact duplicates collapse after sorting.
        let beats = vec![b(-0.0)];
        let targets = beat_target_times(&beats, (0.0, 0.0));
        assert_eq!(targets, vec![0.0]);
        assert!(!targets[0].is_sign_negative());
        let beats = vec![b(1.0), b(1.0), b(2.0)];
        assert_eq!(beat_target_times(&beats, (0.0, 0.0)), vec![1.0, 2.0]);
        assert!(beat_target_times(&[], (5.0, 2.0)).is_empty());
    }

    #[test]
    fn resolve_snap_target_and_should_snap_config_rules() {
        let b = |time: f64| beat(time, 1.0, 0, false);
        // Config plumbing: verbatim storage, sanitized accessor, default.
        let cfg = SnapConfig::default();
        assert!(!cfg.enabled, "default is opt-in");
        assert_eq!(cfg.max_distance_sec, DEFAULT_BEAT_SNAP_MAX_SEC);
        assert_eq!(
            cfg.sanitized_max_distance_sec(),
            Some(DEFAULT_BEAT_SNAP_MAX_SEC)
        );
        assert_eq!(SnapConfig::new(true, 5.0).max_distance_sec, 5.0);
        assert_eq!(
            SnapConfig::new(true, 5.0).sanitized_max_distance_sec(),
            Some(MAX_BEAT_SNAP_SEC),
            "finite window clamps to 1.0"
        );
        for bad in [f64::NAN, f64::INFINITY, -0.5] {
            assert_eq!(SnapConfig::new(true, bad).sanitized_max_distance_sec(), None);
        }

        // should_snap is the raw-domain predicate (beats' own coords).
        let beats = vec![b(1.0), b(2.0)];
        let on = SnapConfig::new(true, 0.25);
        assert!(should_snap(&on, 1.25, &beats), "edge-inclusive");
        assert!(!should_snap(&on, 1.3, &beats));
        assert!(!should_snap(&SnapConfig::new(false, 0.25), 1.0, &beats), "disabled");
        assert!(!should_snap(&on, 1.0, &[]), "empty beats");

        // resolve_snap_target works in timeline coords via the transform.
        // Stored beats [4, 2, 3] (unsorted) with (start 5, in 2) target
        // timeline [5, 6, 7].
        let beats = vec![b(4.0), b(2.0), b(3.0)];
        assert_eq!(
            resolve_snap_target(5.25, &beats, &on, (5.0, 2.0)),
            Some(5.0),
            "window edge snaps"
        );
        assert_eq!(resolve_snap_target(5.5, &beats, &on, (5.0, 2.0)), None);
        // Tie -> earlier timeline target, regardless of beat input order.
        let tie_cfg = SnapConfig::new(true, 0.5);
        assert_eq!(
            resolve_snap_target(5.5, &beats, &tie_cfg, (5.0, 2.0)),
            Some(5.0)
        );
        // Disabled / invalid config / invalid query / invalid transform.
        assert_eq!(
            resolve_snap_target(5.0, &beats, &SnapConfig::new(false, 0.25), (5.0, 2.0)),
            None,
            "disabled never snaps"
        );
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5] {
            assert_eq!(
                resolve_snap_target(5.0, &beats, &SnapConfig::new(true, bad), (5.0, 2.0)),
                None,
                "window {bad}"
            );
            assert!(!should_snap(&SnapConfig::new(true, bad), 2.0, &beats));
        }
        assert_eq!(resolve_snap_target(f64::NAN, &beats, &on, (5.0, 2.0)), None);
        assert_eq!(resolve_snap_target(-1.0, &beats, &on, (5.0, 2.0)), None);
        assert_eq!(resolve_snap_target(5.0, &beats, &on, (f64::NAN, 2.0)), None);
        assert_eq!(resolve_snap_target(5.0, &[], &on, (5.0, 2.0)), None);
        // Oversized finite window clamps to 1.0 through resolve too.
        let wide = SnapConfig::new(true, 2.0);
        let single = vec![b(2.0)]; // timeline target 5.0 under (5, 2)
        assert_eq!(resolve_snap_target(6.0, &single, &wide, (5.0, 2.0)), Some(5.0));
        assert_eq!(resolve_snap_target(6.5, &single, &wide, (5.0, 2.0)), None);
    }

    #[test]
    fn add_beat_at_dedupes_within_eps_sorts_and_assigns_next_index() {
        // Deliberately unsorted, with non-positional analysis indices.
        let mut beats = vec![
            beat(10.0, 0.5, 7, true),
            beat(2.0, 0.75, 3, false),
        ];
        assert!(add_beat_at(&mut beats, 5.0));
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![2.0, 5.0, 10.0], "inserted keeping sorted order");
        let added = &beats[1];
        assert_eq!(added.index, 8, "max existing index (7) + 1; no renumbering");
        assert_eq!(added.strength, DEFAULT_BEAT_STRENGTH);
        assert!(!added.is_downbeat, "a manual tap is not a downbeat");
        assert!(added.extra.is_empty());
        assert_eq!(beats[0].index, 3, "existing indices untouched");
        assert_eq!(beats[2].index, 7);

        // Within 1e-3 of an existing beat: no-op false, existing beat
        // (including its strength/index) preserved verbatim.
        assert!(!add_beat_at(&mut beats, 5.0005), "0.0005 < eps: duplicate");
        assert!(!add_beat_at(&mut beats, 2.0), "exact time: duplicate");
        assert_eq!(beats.len(), 3);
        assert_eq!(beats[1].time, 5.0);
        assert_eq!(beats[1].index, 8);
        assert_eq!(beats[1].strength, DEFAULT_BEAT_STRENGTH);

        // Outside epsilon from every beat: inserted.
        assert!(add_beat_at(&mut beats, 5.002), "0.002 > eps from 5.0");
        assert_eq!(beats.len(), 4);
        assert_eq!(beats[2].time, 5.002);
        assert_eq!(beats[2].index, 9, "next index after the previous add");

        // Invalid times are rejected unchanged.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(!add_beat_at(&mut beats, bad), "{bad}");
        }
        assert_eq!(beats.len(), 4);

        // Full-field form preserves caller strength/downbeat; a
        // non-finite strength falls back to the default.
        assert!(add_beat_marker(&mut beats, 20.0, 0.25, true));
        let custom = beats.iter().find(|b| b.time == 20.0).expect("custom beat");
        assert_eq!((custom.strength, custom.is_downbeat), (0.25, true));
        assert!(add_beat_marker(&mut beats, 30.0, f64::NAN, false));
        let fallback = beats.iter().find(|b| b.time == 30.0).expect("fallback beat");
        assert_eq!(fallback.strength, DEFAULT_BEAT_STRENGTH);

        // Empty list: first beat gets index 0; -0.0 normalizes to 0.0.
        let mut fresh: Vec<BeatMarker> = Vec::new();
        assert!(add_beat_at(&mut fresh, -0.0));
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].index, 0);
        assert_eq!(fresh[0].time, 0.0);
        assert!(!fresh[0].time.is_sign_negative());
    }

    #[test]
    fn remove_beat_at_nearest_within_eps_ties_first_and_rejects_far() {
        // Within epsilon: the beat at 2.0 is removed by a 2.0005 target.
        let mut beats = vec![
            beat(1.0, 1.0, 0, true),
            beat(2.0, 1.0, 1, false),
            beat(4.0, 1.0, 2, false),
        ];
        assert!(remove_beat_at(&mut beats, 2.0005));
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![1.0, 4.0]);

        // Beyond epsilon from every beat: nothing removed.
        assert!(!remove_beat_at(&mut beats, 2.5));
        assert!(!remove_beat_at(&mut beats, 1.0011), "0.0011 > eps from 1.0");
        assert_eq!(beats.len(), 2);

        // Nearest wins when two beats are both within epsilon.
        let mut beats = vec![beat(1.0, 1.0, 0, false), beat(1.0008, 1.0, 1, false)];
        assert!(remove_beat_at(&mut beats, 1.0003));
        assert_eq!(beats.len(), 1);
        assert_eq!(beats[0].time, 1.0008, "1.0 was nearer (0.0003 < 0.0005)");

        // Exact tie (binary-exact distances): earliest in slice order wins.
        let mut beats = vec![
            beat(0.0, 1.0, 0, true),
            beat(1.0 / 1024.0, 1.0, 1, false),
        ];
        assert!(remove_beat_at(&mut beats, 1.0 / 2048.0));
        assert_eq!(beats.len(), 1);
        assert_eq!(beats[0].time, 1.0 / 1024.0, "tie removes the first beat");

        // Invalid targets and empty lists never remove anything.
        let mut beats = vec![beat(1.0, 1.0, 0, false)];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(!remove_beat_at(&mut beats, bad), "{bad}");
        }
        assert_eq!(beats.len(), 1);
        let mut empty: Vec<BeatMarker> = Vec::new();
        assert!(!remove_beat_at(&mut empty, 1.0));

        // Index form: exact positional removal, bounds-checked.
        assert!(remove_beat_at_index(&mut beats, 0));
        assert!(beats.is_empty());
        assert!(!remove_beat_at_index(&mut beats, 0), "empty: out of bounds");
        let mut beats = vec![beat(1.0, 1.0, 0, false)];
        assert!(!remove_beat_at_index(&mut beats, 1), "index == len");
        assert_eq!(beats.len(), 1);
    }

    #[test]
    fn sort_beats_orders_by_time_stably_without_touching_fields() {
        let mut beats = vec![
            beat(2.0, 0.1, 10, false),
            beat(0.0, 0.2, 11, true),
            beat(2.0, 0.9, 12, false),
            beat(1.0, 0.4, 13, false),
        ];
        sort_beats(&mut beats);
        let indices: Vec<i64> = beats.iter().map(|b| b.index).collect();
        assert_eq!(indices, vec![11, 13, 10, 12], "stable for the two beats at 2.0");
        assert_eq!(beats[2].strength, 0.1, "fields travel with their beat");
        assert_eq!(beats[3].strength, 0.9);
    }

    #[test]
    fn beats_are_sorted_valid_non_decreasing_and_agrees_with_sort_beats() {
        // Empty / singleton / ascending (ties allowed) are sorted.
        assert!(beats_are_sorted(&[]));
        assert!(beats_are_sorted(&[beat(1.0, 1.0, 0, false)]));
        assert!(beats_are_sorted(&[
            beat(0.0, 1.0, 0, false),
            beat(0.5, 1.0, 1, false),
            beat(0.5, 1.0, 2, false),
            beat(2.0, 1.0, 3, true),
        ]));
        // `-0.0` sanitizes to `0.0` (valid_time_sec), so either order ties.
        assert!(beats_are_sorted(&[beat(-0.0, 1.0, 0, false), beat(0.0, 1.0, 1, false)]));
        assert!(beats_are_sorted(&[beat(0.0, 1.0, 0, false), beat(-0.0, 1.0, 1, false)]));

        // Shuffled valid times are not sorted; sort_beats output is.
        let mut shuffled = vec![
            beat(2.0, 0.1, 10, false),
            beat(0.0, 0.2, 11, true),
            beat(1.0, 0.4, 13, false),
            beat(2.0, 0.9, 12, false),
        ];
        assert!(!beats_are_sorted(&shuffled), "descents present");
        sort_beats(&mut shuffled);
        assert!(beats_are_sorted(&shuffled), "sort_beats output must pass");
    }

    #[test]
    fn beats_are_sorted_any_invalid_stored_time_is_false() {
        // Non-finite stored times break sortedness even though
        // sort_beats compares them equal and can leave them in place.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(
                !beats_are_sorted(&[beat(bad, 1.0, 0, false)]),
                "single invalid time {bad} is not sorted"
            );
            assert!(
                !beats_are_sorted(&[beat(0.0, 1.0, 0, false), beat(bad, 1.0, 1, false)]),
                "trailing invalid time {bad}"
            );
            assert!(
                !beats_are_sorted(&[beat(bad, 1.0, 0, false), beat(0.0, 1.0, 1, false)]),
                "leading invalid time {bad}"
            );
        }
        // NaN between otherwise ascending valid times still fails.
        assert!(!beats_are_sorted(&[
            beat(0.0, 1.0, 0, false),
            beat(f64::NAN, 1.0, 1, false),
            beat(1.0, 1.0, 2, false),
        ]));
        // Sorting an invalid list does not make it pass: sanitizing is
        // not sort_beats' job (see beats_are_sorted docs).
        let mut with_nan = vec![beat(f64::NAN, 1.0, 0, false), beat(0.0, 1.0, 1, false)];
        sort_beats(&mut with_nan);
        assert!(!beats_are_sorted(&with_nan));
    }

    // -- beat detection (pure-core port of web BeatDetectionEngine) -----
    //
    // The synthetic click track used below: 40 ms rectangular 1 kHz sine
    // bursts (amplitude 0.9) starting at 0.25 s and repeating every
    // `60 / bpm` seconds. 40 ms is chosen deliberately: with the web
    // 2048-sample (~46 ms) window at 44.1 kHz — equivalently the
    // time-scaled window `detect_beats` uses at 8 kHz — a burst that
    // nearly fills the window peaks within one hop of its start (the
    // web onset time is the frame *start*), while the 5–20 ms bursts
    // also simulated during development biased 2 hops early. The
    // assertions keep the brief's tolerance: ±1 bpm, beat times ±1 hop.

    /// `sample_rate` for the detection tests: the app worker's decode
    /// rate (8 kHz mono), and the rate behind the STOP-report.
    const CLICK_TRACK_SAMPLE_RATE: u32 = 8000;

    /// Hop `detect_beats` derives at 8 kHz (512 samples at 44.1 kHz,
    /// time-scaled): round(8000 * 512 / 44100) = 93 samples.
    const CLICK_TRACK_HOP: usize = 93;

    fn click_track(sample_rate: u32, bpm: f64, duration_sec: f64) -> Vec<f32> {
        let total = (sample_rate as f64 * duration_sec).round() as usize;
        let mut samples = vec![0.0_f32; total];
        let burst_len = (f64::from(sample_rate) * 0.040).round() as usize;
        let interval = 60.0 / bpm;
        let mut beat_number = 0_usize;
        loop {
            let time_sec = 0.25 + beat_number as f64 * interval;
            if time_sec >= duration_sec {
                break;
            }
            let start = (time_sec * f64::from(sample_rate)).round() as usize;
            for offset in 0..burst_len {
                if start + offset < total {
                    let phase = 2.0
                        * std::f64::consts::PI
                        * 1000.0
                        * offset as f64
                        / f64::from(sample_rate);
                    samples[start + offset] = 0.9 * phase.sin() as f32;
                }
            }
            beat_number += 1;
        }
        samples
    }

    fn hop_sec(sample_rate: u32, hop: usize) -> f64 {
        hop as f64 / f64::from(sample_rate)
    }

    #[test]
    fn onset_strength_silence_is_zero_envelope_with_web_frame_count() {
        // Web frame count floor((len - window) / hop) with window = 4*hop:
        // floor((8000 - 372) / 93) = 82 (no `+1` frame, unlike a usual
        // STFT framing). Silence stays exactly zero after smoothing.
        let samples = vec![0.0_f32; 8000];
        let envelope = onset_strength(&samples, CLICK_TRACK_SAMPLE_RATE, CLICK_TRACK_HOP);
        assert_eq!(envelope.len(), 82);
        assert!(envelope.iter().all(|&value| value == 0.0));

        // Invalid parameters and too-short audio yield no envelope.
        assert!(onset_strength(&samples, 0, CLICK_TRACK_HOP).is_empty());
        assert!(onset_strength(&samples, CLICK_TRACK_SAMPLE_RATE, 0).is_empty());
        assert!(onset_strength(&[0.5, -0.5], CLICK_TRACK_SAMPLE_RATE, 93).is_empty());
    }

    #[test]
    fn detect_beats_click_track_recovers_bpm_within_1_and_times_within_hop() {
        let sample_rate = CLICK_TRACK_SAMPLE_RATE;
        let samples = click_track(sample_rate, 120.0, 8.0);
        let tolerance_sec = hop_sec(sample_rate, CLICK_TRACK_HOP);

        // The layered pipeline agrees with the top level.
        let envelope = onset_strength(&samples, sample_rate, CLICK_TRACK_HOP);
        assert!(!envelope.is_empty());
        assert!(
            envelope.iter().copied().fold(0.0_f32, f32::max) > 0.25,
            "click bursts must register in the RMS envelope"
        );
        let onsets = detect_onset_times(&samples, sample_rate, CLICK_TRACK_HOP);
        assert!(onsets.len() >= 15, "16 clicks placed, got {onsets:?}");
        for (index, &onset) in onsets.iter().enumerate() {
            let expected = 0.25 + index as f64 * 0.5;
            assert!(
                (onset - expected).abs() <= tolerance_sec,
                "onset {index} at {onset} vs click at {expected}"
            );
        }
        let fps = f64::from(sample_rate) / CLICK_TRACK_HOP as f64;
        let bpm = estimate_tempo_bpm(&envelope, fps).expect("120 bpm clicks estimate");
        assert!((bpm - 120.0).abs() <= 1.0, "bpm {bpm} not within ±1 of 120");

        // Top level: same tempo, and every click has a beat within ±hop.
        let result = detect_beats(&samples, sample_rate).expect("click track detects");
        assert!((result.bpm - 120.0).abs() <= 1.0, "bpm {}", result.bpm);
        assert!(result.confidence > 0.5, "confidence {}", result.confidence);
        assert!((result.duration_sec - 8.0).abs() < 1e-9);
        assert!(result.beats.len() >= 15, "beats: {:?}", result.beats);
        for (index, beat) in result.beats.iter().enumerate() {
            assert_eq!(beat.index, index as i64, "sequential 0-based indices");
            assert!(
                beat.strength == BEAT_ONSET_STRENGTH
                    || beat.strength == BEAT_GRID_STRENGTH,
                "web strengths only: {beat:?}"
            );
        }
        for click in 0..16 {
            let expected = 0.25 + click as f64 * 0.5;
            assert!(
                result
                    .beats
                    .iter()
                    .any(|beat| (beat.time - expected).abs() <= tolerance_sec),
                "no beat within ±hop of click at {expected}"
            );
        }
        assert!(result.beats[0].is_downbeat, "index 0 is always a downbeat");
        assert_eq!(
            result.downbeat_times,
            result
                .beats
                .iter()
                .filter(|beat| beat.is_downbeat)
                .map(|beat| beat.time)
                .collect::<Vec<f64>>()
        );

        // A second tempo (100 bpm = 0.6 s grid) recovers within ±1 bpm too.
        let samples_100 = click_track(sample_rate, 100.0, 10.0);
        let result_100 = detect_beats(&samples_100, sample_rate).expect("100 bpm detects");
        assert!(
            (result_100.bpm - 100.0).abs() <= 1.0,
            "bpm {} not within ±1 of 100",
            result_100.bpm
        );
    }

    #[test]
    fn detect_beats_silence_and_steady_tone_yield_no_beats() {
        // Silence: zero envelope, no onsets, no tempo, no beats. (The web
        // engine would fabricate a 120 bpm grid here — the native gate.)
        let silence = vec![0.0_f32; 4 * CLICK_TRACK_SAMPLE_RATE as usize];
        assert!(detect_onset_times(&silence, CLICK_TRACK_SAMPLE_RATE, CLICK_TRACK_HOP).is_empty());
        let silence_env = onset_strength(&silence, CLICK_TRACK_SAMPLE_RATE, CLICK_TRACK_HOP);
        assert_eq!(estimate_tempo_bpm(&silence_env, 8000.0 / 93.0), None);
        assert!(detect_beats(&silence, CLICK_TRACK_SAMPLE_RATE).is_none());

        // Steady 440 Hz tone: constant RMS -> no local-maximum rise -> no
        // onsets -> no beats (the web peak rules, no special-casing).
        let tone: Vec<f32> = (0..4 * CLICK_TRACK_SAMPLE_RATE as usize)
            .map(|i| {
                (0.5
                    * (2.0 * std::f64::consts::PI * 440.0 * i as f64
                        / f64::from(CLICK_TRACK_SAMPLE_RATE))
                        .sin()) as f32
            })
            .collect();
        assert!(detect_onset_times(&tone, CLICK_TRACK_SAMPLE_RATE, CLICK_TRACK_HOP).is_empty());
        assert!(detect_beats(&tone, CLICK_TRACK_SAMPLE_RATE).is_none());

        // Degenerate inputs never fabricate beats either.
        assert!(detect_beats(&[], CLICK_TRACK_SAMPLE_RATE).is_none());
        assert!(detect_beats(&silence, 0).is_none());
        assert!(detect_beats(&[0.5; 100], CLICK_TRACK_SAMPLE_RATE).is_none());
    }

    #[test]
    fn tempo_gates_reject_too_few_onsets_and_out_of_range_intervals() {
        // Web calculateBpm gates, native None instead of (120, 0):
        // fewer than 4 onsets...
        assert_eq!(tempo_from_onset_times(&[0.0, 0.5, 1.0], 8.0), None);
        // ...4 onsets whose 2 s intervals are all above the 60 bpm
        // ceiling interval (1.0 s): zero valid intervals (< 3)...
        assert_eq!(tempo_from_onset_times(&[0.0, 2.0, 4.0, 6.0], 8.0), None);
        // ...and a non-positive duration.
        assert_eq!(tempo_from_onset_times(&[0.0, 0.5, 1.0, 1.5], 0.0), None);

        // A clean 120 bpm onset train at its true duration scores the
        // web confidence 1 - |expected - actual| / expected = 1.
        let onsets: Vec<f64> = (0..16).map(|i| i as f64 * 0.5).collect();
        let estimate = tempo_from_onset_times(&onsets, 8.0).expect("clean train estimates");
        assert_eq!(estimate.bpm, 120.0);
        assert!((estimate.confidence - 1.0).abs() < 1e-9);

        // estimate_tempo rejects an unusable fps outright.
        assert_eq!(estimate_tempo(&[0.0, 1.0, 0.0], 0.0), None);
        assert_eq!(estimate_tempo(&[0.0, 1.0, 0.0], f64::NAN), None);
        assert_eq!(estimate_tempo_bpm(&[0.0, 1.0, 0.0], -60.0), None);
    }

    #[test]
    fn beats_from_tempo_phase_aligns_snaps_and_applies_web_downbeat_rule() {
        // Phase + snap: first onset 0.25 s at 120 bpm (interval 0.5 s)
        // puts the grid at 0.25, 0.75, 1.25, 1.75; the three onsets snap
        // (strength 1), the last grid point has no onset (strength 0.5).
        let beats = beats_from_tempo(120.0, 2.0, &[0.25, 0.75, 1.25]);
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.25, 0.75, 1.25, 1.75]);
        let strengths: Vec<f64> = beats.iter().map(|b| b.strength).collect();
        assert_eq!(strengths, vec![1.0, 1.0, 1.0, 0.5]);
        let indices: Vec<i64> = beats.iter().map(|b| b.index).collect();
        assert_eq!(indices, vec![0, 1, 2, 3]);

        // Web downbeat rule, both stages: onsets start at 1.1 s, so the
        // phase grid is 0.1, 0.6, 1.1, ...; beats 0-1 are grid-only
        // (strength 0.5) and beat 2 is the first strong beat.
        // detectDownbeats anchors at index 2 -> raw phase {2, 6}; the
        // bridge unions `index % 4 == 0` -> {0, 4}; final flags are
        // therefore indices 0, 2, 4, 6 — every second beat.
        let onsets: Vec<f64> = (0..6).map(|i| 1.1 + i as f64 * 0.5).collect();
        let beats = beats_from_tempo(120.0, 4.0, &onsets);
        assert_eq!(beats.len(), 8);
        let strengths: Vec<f64> = beats.iter().map(|b| b.strength).collect();
        assert_eq!(strengths, vec![0.5, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
        let downbeats: Vec<bool> = beats.iter().map(|b| b.is_downbeat).collect();
        assert_eq!(
            downbeats,
            vec![true, false, true, false, true, false, true, false],
            "raw phase {{2, 6}} union index%4 {{0, 4}}"
        );
        for (position, beat) in beats.iter().enumerate() {
            let expected = 0.1 + position as f64 * 0.5;
            assert!(
                (beat.time - expected).abs() < 1e-9,
                "beat {position} at {} vs grid {expected}",
                beat.time
            );
        }

        // Snap tolerance is strict (web `dist < tolerance`): at 60 bpm
        // the tolerance is 0.3 * 1.0 s; onsets 0.3 s from the grid do
        // not snap... (2.31, not 2.3: f64 |2.3 - 2| = 0.2999... < 0.3
        // would snap — same arithmetic as JS/web; the strict `<`
        // implementation is faithful, only this premise needed care.)
        let beats = beats_from_tempo(60.0, 2.5, &[0.0, 1.3, 2.31]);
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.0, 1.0, 2.0]);
        let strengths: Vec<f64> = beats.iter().map(|b| b.strength).collect();
        assert_eq!(strengths, vec![1.0, 0.5, 0.5]);
        // ...while 0.25 s away they snap onto the onset times.
        let beats = beats_from_tempo(60.0, 2.5, &[0.0, 1.25, 2.25]);
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.0, 1.25, 2.25]);
        assert!(beats.iter().all(|b| b.strength == BEAT_ONSET_STRENGTH));
    }

    #[test]
    fn beats_from_tempo_gates_empty_onsets_and_invalid_inputs() {
        // Native silence gate: no onsets -> no beats (the web
        // generateBeats would still emit a full 0.5-strength grid).
        assert!(beats_from_tempo(120.0, 4.0, &[]).is_empty());
        assert!(beats_from_tempo(120.0, 4.0, &[f64::NAN, -1.0]).is_empty());
        // bpm must be inside the web engine range; duration positive.
        for bad_bpm in [0.0, -120.0, 59.0, 201.0, f64::NAN, f64::INFINITY] {
            assert!(
                beats_from_tempo(bad_bpm, 4.0, &[0.0, 0.5]).is_empty(),
                "bpm {bad_bpm}"
            );
        }
        for bad_duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(
                beats_from_tempo(120.0, bad_duration, &[0.0, 0.5]).is_empty(),
                "duration {bad_duration}"
            );
        }
        // Range endpoints are accepted.
        assert!(!beats_from_tempo(60.0, 2.0, &[0.0]).is_empty());
        assert!(!beats_from_tempo(200.0, 2.0, &[0.0]).is_empty());
        // Unsorted / invalid onsets are sanitized + sorted; the grid
        // still phase-aligns to the earliest valid onset.
        let beats = beats_from_tempo(120.0, 2.0, &[1.25, f64::NAN, 0.25, 0.75, -3.0]);
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.25, 0.75, 1.25, 1.75]);
    }

    #[test]
    fn render_beat_markers_section_smoke_headless_empty_and_sorted() {
        // Headless egui harness (same pattern as
        // `timeline_ops::render_history_panel_smoke_headless_*`):
        // rendering the empty state and an unsorted populated list must
        // not panic; with no pointer input nothing is added or deleted,
        // but the render keeps the populated list sorted by time.
        let mut empty: Vec<BeatMarker> = Vec::new();
        let mut beats = vec![
            beat(2.0, 1.0, 0, false),
            beat(0.5, 0.5, 1, true),
        ];
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_beat_markers_section(ui, &mut empty, 1.0);
                render_beat_markers_section(ui, &mut beats, 1.0);
            });
        });
        assert!(empty.is_empty(), "no clicks in a headless pass");
        assert_eq!(beats.len(), 2, "no clicks in a headless pass");
        let times: Vec<f64> = beats.iter().map(|b| b.time).collect();
        assert_eq!(times, vec![0.5, 2.0], "render sorts beats by time");
    }

    // -----------------------------------------------------------------
    // Beat-sync planner (T2794): config, timing goldens ported from
    // `audio-text-sync-engine.test.ts:13-44` into timeline-domain
    // beats, refusals, empty/cleaning, preview text.
    // -----------------------------------------------------------------

    fn beat_sync_clip(id: &str, start: f64, duration: f64) -> BeatSyncClipInput {
        BeatSyncClipInput::new(id, start, duration, 0.0)
    }

    fn timeline_beats(start: f64, step: f64, count: usize) -> Vec<f64> {
        (0..count).map(|i| start + i as f64 * step).collect()
    }

    fn timing_rows(timings: &[SyncedTiming]) -> Vec<(String, f64, f64)> {
        timings
            .iter()
            .map(|timing| {
                (
                    timing.clip_id.clone(),
                    timing.new_start,
                    timing.new_duration,
                )
            })
            .collect()
    }

    #[test]
    fn beat_sync_config_web_defaults_spellings_and_sanitize() {
        // Web DEFAULT_BEAT_SYNC_CONFIG (audio-text-sync-engine.ts:21-27).
        let config = BeatSyncConfig::default();
        assert_eq!(config.sync_mode, BeatSyncMode::CutToBeats);
        assert_eq!(config.beats_per_clip, 4);
        assert_eq!(config.beat_subdivision, 1);
        assert_eq!(config.offset_sec, 0.0);
        assert!(!config.downbeats_only);
        assert_eq!(config.sanitize(), config, "defaults are already sanitized");

        // Exact web SyncMode spellings, round-tripped; case matters.
        for (mode, spelling) in [
            (BeatSyncMode::CutToBeats, "cut-to-beats"),
            (BeatSyncMode::Smart, "smart"),
            (BeatSyncMode::OnePerBeat, "one-per-beat"),
            (BeatSyncMode::PreserveDuration, "preserve-duration"),
        ] {
            assert_eq!(mode.web_spelling(), spelling);
            assert_eq!(BeatSyncMode::from_web_spelling(spelling), Some(mode));
        }
        assert_eq!(BeatSyncMode::from_web_spelling("CUT-TO-BEATS"), None);
        assert_eq!(BeatSyncMode::from_web_spelling(""), None);
        assert_eq!(BeatSyncMode::ALL.len(), 4);

        // `new` stores verbatim; `sanitize` restricts/clamps.
        let raw = BeatSyncConfig::new(BeatSyncMode::Smart, 3, 3, 2.0, true);
        assert_eq!(raw.offset_sec, 2.0, "new stores verbatim");
        assert_eq!(
            raw.sanitize(),
            BeatSyncConfig {
                sync_mode: BeatSyncMode::Smart,
                beats_per_clip: 4,
                beat_subdivision: 1,
                offset_sec: 0.5,
                downbeats_only: true,
            }
        );
        for valid in [1_u8, 2, 4, 8] {
            let cfg = BeatSyncConfig::new(BeatSyncMode::CutToBeats, valid, 1, 0.0, false);
            assert_eq!(cfg.sanitize().beats_per_clip, valid);
        }
        for valid in [1_u8, 2, 4] {
            let cfg = BeatSyncConfig::new(BeatSyncMode::Smart, 4, valid, 0.0, false);
            assert_eq!(cfg.sanitize().beat_subdivision, valid);
        }
        assert_eq!(
            BeatSyncConfig::new(BeatSyncMode::Smart, 0, 0, -2.0, false)
                .sanitize()
                .offset_sec,
            -0.5
        );
        assert_eq!(
            BeatSyncConfig::new(BeatSyncMode::Smart, 4, 1, f64::NAN, false)
                .sanitize()
                .offset_sec,
            0.0
        );
        assert_eq!(
            BeatSyncConfig::new(BeatSyncMode::Smart, 4, 1, f64::INFINITY, false)
                .sanitize()
                .offset_sec,
            0.0
        );
    }

    #[test]
    fn beat_sync_cut_to_beats_goldens_1_2_4_and_8() {
        // Web test (engine.test.ts:13-18) in timeline domain: the web
        // beats 0.25+0.5i with audioStartTime 5 become 5.25+0.5i here;
        // clips are given unsorted and come back in start order,
        // contiguous 4-beat boundaries.
        let beats = timeline_beats(5.25, 0.5, 20);
        let clips = vec![beat_sync_clip("b", 8.0, 4.0), beat_sync_clip("a", 2.0, 4.0)];
        let timings = calculate_synced_timings(&clips, &beats, &BeatSyncConfig::default())
            .expect("default cut plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 5.25, 2.0),
                ("b".to_string(), 7.25, 2.0),
            ]
        );

        // Stride 2: each clip spans 2 beats (1.0 s at 0.5 s spacing).
        let config = BeatSyncConfig {
            beats_per_clip: 2,
            ..BeatSyncConfig::default()
        };
        let beats = timeline_beats(0.0, 0.5, 10);
        let clips = vec![beat_sync_clip("a", 0.0, 4.0), beat_sync_clip("b", 3.0, 4.0)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("stride 2 plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 0.0, 1.0),
                ("b".to_string(), 1.0, 1.0),
            ]
        );

        // Stride 1 with offset (+0.25 s): the offset shifts every
        // boundary once (starts 3.5 / 4.0) and cancelling in durations
        // leaves the raw beat spans (0.5 s) — web test :27-35 shape
        // with an exact-binary offset instead of 100 ms.
        let config = BeatSyncConfig {
            beats_per_clip: 1,
            offset_sec: 0.25,
            ..BeatSyncConfig::default()
        };
        let beats = vec![3.25, 3.75, 4.25, 4.75];
        let clips = vec![beat_sync_clip("a", 0.0, 4.0), beat_sync_clip("b", 5.0, 4.0)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("stride 1 plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 3.5, 0.5),
                ("b".to_string(), 4.0, 0.5),
            ]
        );

        // Stride 8: one clip spans 8 beats (4.0 s).
        let config = BeatSyncConfig {
            beats_per_clip: 8,
            ..BeatSyncConfig::default()
        };
        let beats = timeline_beats(0.0, 0.5, 9);
        let clips = vec![beat_sync_clip("a", 0.0, 9.0)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("stride 8 plan");
        assert_eq!(timing_rows(&timings), vec![("a".to_string(), 0.0, 4.0)]);

        // Cut mode ignores subdivision/downbeats-only (web
        // calculateBeatCuts never calls getSubdividedBeats): with both
        // set the raw stride-1 boundaries still apply.
        let config = BeatSyncConfig {
            beats_per_clip: 1,
            beat_subdivision: 4,
            downbeats_only: true,
            ..BeatSyncConfig::default()
        };
        let beats = vec![3.25, 3.75, 4.25];
        let clips = vec![beat_sync_clip("a", 0.0, 4.0), beat_sync_clip("b", 5.0, 4.0)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("raw cut plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 3.25, 0.5),
                ("b".to_string(), 3.75, 0.5),
            ]
        );
    }

    #[test]
    fn beat_sync_cut_to_beats_too_short_and_not_enough_beats_are_errors() {
        // Web test (engine.test.ts:23-26): whole-plan errors, no
        // partial timings (the Err carries no timings by construction).
        let beats = timeline_beats(0.25, 0.5, 20);
        let short = vec![beat_sync_clip("a", 0.0, 1.0)];
        let err = calculate_synced_timings(&short, &beats, &BeatSyncConfig::default())
            .expect_err("1 s clip cannot hold a 4-beat (2 s) span");
        assert!(err.contains("too short"), "{err}");

        let many: Vec<BeatSyncClipInput> = (0..5)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 4.0))
            .collect();
        let err = calculate_synced_timings(&many, &beats, &BeatSyncConfig::default())
            .expect_err("5 clips x 4 beats needs 21 boundaries, beats has 20");
        assert!(err.contains("Not enough beats"), "{err}");
    }

    #[test]
    fn beat_sync_cut_negative_offset_drops_beats_before_zero() {
        // Web test (engine.test.ts:36-41): offset -500 ms against a
        // first beat at 0.25 s drops that beat (0.25 - 0.5 < 0), so the
        // first clip starts at 0.75 - 0.5 = 0.25 s.
        let beats = timeline_beats(0.25, 0.5, 20);
        let config = BeatSyncConfig {
            offset_sec: -0.5,
            ..BeatSyncConfig::default()
        };
        let clips = vec![beat_sync_clip("a", 0.0, 4.0)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("negative offset");
        assert_eq!(timing_rows(&timings), vec![("a".to_string(), 0.25, 2.0)]);
    }

    #[test]
    fn beat_sync_non_cut_modes_preserve_one_per_beat_and_smart() {
        let beats = vec![1.0, 2.0, 3.0];

        // Preserve-duration: start moves to the beat, duration kept;
        // clips processed in start order (b before a here).
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            ..BeatSyncConfig::default()
        };
        let clips = vec![beat_sync_clip("a", 9.0, 3.0), beat_sync_clip("b", 0.0, 1.5)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("preserve plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("b".to_string(), 1.0, 1.5),
                ("a".to_string(), 2.0, 3.0),
            ]
        );

        // Preserve + negative offset: boundaries shift, durations do not.
        let config = BeatSyncConfig {
            offset_sec: -0.25,
            ..config
        };
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("preserve offset");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("b".to_string(), 0.75, 1.5),
                ("a".to_string(), 1.75, 3.0),
            ]
        );

        // One-per-beat: duration = span to the next boundary; the clip
        // landing on the last boundary gets the web 0.1 s floor
        // (Math.max(0.1, 0), engine :121).
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::OnePerBeat,
            ..BeatSyncConfig::default()
        };
        let beats = vec![0.0, 0.5, 1.5, 2.0];
        let clips: Vec<BeatSyncClipInput> =
            ["a", "b", "c", "d"].iter().map(|&id| beat_sync_clip(id, 0.0, 9.0)).collect();
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("one-per-beat");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 0.0, 0.5),
                ("b".to_string(), 0.5, 1.0),
                ("c".to_string(), 1.5, 0.5),
                ("d".to_string(), 2.0, 0.1),
            ]
        );

        // Smart: avg interval 0.5 s; a 1.0 s clip spans round(1/0.5)=2
        // beats, the next clip starts at the shared end boundary and
        // its 0.4 s duration rounds to 1 beat (:127-143).
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::Smart,
            ..BeatSyncConfig::default()
        };
        let beats = timeline_beats(0.0, 0.5, 5);
        let clips = vec![beat_sync_clip("a", 0.0, 1.0), beat_sync_clip("b", 5.0, 0.4)];
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("smart plan");
        assert_eq!(
            timing_rows(&timings),
            vec![
                ("a".to_string(), 0.0, 1.0),
                ("b".to_string(), 1.0, 0.5),
            ]
        );
    }

    #[test]
    fn beat_sync_subdivision_and_downbeats_only_goldens() {
        // Subdivision 2 divides each beat interval in half
        // (getSubdividedBeats :200-211): [0,2,4] -> [0,1,2,3,4].
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            beat_subdivision: 2,
            ..BeatSyncConfig::default()
        };
        let clips: Vec<BeatSyncClipInput> = (0..4)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 1.0))
            .collect();
        let timings =
            calculate_synced_timings(&clips, &[0.0, 2.0, 4.0], &config).expect("subdivision 2");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.0, 1.0, 2.0, 3.0]);

        // Subdivision 4 over one interval: [0,2] -> [0,.5,1,1.5,2].
        let config = BeatSyncConfig {
            beat_subdivision: 4,
            ..config
        };
        let clips: Vec<BeatSyncClipInput> = (0..3)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 1.0))
            .collect();
        let timings =
            calculate_synced_timings(&clips, &[0.0, 2.0], &config).expect("subdivision 4");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.0, 0.5, 1.0]);

        // Downbeats-only keeps index%4==0 of the given slice (:192-194):
        // 0,0.5,...,4.0 -> [0, 2, 4].
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            downbeats_only: true,
            beat_subdivision: 1,
            ..BeatSyncConfig::default()
        };
        let beats = timeline_beats(0.0, 0.5, 9);
        let clips: Vec<BeatSyncClipInput> = (0..3)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 1.0))
            .collect();
        let timings = calculate_synced_timings(&clips, &beats, &config).expect("downbeats only");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.0, 2.0, 4.0]);

        // Filter runs BEFORE subdivision (web order): downbeats
        // [0,2,4] subdivided by 2 -> [0,1,2,3,4].
        let config = BeatSyncConfig {
            beat_subdivision: 2,
            ..config
        };
        let clips: Vec<BeatSyncClipInput> = (0..4)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 1.0))
            .collect();
        let timings =
            calculate_synced_timings(&clips, &beats, &config).expect("downbeats + subdivision");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.0, 1.0, 2.0, 3.0]);

        // Negative offset in a non-cut mode drops boundaries shifted
        // before 0 (documented deviation from the web non-cut path):
        // [0.25,0.75,1.25] - 0.5 -> boundaries [0.25, 0.75].
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            offset_sec: -0.5,
            beat_subdivision: 1,
            downbeats_only: false,
            ..BeatSyncConfig::default()
        };
        let clips = vec![beat_sync_clip("a", 0.0, 1.0), beat_sync_clip("b", 1.0, 1.0)];
        let timings =
            calculate_synced_timings(&clips, &[0.25, 0.75, 1.25], &config).expect("offset drop");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.25, 0.75]);
    }

    #[test]
    fn beat_sync_refusals_name_each_rejected_clip_class() {
        let beats = timeline_beats(0.0, 0.5, 10);
        // Preserve-duration mode pins the all-modes refusal (the web
        // bridge checks these classes in cut-to-beats only).
        let config = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            ..BeatSyncConfig::default()
        };

        let mut speed = beat_sync_clip("speedy", 0.0, 4.0);
        speed.speed = 2.0;
        let mut reversed = beat_sync_clip("backwards", 0.0, 4.0);
        reversed.reversed = true;
        let mut frozen = beat_sync_clip("still", 0.0, 4.0);
        frozen.frozen = true;
        let mut grouped = beat_sync_clip("grouped", 0.0, 4.0);
        grouped.grouped = true;
        let mut transition = beat_sync_clip("fancy", 0.0, 4.0);
        transition.has_transition = true;

        for (clip, needle) in [
            (speed, "speed"),
            (reversed, "reversed"),
            (frozen, "freeze"),
            (grouped, "grouped"),
            (transition, "transition"),
        ] {
            let id = clip.id.clone();
            let err = calculate_synced_timings(&[clip], &beats, &config)
                .expect_err("refused clip class must error whole-plan");
            assert!(err.contains(needle), "{needle}: {err}");
            assert!(err.contains(&id), "error names the clip: {err}");
        }

        // NaN speed is `!= 1.0`, so it refuses as speed-retimed.
        let mut nan_speed = beat_sync_clip("nan", 0.0, 4.0);
        nan_speed.speed = f64::NAN;
        let err = calculate_synced_timings(&[nan_speed], &beats, &config).expect_err("NaN speed");
        assert!(err.contains("speed"), "{err}");

        // The refusal also fires in cut-to-beats mode.
        let mut fast = beat_sync_clip("fast", 0.0, 4.0);
        fast.speed = 0.5;
        let err = calculate_synced_timings(&[fast], &beats, &BeatSyncConfig::default())
            .expect_err("speed refused in cut mode too");
        assert!(err.contains("speed"), "{err}");

        // A clean clip at exactly speed 1.0 plans fine (sanity).
        let clean = vec![beat_sync_clip("ok", 0.0, 4.0)];
        assert!(calculate_synced_timings(&clean, &beats, &config).is_ok());
    }

    #[test]
    fn beat_sync_empty_and_cleaned_beats_and_invalid_geometry() {
        let clips = vec![beat_sync_clip("a", 0.0, 4.0)];
        // Empty beats -> Ok([]) in every mode (web :73-75, test :42-44);
        // empty clips -> Ok([]) even with beats present.
        for config in [
            BeatSyncConfig::default(),
            BeatSyncConfig {
                sync_mode: BeatSyncMode::PreserveDuration,
                ..BeatSyncConfig::default()
            },
        ] {
            assert_eq!(
                calculate_synced_timings(&clips, &[], &config).expect("empty beats"),
                Vec::<SyncedTiming>::new()
            );
            assert_eq!(
                calculate_synced_timings(&[], &timeline_beats(0.0, 0.5, 4), &config)
                    .expect("empty clips"),
                Vec::<SyncedTiming>::new()
            );
        }

        // A single beat (or downbeats-only leaving one) is < 2
        // subdivided boundaries -> Ok([]) in non-cut modes (:86-88).
        let preserve = BeatSyncConfig {
            sync_mode: BeatSyncMode::PreserveDuration,
            ..BeatSyncConfig::default()
        };
        assert!(
            calculate_synced_timings(&clips, &[1.0], &preserve)
                .expect("single beat")
                .is_empty()
        );
        let downbeats = BeatSyncConfig {
            downbeats_only: true,
            ..preserve
        };
        assert!(
            calculate_synced_timings(&clips, &timeline_beats(0.0, 0.5, 4), &downbeats)
                .expect("one downbeat")
                .is_empty()
        );

        // Unsorted / duplicate / invalid beats are cleaned (sorted,
        // deduped) before indexing (audit R7; web cut path :159-161).
        let clips: Vec<BeatSyncClipInput> = (0..3)
            .map(|i| beat_sync_clip(&i.to_string(), i as f64, 1.0))
            .collect();
        let timings = calculate_synced_timings(
            &clips,
            &[1.0, 0.5, 0.5, f64::NAN, -1.0, 0.0],
            &preserve,
        )
        .expect("cleaned beats");
        let starts: Vec<f64> = timings.iter().map(|t| t.new_start).collect();
        assert_eq!(starts, vec![0.0, 0.5, 1.0]);

        // Invalid geometry is a named whole-plan error.
        for mut clip in [
            beat_sync_clip("bad-start", f64::NAN, 4.0),
            beat_sync_clip("bad-duration", 0.0, f64::NAN),
            beat_sync_clip("bad-in", 0.0, 4.0),
        ] {
            if clip.id == "bad-in" {
                clip.in_point = -1.0;
            }
            let err = calculate_synced_timings(&[clip], &timeline_beats(0.0, 0.5, 10), &preserve)
                .expect_err("invalid geometry must error");
            assert!(err.contains("invalid"), "{err}");
        }
    }

    #[test]
    fn beat_sync_preview_formatter_web_parity() {
        assert_eq!(format_beat_sync_preview(&[]), "");

        let timings: Vec<SyncedTiming> = (0..7)
            .map(|i| SyncedTiming {
                clip_id: format!("c{i}"),
                new_start: i as f64,
                new_duration: 1.5,
            })
            .collect();
        // First 5 as `Clip {n}: {start:.2}s – {end:.2}s` (en dash),
        // then the web's `...and {remaining} more` line.
        assert_eq!(
            format_beat_sync_preview(&timings),
            "Clip 1: 0.00s – 1.50s\n\
             Clip 2: 1.00s – 2.50s\n\
             Clip 3: 2.00s – 3.50s\n\
             Clip 4: 3.00s – 4.50s\n\
             Clip 5: 4.00s – 5.50s\n\
             ...and 2 more"
        );
        // Exactly 5 -> no "more" line; fewer -> just those lines.
        assert!(!format_beat_sync_preview(&timings[..5]).contains("more"));
        assert_eq!(
            format_beat_sync_preview(&timings[..2]),
            "Clip 1: 0.00s – 1.50s\nClip 2: 1.00s – 2.50s"
        );
    }

    // -----------------------------------------------------------------
    // Clip markers (T3060 S1): mapping/resolve goldens ported from
    // `clip-markers.test.ts:35-119`, plus covering-clip table and
    // new-marker defaults. Base clip mirrors the web test fixture
    // (`clip-markers.test.ts:19-33`): start 10, duration 5, in 20, out 25.
    // -----------------------------------------------------------------

    fn cm_clip(id: &str) -> model::Clip {
        model::Clip {
            id: id.to_string(),
            media_id: "m".to_string(),
            track_id: "t".to_string(),
            start_time: 10.0,
            duration: 5.0,
            in_point: 20.0,
            out_point: 25.0,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: model::Transform::default(),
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
            label: None,
            markers: None,
            metadata: None,
            group_id: None,
            extra: Map::new(),
        }
    }

    fn cm_marker(id: &str, time: f64, duration: Option<f64>) -> model::Marker {
        model::Marker {
            id: id.to_string(),
            time,
            label: id.to_string(),
            color: "#f00".to_string(),
            duration,
            comment: None,
            kind: None,
            author: None,
            status: None,
            replies: None,
            created_at: None,
            extra: Map::new(),
        }
    }

    fn cm_track(
        id: &str,
        track_type: model::TrackType,
        clips: Vec<model::Clip>,
    ) -> model::Track {
        model::Track {
            id: id.to_string(),
            track_type,
            mode: None,
            role: None,
            name: id.to_string(),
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
            extra: Map::new(),
        }
    }

    fn cm_selected(ids: &[&str]) -> std::collections::HashSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn assert_cm_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn assert_cm_close_msg(actual: f64, expected: f64, msg: &str) {
        assert!(
            (actual - expected).abs() <= 1e-9,
            "{msg}: expected {expected}, got {actual}"
        );
    }

    #[test]
    fn clip_marker_mapping_goldens_forward_speed_reverse() {
        // Web `clip-markers.test.ts:36-64` + `speedOf`/`isReversed` (:24-29).
        let c = cm_clip("c");
        assert_eq!(clip_marker_speed_of(&c), 1.0, "absent speed is 1");
        assert!(!clip_marker_is_reversed(&c));
        assert_cm_close(source_to_timeline_time(&c, 22.0), 12.0);
        assert_cm_close(timeline_to_source_time(&c, 12.0), 22.0);

        // 2x: 4 source seconds take 2 timeline seconds.
        let mut fast = cm_clip("c");
        fast.speed = Some(2.0);
        fast.duration = 2.5;
        assert_eq!(clip_marker_speed_of(&fast), 2.0);
        assert_cm_close(source_to_timeline_time(&fast, 24.0), 10.0 + 4.0 / 2.0);
        assert_cm_close(timeline_to_source_time(&fast, 12.0), 24.0);

        // 0.5x slow motion stretches.
        let mut slow = cm_clip("c");
        slow.speed = Some(0.5);
        slow.duration = 10.0;
        assert_cm_close(source_to_timeline_time(&slow, 21.0), 10.0 + 1.0 / 0.5);
        assert_cm_close(timeline_to_source_time(&slow, 12.0), 21.0);

        // `speedOf` fallbacks: 0 and NaN effective speeds become 1.
        let mut zero = cm_clip("c");
        zero.speed = Some(0.0);
        assert_eq!(clip_marker_speed_of(&zero), 1.0);
        assert!(!clip_marker_is_reversed(&zero), "-0/0 speed does not reverse");
        let mut nan_speed = cm_clip("c");
        nan_speed.speed = Some(f64::NAN);
        assert_eq!(clip_marker_speed_of(&nan_speed), 1.0);
        assert!(!clip_marker_is_reversed(&nan_speed));

        // Reverse plays the out point first.
        let mut rev = cm_clip("c");
        rev.reversed = Some(true);
        assert!(clip_marker_is_reversed(&rev));
        assert_cm_close(source_to_timeline_time(&rev, 25.0), 10.0);
        assert_cm_close(source_to_timeline_time(&rev, 20.0), 15.0);
        assert_cm_close(source_to_timeline_time(&rev, 23.0), 12.0);
        assert_cm_close(timeline_to_source_time(&rev, 12.0), 23.0);

        // Reverse and speed together.
        rev.speed = Some(2.0);
        rev.duration = 2.5;
        assert_cm_close(source_to_timeline_time(&rev, 23.0), 10.0 + 2.0 / 2.0);
        assert_cm_close(timeline_to_source_time(&rev, 11.0), 23.0);

        // A negative speed alone reverses (even with `reversed: false`)
        // and contributes its absolute value as the speed.
        let mut neg_speed = cm_clip("c");
        neg_speed.speed = Some(-2.0);
        neg_speed.reversed = Some(false);
        neg_speed.duration = 2.5;
        assert_eq!(clip_marker_speed_of(&neg_speed), 2.0);
        assert!(clip_marker_is_reversed(&neg_speed));
        assert_cm_close(source_to_timeline_time(&neg_speed, 23.0), 11.0);

        // Round-trip spot checks across the clip span (web :66-74).
        for clip in [cm_clip("c"), rev] {
            for fraction in [0.0, 0.3, 0.5, 0.9] {
                let time = clip.start_time + clip.duration * fraction;
                let source = timeline_to_source_time(&clip, time);
                assert_cm_close(source_to_timeline_time(&clip, source), time);
            }
        }
    }

    #[test]
    fn clip_marker_source_time_for_timeline_marker_endpoints() {
        // Web :77-81 + test :114-118; both timeline ends inclusive (±EPS).
        let c = cm_clip("c");
        assert!(source_time_in_clip(&c, 20.0), "in point inclusive");
        assert!(source_time_in_clip(&c, 25.0), "out point inclusive");
        assert!(source_time_in_clip(&c, 20.0 - 5e-7), "within EPS below in");
        assert!(source_time_in_clip(&c, 25.0 + 5e-7), "within EPS above out");
        assert!(!source_time_in_clip(&c, 19.0));
        assert!(!source_time_in_clip(&c, 26.0));

        assert_eq!(source_time_for_timeline_marker(&c, 10.0), Some(20.0), "start -> in");
        assert_eq!(source_time_for_timeline_marker(&c, 15.0), Some(25.0), "end -> out");
        assert_eq!(source_time_for_timeline_marker(&c, 10.0 - 5e-7), Some(20.0));
        assert_eq!(source_time_for_timeline_marker(&c, 15.0 + 5e-7), Some(25.0));
        assert_eq!(source_time_for_timeline_marker(&c, 10.0 - 2e-6), None);
        assert_eq!(source_time_for_timeline_marker(&c, 15.0 + 2e-6), None);
        assert_eq!(source_time_for_timeline_marker(&c, 50.0), None, "off-clip null");
        assert_eq!(
            source_time_for_timeline_marker(&c, f64::NAN),
            None,
            "documented NaN guard (web returns NaN)"
        );

        let mut fast = cm_clip("c");
        fast.speed = Some(2.0);
        fast.duration = 2.5;
        assert_eq!(source_time_for_timeline_marker(&fast, 11.0), Some(22.0));

        let mut rev = cm_clip("c");
        rev.reversed = Some(true);
        assert_eq!(source_time_for_timeline_marker(&rev, 10.0), Some(25.0));
        assert_eq!(source_time_for_timeline_marker(&rev, 15.0), Some(20.0));
    }

    #[test]
    fn clip_marker_resolve_hides_outside_merges_master_and_sorts() {
        // Web test :78-86: outside-range masters hidden, sorted by timeline.
        let mut c = cm_clip("c");
        c.markers = Some(vec![cm_marker("own", 24.0, None)]);
        let media = vec![
            cm_marker("m-in", 21.0, None),
            cm_marker("m-before", 5.0, None),
            cm_marker("m-after", 40.0, None),
        ];
        let out = resolve_clip_markers(&c, Some(&media));
        assert_eq!(out.len(), 2, "only the in-range markers survive");
        assert_eq!(
            (out[0].marker.id.as_str(), out[0].scope),
            ("m-in", ClipMarkerScope::Master)
        );
        assert_eq!(
            (out[1].marker.id.as_str(), out[1].scope),
            ("own", ClipMarkerScope::Clip)
        );
        assert_eq!(out[0].timeline_time, 11.0);
        assert_eq!(out[1].timeline_time, 14.0);
        assert_eq!(out[0].timeline_duration, 0.0, "point marker");
        assert_eq!(out[0].source_time, 21.0);
        assert_eq!(out[1].source_time, 24.0);
        assert_eq!(out[0].marker, media[0], "stored marker cloned verbatim");
        assert!(out[0].scope.is_master());
        assert_eq!(out[0].scope.web_spelling(), "master");
        assert_eq!(out[1].scope.web_spelling(), "clip");

        // Clip-only resolution (no media item resolved).
        let clip_only = resolve_clip_markers(&c, None);
        assert_eq!(clip_only.len(), 1);
        assert_eq!(clip_only[0].marker.id, "own");

        // No markers anywhere (absent list, empty list, empty media).
        let bare = cm_clip("c");
        assert!(resolve_clip_markers(&bare, None).is_empty());
        assert!(resolve_clip_markers(&bare, Some(&[])).is_empty());
        let mut empty_list = cm_clip("c");
        empty_list.markers = Some(Vec::new());
        let media_only = resolve_clip_markers(&empty_list, Some(&media));
        assert_eq!(media_only.len(), 1, "empty clip list still resolves masters");
        assert_eq!(media_only[0].marker.id, "m-in");
    }

    #[test]
    fn clip_marker_resolve_range_clipping_speed_reverse_and_endpoints() {
        // Web test :88-94: range clipped to [in, out], length scaled by speed.
        let mut fast = cm_clip("c");
        fast.speed = Some(2.0);
        fast.duration = 2.5;
        let media = vec![cm_marker("r", 18.0, Some(6.0))];
        let out = resolve_clip_markers(&fast, Some(&media));
        assert_eq!(out.len(), 1);
        assert_cm_close(out[0].timeline_time, 10.0);
        assert_cm_close_msg(out[0].timeline_duration, 2.0, "visible 20..24 at 2x");
        assert_cm_close_msg(out[0].source_time, 20.0, "clipped visible start");
        assert_eq!(out[0].marker.time, 18.0, "clone keeps unclipped time");
        assert_eq!(out[0].marker.duration, Some(6.0), "clone keeps unclipped duration");

        // Web test :96-101: reversed range sits at its earliest timeline time.
        let mut rev = cm_clip("c");
        rev.reversed = Some(true);
        let media = vec![cm_marker("r", 21.0, Some(2.0))];
        let out = resolve_clip_markers(&rev, Some(&media));
        assert_eq!(out.len(), 1);
        assert_cm_close(out[0].timeline_time, 12.0);
        assert_cm_close(out[0].timeline_duration, 2.0);
        assert_cm_close_msg(
            out[0].source_time,
            23.0,
            "reversed anchor is the clipped source end",
        );

        // Range running past the out point clips at the tail (forward).
        let mut tail_clip = cm_clip("c");
        tail_clip.markers = Some(vec![cm_marker("tail", 24.0, Some(6.0))]);
        let out = resolve_clip_markers(&tail_clip, None);
        assert_eq!(out.len(), 1);
        assert_cm_close(out[0].timeline_time, 14.0);
        assert_cm_close_msg(out[0].timeline_duration, 1.0, "visible 24..25 at 1x");

        // Source endpoints are inclusive per web (:64): markers exactly
        // at in/out resolve to the timeline start/end, and markers
        // within EPS outside them still resolve. Per web (:65-68) only
        // the start is clamped up to `in` and the end down to `out`, so
        // a point marker just before `in` keeps timeline_time
        // 10 - 5e-7 (its unclamped end) — strictly before `at-in`, not
        // a tie — while one just after `out` lands on exactly 15.0 (its
        // clamped end), tying `at-out`. Web sorts by timelineTime only
        // (:73; JS sort is stable, Rust `sort_by` likewise, no secondary
        // key): the 15.0 tie keeps input order, the 9.9999995 sorts
        // first on value alone.
        let mut edges = cm_clip("c");
        edges.markers = Some(vec![
            cm_marker("at-in", 20.0, None),
            cm_marker("at-out", 25.0, None),
            cm_marker("eps-before-in", 20.0 - 5e-7, None),
            cm_marker("eps-after-out", 25.0 + 5e-7, None),
            cm_marker("just-before-in", 20.0 - 2e-6, None),
            cm_marker("just-after-out", 25.0 + 2e-6, None),
        ]);
        let out = resolve_clip_markers(&edges, None);
        let ids: Vec<&str> = out.iter().map(|r| r.marker.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["eps-before-in", "at-in", "at-out", "eps-after-out"]
        );
        assert_cm_close_msg(
            out[0].timeline_time,
            10.0 - 5e-7,
            "EPS-before-in: unclamped end wins min(a, b) (web :65-68)",
        );
        assert_cm_close(out[0].source_time, 20.0);
        assert_cm_close(out[1].timeline_time, 10.0);
        assert_cm_close(out[1].source_time, 20.0);
        assert_cm_close_msg(out[2].timeline_time, 15.0, "out point maps to timeline end");
        assert_cm_close_msg(
            out[3].timeline_time,
            15.0,
            "EPS-after-out: clamped end ties at-out",
        );
        assert_cm_close(out[3].source_time, 25.0 + 5e-7);
    }

    #[test]
    fn clip_marker_resolve_skips_degenerate_range_and_nonfinite_markers() {
        // Documented deviation: `!(out > in)` (point/inverted/non-finite
        // source range) resolves to nothing, even for an in-range marker.
        for (in_point, out_point) in [
            (25.0, 25.0),
            (25.0, 20.0),
            (f64::NAN, 25.0),
            (20.0, f64::NAN),
            (20.0, f64::NEG_INFINITY),
        ] {
            let mut c = cm_clip("c");
            c.in_point = in_point;
            c.out_point = out_point;
            c.markers = Some(vec![cm_marker("m", 22.0, None)]);
            assert!(
                resolve_clip_markers(&c, None).is_empty(),
                "degenerate source range in={in_point} out={out_point} must skip"
            );
        }

        // Documented deviation: non-finite marker time / source end skipped.
        let mut c = cm_clip("c");
        c.markers = Some(vec![
            cm_marker("nan", f64::NAN, None),
            cm_marker("inf-end", 22.0, Some(f64::INFINITY)),
            cm_marker("ok", 22.0, None),
        ]);
        let out = resolve_clip_markers(&c, None);
        assert_eq!(out.len(), 1, "only the finite marker resolves");
        assert_eq!(out[0].marker.id, "ok");
        assert_cm_close(out[0].timeline_time, 12.0);
    }

    #[test]
    fn clip_marker_flatten_shows_master_on_every_instance() {
        // Web test :103-112, adapted to the tracks signature (audit §3.2).
        let media = vec![cm_marker("shared", 22.0, None)];
        let mut a = cm_clip("a");
        a.start_time = 0.0;
        a.markers = Some(vec![cm_marker("own-a", 24.0, None)]);
        let mut b = cm_clip("b");
        b.start_time = 100.0;
        b.speed = Some(2.0);
        b.duration = 2.5;
        let tracks = vec![
            cm_track("t-a", model::TrackType::Video, vec![a]),
            cm_track("t-b", model::TrackType::Video, vec![b]),
        ];
        let flat = flatten_clip_markers(&tracks, |media_id| {
            if media_id == "m" {
                Some(media.as_slice())
            } else {
                None
            }
        });
        assert_eq!(flat.len(), 3, "master repeats per instance plus a's own");
        assert_eq!(
            (
                flat[0].clip_id.as_str(),
                flat[0].media_id.as_str(),
                flat[0].resolved.timeline_time,
                flat[0].resolved.scope
            ),
            ("a", "m", 2.0, ClipMarkerScope::Master)
        );
        assert_eq!(
            (
                flat[1].clip_id.as_str(),
                flat[1].resolved.timeline_time,
                flat[1].resolved.scope
            ),
            ("a", 4.0, ClipMarkerScope::Clip)
        );
        assert_eq!(
            (
                flat[2].clip_id.as_str(),
                flat[2].resolved.timeline_time,
                flat[2].resolved.scope
            ),
            ("b", 101.0, ClipMarkerScope::Master)
        );
        assert!(flatten_clip_markers(&[], |_| None).is_empty());
    }

    #[test]
    fn clip_for_marker_at_selected_covering_then_topmost_table() {
        // Audit §3.2 table for web `clipForMarker` (:35-49).
        let cover = |id: &str, start: f64, duration: f64| {
            let mut clip = cm_clip(id);
            clip.start_time = start;
            clip.duration = duration;
            clip
        };
        let tracks = vec![
            cm_track(
                "t-video",
                model::TrackType::Video,
                vec![cover("v-top", 0.0, 10.0), cover("v-second", 20.0, 10.0)],
            ),
            cm_track("t-text", model::TrackType::Text, vec![cover("txt", 0.0, 10.0)]),
            cm_track(
                "t-graphics",
                model::TrackType::Graphics,
                vec![cover("gfx", 0.0, 10.0)],
            ),
            cm_track("t-audio", model::TrackType::Audio, vec![cover("aud", 0.0, 10.0)]),
        ];
        fn picked<'a>(
            tracks: &'a [model::Track],
            selected: &[&str],
            playhead: f64,
        ) -> Option<&'a str> {
            clip_for_marker_at(tracks, &cm_selected(selected), playhead)
                .map(|clip| clip.id.as_str())
        }

        // Selected-covering beats a topmost clip on an earlier track.
        assert_eq!(picked(&tracks, &["aud"], 5.0), Some("aud"));
        // Pass 1 has no track-type filter: a selected clip on a text
        // track wins even though pass 2 would skip that track.
        assert_eq!(picked(&tracks, &["txt"], 5.0), Some("txt"));
        assert_eq!(picked(&tracks, &["gfx"], 5.0), Some("gfx"));
        // Selected-but-not-covering falls through to topmost-covering.
        assert_eq!(picked(&tracks, &["v-second"], 5.0), Some("v-top"));
        assert_eq!(picked(&tracks, &["missing"], 5.0), Some("v-top"));
        // No selection: first track (topmost) covering clip wins.
        assert_eq!(picked(&tracks, &[], 5.0), Some("v-top"));
        assert_eq!(picked(&tracks, &[], 25.0), Some("v-second"));
        // Nothing covers.
        assert_eq!(picked(&tracks, &[], 50.0), None);
        assert_eq!(picked(&tracks, &[], f64::NAN), None);
        assert_eq!(picked(&[], &[], 5.0), None, "empty tracks");

        // Pass 2 skips text/graphics tracks entirely.
        let no_visual = vec![
            cm_track("t-text", model::TrackType::Text, vec![cover("txt", 0.0, 10.0)]),
            cm_track(
                "t-graphics",
                model::TrackType::Graphics,
                vec![cover("gfx", 0.0, 10.0)],
            ),
            cm_track("t-audio", model::TrackType::Audio, vec![cover("aud", 0.0, 10.0)]),
        ];
        assert_eq!(picked(&no_visual, &[], 5.0), Some("aud"));
        assert_eq!(picked(&no_visual[..2], &[], 5.0), None);
        assert_eq!(picked(&no_visual[..2], &["gfx"], 5.0), Some("gfx"));

        // Covering endpoints inclusive ±EPS (web :39): exactly at
        // start+duration covers; just past EPS does not.
        let single = vec![cm_track(
            "t-video",
            model::TrackType::Video,
            vec![cover("only", 10.0, 5.0)],
        )];
        assert_eq!(picked(&single, &[], 10.0), Some("only"));
        assert_eq!(picked(&single, &[], 15.0), Some("only"), "end inclusive");
        assert_eq!(picked(&single, &[], 15.0 + 5e-7), Some("only"));
        assert_eq!(picked(&single, &[], 15.0 + 2e-6), None);
        assert_eq!(picked(&single, &[], 10.0 - 5e-7), Some("only"));
        assert_eq!(picked(&single, &[], 10.0 - 2e-6), None);
    }

    #[test]
    fn clip_marker_defaults_label_color_id_and_new_marker() {
        // Web `addClipMarker` defaults (:57-62) + native id mint.
        assert_eq!(next_clip_marker_label(0), "Marker 1");
        assert_eq!(next_clip_marker_label(2), "Marker 3");
        assert_eq!(next_clip_marker_label(2), default_label_for_count(2));

        let mut c = cm_clip("c");
        assert_eq!(next_clip_marker_label_for_clip(&c), "Marker 1", "no list yet");
        c.markers = Some(vec![
            cm_marker("a", 21.0, None),
            cm_marker("b", 22.0, None),
        ]);
        assert_eq!(
            next_clip_marker_label_for_clip(&c),
            "Marker 3",
            "per-clip list length drives the label"
        );

        assert_eq!(DEFAULT_MARKER_COLOR, "#3b82f6");
        let marker = make_clip_marker(22.0, 0);
        assert_eq!(marker.time, 22.0);
        assert_eq!(marker.label, "Marker 1");
        assert_eq!(marker.color, "#3b82f6");
        assert!(marker.id.starts_with("marker-"), "fresh_id shape: {}", marker.id);
        assert!(marker.id.len() > "marker-".len());
        assert_eq!(marker.duration, None, "point marker");
        assert_eq!(marker.comment, None);
        assert_eq!(marker.kind, None);
        assert!(marker.extra.is_empty());

        // Web clamps the source time at 0; Rust `max` maps NaN to 0 too.
        assert_eq!(make_clip_marker(-3.0, 2).time, 0.0);
        assert_eq!(make_clip_marker(-3.0, 2).label, "Marker 3");
        assert_eq!(make_clip_marker(f64::NAN, 0).time, 0.0);

        let for_clip = make_clip_marker_for_clip(&c, 21.5);
        assert_eq!(for_clip.label, "Marker 3");
        assert_eq!(for_clip.time, 21.5);
        assert_eq!(for_clip.color, DEFAULT_MARKER_COLOR);

        // Minted ids are unique per call (the `fresh_id("marker")` style
        // already used for sequence markers in this module).
        assert_ne!(new_clip_marker_id(), new_clip_marker_id());
    }

    // -----------------------------------------------------------------
    // Markers panel Clips scope (T3089; T3054 audit S4 panel-side):
    // scope tab state, flatten-row derivation (master duplicates per
    // instance), panel-local click/rename/delete outcomes, re-seed
    // selection stability, and headless render smokes for both
    // scopes. Typed-model write-back of rename/delete is the app's
    // job (STOP-report T3089) and is not exercised here.
    // -----------------------------------------------------------------

    /// Flattened fixture shared by the panel-scope tests: clip `a`
    /// at timeline 0 with its own marker, clip `b` (same media `m`)
    /// at timeline 100 at 2x, and one master marker on `m` that
    /// resolves on both instances. Rows (timeline-sorted):
    /// `[a/master/shared @2, a/clip/own-a @4, b/master/shared @101]`.
    fn cm_panel_fixture_rows() -> Vec<FlattenedClipMarker> {
        let media = vec![cm_marker("shared", 22.0, None)];
        let mut a = cm_clip("a");
        a.start_time = 0.0;
        a.markers = Some(vec![cm_marker("own-a", 24.0, None)]);
        let mut b = cm_clip("b");
        b.start_time = 100.0;
        b.speed = Some(2.0);
        b.duration = 2.5;
        let tracks = vec![
            cm_track("t-a", model::TrackType::Video, vec![a]),
            cm_track("t-b", model::TrackType::Video, vec![b]),
        ];
        flatten_clip_markers(&tracks, |media_id| {
            if media_id == "m" {
                Some(media.as_slice())
            } else {
                None
            }
        })
    }

    #[test]
    fn markers_panel_scope_tab_state_round_trip_and_spellings() {
        // Default tab is Sequence everywhere a panel state is born.
        let mut state = MarkersPanelState::default();
        assert_eq!(state.scope, MarkersPanelScope::Sequence);
        assert!(state.scope.is_sequence());
        assert!(!state.is_clips_scope());
        assert_eq!(
            MarkersPanelState::from_model(&[model_marker()]).scope,
            MarkersPanelScope::Sequence,
            "from_model opens on Sequence"
        );

        // Tab order, labels and web spellings (round trip; case matters).
        assert_eq!(
            MarkersPanelScope::ALL,
            [MarkersPanelScope::Sequence, MarkersPanelScope::Clips]
        );
        for (scope, label, spelling) in [
            (MarkersPanelScope::Sequence, "Sequence", "sequence"),
            (MarkersPanelScope::Clips, "Clips", "clips"),
        ] {
            assert_eq!(scope.label(), label);
            assert_eq!(scope.web_spelling(), spelling);
            assert_eq!(MarkersPanelScope::from_web_spelling(spelling), Some(scope));
            assert_eq!(scope.is_clips(), scope == MarkersPanelScope::Clips);
        }
        assert_eq!(MarkersPanelScope::from_web_spelling("Sequence"), None);
        assert_eq!(MarkersPanelScope::from_web_spelling(""), None);
        assert_eq!(MarkersPanelScope::from_web_spelling("master"), None);

        // Round trip: switching tabs preserves both selections, both
        // lists and the sequence selection index.
        state.markers = vec![view(1.0, "seq", "#111111")];
        state.selected = Some(0);
        state.set_clip_rows(cm_panel_fixture_rows());
        assert_eq!(state.click_clip_row(0, 60.0), Some(2.0), "click seeds clip selection");
        let clip_key = state.selected_clip_row.clone();
        assert!(clip_key.is_some());

        state.set_scope(MarkersPanelScope::Clips);
        assert!(state.is_clips_scope());
        assert_eq!(state.selected, Some(0), "sequence selection survives the switch");
        assert_eq!(state.markers.len(), 1, "sequence list untouched by Clips scope");
        assert_eq!(state.clip_rows.len(), 3, "clip rows untouched by the switch");
        assert_eq!(state.selected_clip_row, clip_key);

        state.set_scope(MarkersPanelScope::Sequence);
        assert!(state.scope.is_sequence());
        assert_eq!(state.selected, Some(0));
        assert_eq!(
            state.selected_clip_row, clip_key,
            "clip selection survives switching back"
        );

        state.set_scope(MarkersPanelScope::Clips);
        assert_eq!(
            state.selected_clip_marker().map(|row| row.resolved.marker.id.as_str()),
            Some("shared")
        );
    }

    #[test]
    fn clip_scope_derivation_flatten_rows_targets_seeks_and_text() {
        // Scope derivation table: flattened rows incl. the master
        // marker duplicated once per instance, with routing targets.
        let rows = cm_panel_fixture_rows();
        let table: Vec<(&str, ClipMarkerScope, &str, f64, ClipMarkerTarget)> = vec![
            (
                "a",
                ClipMarkerScope::Master,
                "shared",
                2.0,
                ClipMarkerTarget::Media("m".to_string()),
            ),
            (
                "a",
                ClipMarkerScope::Clip,
                "own-a",
                4.0,
                ClipMarkerTarget::Clip("a".to_string()),
            ),
            (
                "b",
                ClipMarkerScope::Master,
                "shared",
                101.0,
                ClipMarkerTarget::Media("m".to_string()),
            ),
        ];
        assert_eq!(rows.len(), table.len(), "master repeats per instance plus a's own");
        for (row, (clip_id, scope, marker_id, timeline_time, target)) in
            rows.iter().zip(table)
        {
            assert_eq!(row.clip_id, clip_id);
            assert_eq!(row.resolved.scope, scope);
            assert_eq!(row.resolved.marker.id, marker_id);
            assert_cm_close(row.resolved.timeline_time, timeline_time);
            assert_eq!(&row.target(), &target, "master -> Media, clip -> Clip");
            assert_eq!(row.target().id(), target.id());
            assert_eq!(row.target().is_media(), scope.is_master());
            assert_eq!(
                row.row_key(),
                ClipMarkerRowKey {
                    clip_id: clip_id.to_string(),
                    scope,
                    marker_id: marker_id.to_string(),
                }
            );
        }
        // The two `shared` rows are distinct rows (per-instance keys).
        assert_ne!(rows[0].row_key(), rows[2].row_key());
        assert_ne!(rows[0].row_key(), rows[1].row_key());

        // Seek targets: resolved timeline time, clamped on request.
        assert_eq!(rows[0].seek_target(), 2.0);
        assert_eq!(rows[0].seek_target_clamped(60.0), 2.0);
        assert_eq!(rows[2].seek_target(), 101.0);
        assert_eq!(rows[2].seek_target_clamped(50.0), 50.0, "clamped to duration");

        // Row text: timecode + label + colour + "{clip_id} · {tag}".
        let master_text = clip_marker_row_text(&rows[0]);
        assert!(master_text.contains("00:02.0"), "{master_text}");
        assert!(master_text.contains("shared"), "{master_text}");
        assert!(master_text.contains("a · Master"), "{master_text}");
        let own_text = clip_marker_row_text(&rows[1]);
        assert!(own_text.contains("own-a"), "{own_text}");
        assert!(own_text.contains("a · Clip"), "{own_text}");
        assert_eq!(rows[0].scope_tag(), "Master");
        assert_eq!(rows[1].scope_tag(), "Clip");

        // Display-scope filtering: seeding clip rows never touches
        // the sequence list/selection, and vice versa.
        let mut state = MarkersPanelState::default();
        state.markers = vec![view(7.0, "seq-only", "#222222")];
        state.selected = Some(0);
        state.set_clip_rows(rows);
        assert_eq!(state.markers.len(), 1, "sequence scope list is separate");
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.clip_rows.len(), 3, "Clips scope lists the flattened rows");
    }

    #[test]
    fn clip_row_click_rename_delete_record_panel_local_outcome() {
        let mut state = MarkersPanelState::default();
        state.set_clip_rows(cm_panel_fixture_rows());

        // Out-of-bounds click mirrors the sequence click: clears.
        assert_eq!(state.click_clip_row(0, 60.0), Some(2.0));
        assert!(state.selected_clip_row.is_some());
        assert_eq!(state.click_clip_row(99, 60.0), None);
        assert_eq!(state.selected_clip_row, None, "OOB click clears clip selection");
        assert!(state.clip_label_draft.is_empty());

        // Click the `b` master row: clamped seek, key selection, draft.
        assert_eq!(state.click_clip_row(2, 50.0), Some(50.0), "101 clamped to 50");
        assert_eq!(
            state.selected_clip_marker().map(|row| row.clip_id.as_str()),
            Some("b")
        );
        assert_eq!(state.clip_label_draft, "shared", "draft seeded from row label");

        // Blank rename rejected: no local change, nothing recorded.
        assert!(!state.rename_selected_clip_row("   "));
        assert_eq!(
            state.selected_clip_marker().map(|row| row.resolved.marker.label.as_str()),
            Some("shared")
        );
        assert_eq!(state.take_pending_clip_outcome(), ClipMarkersPanelOutcome::default());

        // Valid rename: trimmed locally + pending outcome recorded.
        assert!(state.rename_selected_clip_row("  Chorus  "));
        assert_eq!(
            state.selected_clip_marker().map(|row| row.resolved.marker.label.as_str()),
            Some("Chorus")
        );
        assert_eq!(
            state.take_pending_clip_outcome(),
            ClipMarkersPanelOutcome {
                seek_timeline_sec: None,
                rename: Some(ClipMarkerRename {
                    target: ClipMarkerTarget::Media("m".to_string()),
                    marker_id: "shared".to_string(),
                    label: "Chorus".to_string(),
                }),
                delete: None,
            }
        );
        assert_eq!(
            state.take_pending_clip_outcome(),
            ClipMarkersPanelOutcome::default(),
            "drain consumes the pending slots"
        );

        // Delete the selected (master) row: local row gone, pending
        // delete routed to the media item, selection cleared; the
        // other instance's master row is still shown locally.
        let removed = state.delete_selected_clip_row().expect("selected row removed");
        assert_eq!(removed.clip_id, "b");
        assert_eq!(
            state.take_pending_clip_outcome().delete,
            Some(ClipMarkerDelete {
                target: ClipMarkerTarget::Media("m".to_string()),
                marker_id: "shared".to_string(),
            })
        );
        assert_eq!(state.selected_clip_row, None);
        assert!(state.clip_label_draft.is_empty());
        assert_eq!(state.clip_rows.len(), 2);
        assert_eq!(
            state
                .clip_rows
                .iter()
                .filter(|row| row.resolved.marker.id == "shared")
                .count(),
            1,
            "only the deleted instance's row is removed locally"
        );

        // Delete-by-index on a clip-scope row routes to the clip.
        let removed = state.delete_clip_row(1).expect("own-a row removed");
        assert_eq!(removed.resolved.marker.id, "own-a");
        assert_eq!(
            state.pending_clip_delete,
            Some(ClipMarkerDelete {
                target: ClipMarkerTarget::Clip("a".to_string()),
                marker_id: "own-a".to_string(),
            })
        );
        assert!(state.delete_clip_row(99).is_none(), "OOB delete is a no-op");
        assert_eq!(state.clip_rows.len(), 1);

        // Rename-by-index with a blank label records nothing.
        assert!(!state.rename_clip_row(0, " "));
        assert_eq!(state.pending_clip_rename, None);
    }

    #[test]
    fn clip_rows_reseed_preserves_selection_by_key_then_clears() {
        let mut state = MarkersPanelState::default();
        state.set_clip_rows(cm_panel_fixture_rows());
        assert_eq!(state.click_clip_row(2, 200.0), Some(101.0), "b's master row");
        state.clip_label_draft = "half-typed".to_string();

        // A fresh flatten (new vec, same rows) keeps the selection
        // on instance `b` and keeps the in-progress draft.
        state.set_clip_rows(cm_panel_fixture_rows());
        assert_eq!(
            state.selected_clip_marker().map(|row| row.clip_id.as_str()),
            Some("b"),
            "selection followed its key across the re-seed"
        );
        assert_eq!(state.clip_label_draft, "half-typed");

        // A re-seed without that row clears selection and draft.
        let without_b = cm_panel_fixture_rows()[..2].to_vec();
        state.set_clip_rows(without_b);
        assert_eq!(state.selected_clip_row, None);
        assert_eq!(state.selected_clip_marker(), None);
        assert!(state.clip_label_draft.is_empty());
    }

    #[test]
    fn render_smoke_both_scopes_headless() {
        // Headless egui harness (same pattern as
        // `render_beat_markers_section_smoke_headless_empty_and_sorted`):
        // both scopes render without panicking; with no pointer input
        // nothing is clicked/renamed/deleted, the sequence list is
        // still sorted by the render, and the clip rows are unchanged.
        let ctx = egui::Context::default();

        // Sequence scope (default): existing behaviour preserved.
        let mut seq_state = MarkersPanelState {
            markers: vec![view(10.0, "later", "#111111"), view(2.0, "earlier", "#222222")],
            ..MarkersPanelState::default()
        };
        let mut seq_seek: Option<f64> = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seq_seek = render_markers_panel(ui, &mut seq_state, 0.0, 60.0);
            });
        });
        assert_eq!(seq_seek, None, "no clicks in a headless pass");
        assert_eq!(seq_state.scope, MarkersPanelScope::Sequence);
        assert_eq!(
            seq_state.markers.iter().map(|m| m.time_sec).collect::<Vec<_>>(),
            vec![2.0, 10.0],
            "render keeps the sequence list sorted"
        );

        // Clips scope through `render_markers_panel` (stored rows):
        // sequence chrome hidden, seek channel still live (None here).
        let mut clips_state = MarkersPanelState::default();
        clips_state.set_scope(MarkersPanelScope::Clips);
        clips_state.set_clip_rows(cm_panel_fixture_rows());
        let mut clips_seek: Option<f64> = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clips_seek = render_markers_panel(ui, &mut clips_state, 0.0, 60.0);
            });
        });
        assert_eq!(clips_seek, None, "no clicks in a headless pass");
        assert_eq!(clips_state.scope, MarkersPanelScope::Clips);
        assert_eq!(clips_state.clip_rows.len(), 3, "no rows deleted without clicks");
        assert_eq!(clips_state.selected_clip_row, None);
        assert_eq!(clips_state.take_pending_clip_outcome(), ClipMarkersPanelOutcome::default());

        // Clips scope via the slice form + empty rows: default outcome.
        let rows = cm_panel_fixture_rows();
        let mut slice_state = MarkersPanelState::default();
        let mut outcome = ClipMarkersPanelOutcome::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_clip_markers_panel(ui, &mut slice_state, &rows, 60.0);
                outcome = render_clip_markers_panel(ui, &mut slice_state, &[], 60.0);
            });
        });
        assert_eq!(outcome, ClipMarkersPanelOutcome::default());
        assert_eq!(rows.len(), 3, "slice form never mutates the caller's rows");
    }
}
