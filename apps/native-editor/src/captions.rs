//! Captions panel prototype (T536): cue list, selected-cue text editing,
//! add-at-playhead with next-cue clamping, delete, and style-preset state.
//!
//! The view model is [`CaptionCueView`] (start/end seconds, text, optional
//! speaker); [`crate::model::Subtitle`] is the persistence model. Mapping
//! is field-for-field on those four fields (`start_time`/`end_time`/`text`/
//! `speaker`); everything else on `Subtitle` (id, style, words, language,
//! `extra`, ...) is preserved by [`CaptionCueView::apply_to_model`], which
//! overwrites only the four view fields on a clone of an existing subtitle.
//! [`CaptionCueView::to_model`] mints a fresh subtitle with a placeholder
//! empty id — at the persistence boundary prefer `to_model_with_id` or
//! `apply_to_model` so ids/styles are not lost.
//!
//! Style presets ([`CaptionStylePreset`]) are panel state only for now:
//! they are not mapped onto `Subtitle.style`/`animation_style` and drive no
//! preview rendering yet.
//!
//! Wire-up (integrator owns transport): hold a [`CaptionsPanelState`] and
//! call [`render_captions_panel`] each frame; it returns `Some(start_sec)`
//! when a cue row was clicked, for the caller to apply to the playhead:
//!
//! ```ignore
//! egui::SidePanel::right("captions_panel").show(ctx, |ui| {
//!     if let Some(seek_sec) = captions::render_captions_panel(
//!         ui,
//!         &mut self.captions,
//!         self.transport.playhead_sec,
//!     ) {
//!         self.transport.playhead_sec = seek_sec;
//!     }
//! });
//! ```
//!
//! Times are `f64` seconds throughout, matching `model::Subtitle` and
//! `preview::TransportState`. New cues span [`DEFAULT_CUE_DURATION_SEC`]
//! (3s) from the playhead, with the end clamped to the next cue's start so
//! the new cue never overlaps it (see [`clamped_end_sec`]).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use egui::Ui;
use serde::{Deserialize, Serialize};

use crate::model;

/// Duration (seconds) of a cue created at the playhead.
pub const DEFAULT_CUE_DURATION_SEC: f64 = 3.0;

/// Alias matching the naming in `text_clip.rs`.
pub const DEFAULT_DURATION_SEC: f64 = DEFAULT_CUE_DURATION_SEC;

/// Text used for a cue added from the panel when the draft field is blank.
pub const DEFAULT_NEW_CUE_TEXT: &str = "New caption";

/// Same sanitize rule as `preview.rs::sanitize_sec`: non-finite or negative
/// times become `0.0`.
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// View model + model conversion
// ---------------------------------------------------------------------------

/// One caption cue as shown/edited by the panel. Field-for-field mirror of
/// the subset of [`model::Subtitle`] the panel edits; see the module docs
/// for how the remaining model fields survive a round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptionCueView {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub speaker: Option<String>,
}

impl CaptionCueView {
    /// Faithful constructor: fields are stored as given (no sanitizing), so
    /// a view built from a model value converts back unchanged. Use
    /// [`make_caption_at_playhead`] for playhead-based creation, which
    /// sanitizes and clamps.
    pub fn new(
        start_sec: f64,
        end_sec: f64,
        text: impl Into<String>,
        speaker: Option<String>,
    ) -> Self {
        Self {
            start_sec,
            end_sec,
            text: text.into(),
            speaker,
        }
    }

    /// View from a persistence-model subtitle (copies the four panel fields).
    pub fn from_model(subtitle: &model::Subtitle) -> Self {
        Self {
            start_sec: subtitle.start_time,
            end_sec: subtitle.end_time,
            text: subtitle.text.clone(),
            speaker: subtitle.speaker.clone(),
        }
    }

    /// Fresh persistence-model subtitle for this cue with a placeholder
    /// empty `id` and all optional fields empty. Prefer
    /// [`Self::to_model_with_id`] (new cue) or [`Self::apply_to_model`]
    /// (editing an existing cue) at the persistence boundary.
    pub fn to_model(&self) -> model::Subtitle {
        self.to_model_with_id(String::new())
    }

    /// Fresh persistence-model subtitle for this cue under `id`; all
    /// optional fields empty, `extra` empty.
    pub fn to_model_with_id(&self, id: impl Into<String>) -> model::Subtitle {
        model::Subtitle {
            id: id.into(),
            text: self.text.clone(),
            start_time: self.start_sec,
            end_time: self.end_sec,
            style: None,
            words: None,
            animation_style: None,
            speaker: self.speaker.clone(),
            speaker_base: None,
            language: None,
            caption_track_id: None,
            hidden: None,
            cue_settings: None,
            extra: BTreeMap::new(),
        }
    }

    /// Clone `base` with the four panel fields overwritten from this view.
    /// Every other field of `base` (id, style, words, language,
    /// `caption_track_id`, `extra`, ...) is preserved, so
    /// `view.apply_to_model(original) == original` whenever the view came
    /// from `original` via [`Self::from_model`] and was not edited.
    pub fn apply_to_model(&self, base: &model::Subtitle) -> model::Subtitle {
        let mut subtitle = base.clone();
        subtitle.start_time = self.start_sec;
        subtitle.end_time = self.end_sec;
        subtitle.text = self.text.clone();
        subtitle.speaker = self.speaker.clone();
        subtitle
    }

    /// Cue duration in seconds (`end_sec - start_sec`; may be negative for
    /// a hand-built degenerate cue — constructors from the panel keep it
    /// positive).
    pub fn duration_sec(&self) -> f64 {
        self.end_sec - self.start_sec
    }

    /// Playhead position a click on this cue seeks to: its (sanitized)
    /// start time. Pure.
    pub fn seek_target(&self) -> f64 {
        seek_target(self)
    }

    /// `"mm:ss.s – mm:ss.s"` label for the cue's time range, using
    /// `preview::format_timecode`.
    pub fn timecode_range(&self) -> String {
        timecode_range(self)
    }
}

impl From<&model::Subtitle> for CaptionCueView {
    fn from(subtitle: &model::Subtitle) -> Self {
        Self::from_model(subtitle)
    }
}

impl From<model::Subtitle> for CaptionCueView {
    fn from(subtitle: model::Subtitle) -> Self {
        Self::from_model(&subtitle)
    }
}

impl From<&CaptionCueView> for model::Subtitle {
    /// Same placeholder-id semantics as [`CaptionCueView::to_model`].
    fn from(view: &CaptionCueView) -> Self {
        view.to_model()
    }
}

impl From<CaptionCueView> for model::Subtitle {
    /// Same placeholder-id semantics as [`CaptionCueView::to_model`].
    fn from(view: CaptionCueView) -> Self {
        view.to_model()
    }
}

/// Views for a slice of persistence-model subtitles, in slice order. Pure.
pub fn views_from_model(subtitles: &[model::Subtitle]) -> Vec<CaptionCueView> {
    subtitles.iter().map(CaptionCueView::from_model).collect()
}

// ---------------------------------------------------------------------------
// Pure helpers: seek, timecode, add-at-playhead clamping, delete, sorting
// ---------------------------------------------------------------------------

/// Playhead position a click on `cue` seeks to: its (sanitized) start
/// time. Pure.
pub fn seek_target(cue: &CaptionCueView) -> f64 {
    sanitize_sec(cue.start_sec)
}

/// `"mm:ss.s – mm:ss.s"` label for `cue`'s time range. Pure.
pub fn timecode_range(cue: &CaptionCueView) -> String {
    format!(
        "{} – {}",
        crate::preview::format_timecode(cue.start_sec),
        crate::preview::format_timecode(cue.end_sec)
    )
}

/// Smallest cue start strictly after the (sanitized) `playhead_sec` among
/// `existing`, or `None` when no cue starts later. A cue starting exactly
/// at the playhead does not count (clamping to it would produce a
/// zero-length cue). Order-independent. Pure.
pub fn next_cue_start_after(playhead_sec: f64, existing: &[CaptionCueView]) -> Option<f64> {
    let start = sanitize_sec(playhead_sec);
    let mut next: Option<f64> = None;
    for cue in existing {
        let candidate = cue.start_sec;
        if candidate.is_finite() && candidate > start {
            next = Some(match next {
                Some(current) if current <= candidate => current,
                _ => candidate,
            });
        }
    }
    next
}

/// End time for a new cue starting at (sanitized) `start_sec`: `start +
/// DEFAULT_CUE_DURATION_SEC`, clamped down to the next cue's start (see
/// [`next_cue_start_after`]) so the new cue never overlaps the next cue.
/// Touching the next cue's start exactly is not an overlap. Pure.
///
/// Note the clamp only guards the next cue: if the playhead sits inside an
/// existing cue, the new cue still overlaps that cue — callers that care
/// should move the playhead first (prototype scope).
pub fn clamped_end_sec(start_sec: f64, existing: &[CaptionCueView]) -> f64 {
    let start = sanitize_sec(start_sec);
    let desired_end = start + DEFAULT_CUE_DURATION_SEC;
    match next_cue_start_after(start, existing) {
        Some(next_start) => desired_end.min(next_start),
        None => desired_end,
    }
}

/// Pure placement for a new cue at the playhead: sanitized playhead start,
/// [`clamped_end_sec`] end, `speaker: None`. Does not mutate `existing`.
pub fn make_caption_at_playhead(
    playhead_sec: f64,
    text: impl Into<String>,
    existing: &[CaptionCueView],
) -> CaptionCueView {
    let start = sanitize_sec(playhead_sec);
    CaptionCueView {
        start_sec: start,
        end_sec: clamped_end_sec(start, existing),
        text: text.into(),
        speaker: None,
    }
}

/// Sort cues by `start_sec` ascending (stable for equal starts; non-finite
/// starts compare equal and keep their relative order).
pub fn sort_cues(cues: &mut [CaptionCueView]) {
    cues.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(Ordering::Equal)
    });
}

/// Add-at-playhead workflow entry point: create a cue at the playhead via
/// [`make_caption_at_playhead`] (end clamped to the next cue), insert it
/// into `cues` keeping the list sorted by start, and return it.
pub fn add_caption_at_playhead(
    cues: &mut Vec<CaptionCueView>,
    playhead_sec: f64,
    text: impl Into<String>,
) -> CaptionCueView {
    let cue = make_caption_at_playhead(playhead_sec, text, cues);
    cues.push(cue.clone());
    sort_cues(cues);
    cue
}

/// Remove the cue at `index`, returning it; `None` (list unchanged) when
/// `index` is out of bounds. Pure list operation — selection adjustment
/// lives on [`CaptionsPanelState::delete_selected`].
pub fn delete_cue(
    cues: &mut Vec<CaptionCueView>,
    index: usize,
) -> Option<CaptionCueView> {
    if index < cues.len() {
        Some(cues.remove(index))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Style presets (panel state only)
// ---------------------------------------------------------------------------

/// Caption style presets. State only: selecting one records the choice in
/// [`CaptionsPanelState::style_preset`]; nothing maps it onto
/// `model::Subtitle` or the preview renderer yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptionStylePreset {
    #[default]
    Pop,
    Minimal,
    Bold,
}

/// Short alias for [`CaptionStylePreset`].
pub type StylePreset = CaptionStylePreset;

impl CaptionStylePreset {
    /// Every preset, in panel display order.
    pub const ALL: [Self; 3] = [Self::Pop, Self::Minimal, Self::Bold];

    /// Display label.
    pub fn label(self) -> &'static str {
        match self {
            CaptionStylePreset::Pop => "Pop",
            CaptionStylePreset::Minimal => "Minimal",
            CaptionStylePreset::Bold => "Bold",
        }
    }
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the captions panel prototype: the cue list, the selected cue
/// index, the chosen style preset, and the draft text for the
/// add-at-playhead row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CaptionsPanelState {
    pub cues: Vec<CaptionCueView>,
    /// Index into `cues` of the selected cue, if any (always in bounds
    /// after every mutating method on this type).
    pub selected: Option<usize>,
    pub style_preset: CaptionStylePreset,
    /// Draft text for the next added cue; blank falls back to
    /// [`DEFAULT_NEW_CUE_TEXT`]. Cleared after a successful add.
    pub draft_text: String,
}

impl CaptionsPanelState {
    /// Panel state seeded from persistence-model subtitles (converted via
    /// [`views_from_model`] and sorted by start).
    pub fn from_model(subtitles: &[model::Subtitle]) -> Self {
        let mut cues = views_from_model(subtitles);
        sort_cues(&mut cues);
        Self {
            cues,
            selected: None,
            style_preset: CaptionStylePreset::default(),
            draft_text: String::new(),
        }
    }

    /// The selected cue, if the selection is in bounds.
    pub fn selected_cue(&self) -> Option<&CaptionCueView> {
        self.selected.and_then(|idx| self.cues.get(idx))
    }

    /// Select `index` (out-of-bounds clears the selection) and return the
    /// seek target for that cue row. Pure state update — applying the seek
    /// to the transport is the caller's job.
    pub fn click_cue(&mut self, index: usize) -> Option<f64> {
        match self.cues.get(index) {
            Some(cue) => {
                let target = cue.seek_target();
                self.selected = Some(index);
                Some(target)
            }
            None => {
                self.selected = None;
                None
            }
        }
    }

    /// Seek target for the cue at `index` without changing the selection;
    /// `None` when out of bounds.
    pub fn seek_target_for_cue(&self, index: usize) -> Option<f64> {
        self.cues.get(index).map(seek_target)
    }

    /// Replace the selected cue's text (the panel's edit field writes
    /// straight into the cue). Returns `false` when nothing valid is
    /// selected.
    pub fn update_selected_text(&mut self, text: impl Into<String>) -> bool {
        match self.selected.and_then(|idx| self.cues.get_mut(idx)) {
            Some(cue) => {
                cue.text = text.into();
                true
            }
            None => false,
        }
    }

    /// Add a cue at the playhead using `draft_text` (or
    /// [`DEFAULT_NEW_CUE_TEXT`] when blank), end clamped to the next cue
    /// via [`add_caption_at_playhead`]; the new cue becomes the selection
    /// and the draft is cleared. Returns the new cue.
    pub fn add_caption_at_playhead(&mut self, playhead_sec: f64) -> CaptionCueView {
        let text = if self.draft_text.trim().is_empty() {
            DEFAULT_NEW_CUE_TEXT.to_string()
        } else {
            self.draft_text.clone()
        };
        let cue = add_caption_at_playhead(&mut self.cues, playhead_sec, text);
        self.draft_text.clear();
        self.selected = self.cues.iter().position(|existing| existing == &cue);
        cue
    }

    /// Delete the selected cue and return it (`None` when nothing valid is
    /// selected). Selection moves to the cue that took the deleted cue's
    /// index, or to the new last cue, or `None` when the list is empty.
    pub fn delete_selected(&mut self) -> Option<CaptionCueView> {
        let idx = self.selected.filter(|idx| *idx < self.cues.len())?;
        let removed = delete_cue(&mut self.cues, idx)?;
        self.selected = if self.cues.is_empty() {
            None
        } else if idx < self.cues.len() {
            Some(idx)
        } else {
            Some(self.cues.len() - 1)
        };
        Some(removed)
    }

    /// Sort the cue list by start (see [`sort_cues`]) and drop a stale
    /// selection if it fell out of bounds.
    pub fn sort_cues(&mut self) {
        sort_cues(&mut self.cues);
        if let Some(idx) = self.selected {
            if idx >= self.cues.len() {
                self.selected = None;
            }
        }
    }

    /// Render the panel into `ui`; see [`render_captions_panel`].
    pub fn ui(&mut self, ui: &mut Ui, playhead_sec: f64) -> Option<f64> {
        render_captions_panel(ui, self, playhead_sec)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the captions panel: style-preset row, draft + "Add caption at
/// playhead" row, the cue list (timecode range + speaker + text; clicking
/// a row selects it), and — for the selected cue — a multiline text edit
/// field plus "Delete cue".
///
/// `playhead_sec` is the current transport playhead, used only by the add
/// button. Returns `Some(start_sec)` when a cue row was clicked this
/// frame: the seek target the caller should apply to the playhead.
pub fn render_captions_panel(
    ui: &mut Ui,
    state: &mut CaptionsPanelState,
    playhead_sec: f64,
) -> Option<f64> {
    let mut seek_target: Option<f64> = None;

    ui.heading("Captions");

    // Style preset (state only).
    ui.horizontal(|ui| {
        ui.label("Style:");
        for preset in CaptionStylePreset::ALL {
            ui.selectable_value(&mut state.style_preset, preset, preset.label());
        }
    });

    // Add-at-playhead row.
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.draft_text).hint_text("New caption text"),
        );
        if ui.button("Add caption at playhead").clicked() {
            state.add_caption_at_playhead(playhead_sec);
        }
    });

    // Cue list: click selects the cue and yields its seek target.
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if state.cues.is_empty() {
                ui.label("No captions");
            }
            for idx in 0..state.cues.len() {
                let (label, is_selected) = {
                    let cue = &state.cues[idx];
                    let speaker_prefix = match &cue.speaker {
                        Some(speaker) if !speaker.trim().is_empty() => {
                            format!("{speaker}: ")
                        }
                        _ => String::new(),
                    };
                    let text = if cue.text.trim().is_empty() {
                        "<empty>"
                    } else {
                        cue.text.as_str()
                    };
                    (
                        format!("{}  {}{}", cue.timecode_range(), speaker_prefix, text),
                        state.selected == Some(idx),
                    )
                };
                if ui.selectable_label(is_selected, label).clicked() {
                    seek_target = state.click_cue(idx);
                }
            }
        });

    // Selected-cue editor + delete.
    match state.selected.filter(|idx| *idx < state.cues.len()) {
        Some(idx) => {
            ui.label("Selected caption");
            ui.add(egui::TextEdit::multiline(&mut state.cues[idx].text));
            if ui.button("Delete cue").clicked() {
                state.delete_selected();
            }
        }
        None => {
            state.selected = None;
            ui.label("Select a caption to edit");
        }
    }

    seek_target
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn cue(start_sec: f64, end_sec: f64, text: &str) -> CaptionCueView {
        CaptionCueView::new(start_sec, end_sec, text, None)
    }

    fn model_subtitle() -> model::Subtitle {
        let mut extra: Map<String, serde_json::Value> = Map::new();
        extra.insert(
            "reviewNote".to_string(),
            serde_json::Value::String("keep me".to_string()),
        );
        model::Subtitle {
            id: "sub-1".to_string(),
            text: "Hello world".to_string(),
            start_time: 1.5,
            end_time: 4.5,
            style: None,
            words: None,
            animation_style: Some("fade".to_string()),
            speaker: Some("Ada".to_string()),
            speaker_base: None,
            language: Some("en".to_string()),
            caption_track_id: Some("cap-1".to_string()),
            hidden: Some(false),
            cue_settings: None,
            extra,
        }
    }

    // -- conversion round trips --------------------------------------------

    #[test]
    fn conversion_roundtrip_model_view_model_preserves_unmapped_fields() {
        let original = model_subtitle();
        let view = CaptionCueView::from_model(&original);
        assert_eq!(view.start_sec, 1.5);
        assert_eq!(view.end_sec, 4.5);
        assert_eq!(view.text, "Hello world");
        assert_eq!(view.speaker, Some("Ada".to_string()));

        // Applying the (unedited) view back onto the original restores it
        // exactly, including id/style-adjacent fields the view does not carry.
        let restored = view.apply_to_model(&original);
        assert_eq!(restored, original);
    }

    #[test]
    fn conversion_roundtrip_view_model_view() {
        for speaker in [Some("Ada".to_string()), None] {
            let view = CaptionCueView::new(2.0, 5.0, "Hi there", speaker);
            let model = view.to_model_with_id("sub-9");
            assert_eq!(model.id, "sub-9");
            assert_eq!(model.start_time, 2.0);
            assert_eq!(model.end_time, 5.0);
            assert_eq!(model.text, "Hi there");
            assert_eq!(model.speaker, view.speaker);
            assert_eq!(CaptionCueView::from_model(&model), view);
            // Through-clone trait conversions agree.
            assert_eq!(CaptionCueView::from(model.clone()), view);
            assert_eq!(CaptionCueView::from_model(&model::Subtitle::from(view.clone())), view);
        }
    }

    #[test]
    fn conversion_edited_view_overwrites_only_panel_fields() {
        let original = model_subtitle();
        let mut view = CaptionCueView::from_model(&original);
        view.text = "Edited".to_string();
        view.end_sec = 6.0;
        let edited = view.apply_to_model(&original);
        assert_eq!(edited.text, "Edited");
        assert_eq!(edited.end_time, 6.0);
        // Untouched model fields survive the edit.
        assert_eq!(edited.id, original.id);
        assert_eq!(edited.language, original.language);
        assert_eq!(edited.caption_track_id, original.caption_track_id);
        assert_eq!(edited.extra, original.extra);
    }

    // -- add at playhead: default duration + next-cue clamp -----------------

    #[test]
    fn add_at_playhead_clamps_end_to_next_cue() {
        // Deliberately unsorted: the clamp must find the *next* start (5.0),
        // not just look at the last/first element.
        let existing = vec![cue(5.0, 8.0, "later"), cue(0.0, 1.0, "past")];
        let new_cue = make_caption_at_playhead(3.0, "hi", &existing);
        assert_eq!(new_cue.start_sec, 3.0);
        // Default end would be 6.0 (3s); clamped to the next cue's start.
        assert_eq!(new_cue.end_sec, 5.0);
        assert!(new_cue.end_sec <= existing[0].start_sec, "must not overlap next cue");
        assert_eq!(new_cue.text, "hi");
        assert_eq!(new_cue.speaker, None);
    }

    #[test]
    fn add_at_playhead_defaults_to_three_seconds_when_no_next_cue() {
        let new_cue = make_caption_at_playhead(2.0, "hi", &[cue(0.0, 1.0, "past")]);
        assert_eq!(new_cue.start_sec, 2.0);
        assert_eq!(new_cue.end_sec, 2.0 + DEFAULT_CUE_DURATION_SEC);
        assert_eq!(new_cue.end_sec, 5.0);

        let only = make_caption_at_playhead(2.0, "hi", &[]);
        assert_eq!(only.end_sec, 5.0);
    }

    #[test]
    fn add_at_playhead_touching_next_cue_start_is_not_clamped() {
        // Next cue starts exactly at the default end: touching, no overlap.
        let new_cue = make_caption_at_playhead(3.0, "hi", &[cue(6.0, 8.0, "next")]);
        assert_eq!(new_cue.end_sec, 6.0);
    }

    #[test]
    fn add_at_playhead_sanitizes_bad_playhead() {
        for bad in [-5.0, f64::NAN, f64::INFINITY] {
            let new_cue = make_caption_at_playhead(bad, "hi", &[]);
            assert_eq!(new_cue.start_sec, 0.0);
            assert_eq!(new_cue.end_sec, DEFAULT_CUE_DURATION_SEC);
        }
    }

    #[test]
    fn clamped_end_uses_nearest_later_cue() {
        let existing = vec![cue(10.0, 12.0, "far"), cue(4.0, 6.0, "near")];
        assert_eq!(clamped_end_sec(3.0, &existing), 4.0);
        assert_eq!(next_cue_start_after(3.0, &existing), Some(4.0));
        assert_eq!(next_cue_start_after(12.0, &existing), None);
    }

    // -- seek on cue click ---------------------------------------------------

    #[test]
    fn seek_click_returns_cue_start() {
        let clicked = cue(2.5, 5.0, "hi");
        assert_eq!(seek_target(&clicked), 2.5);
        assert_eq!(clicked.seek_target(), 2.5);

        let mut state = CaptionsPanelState {
            cues: vec![cue(2.5, 5.0, "hi"), cue(9.0, 11.0, "later")],
            ..CaptionsPanelState::default()
        };
        assert_eq!(state.click_cue(0), Some(2.5));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.seek_target_for_cue(1), Some(9.0));
        // Out-of-bounds click yields no seek and clears the selection.
        assert_eq!(state.click_cue(99), None);
        assert_eq!(state.selected, None);
    }

    // -- panel state: add / edit / delete ------------------------------------

    #[test]
    fn state_add_at_playhead_inserts_sorted_selects_and_clears_draft() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(10.0, 13.0, "later")],
            draft_text: "Hello".to_string(),
            ..CaptionsPanelState::default()
        };
        let added = state.add_caption_at_playhead(2.0);
        assert_eq!(added.start_sec, 2.0);
        assert_eq!(added.end_sec, 5.0);
        assert_eq!(added.text, "Hello");
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.cues[0], added, "inserted in start order");
        assert_eq!(state.selected, Some(0));
        assert!(state.draft_text.is_empty());
    }

    #[test]
    fn state_add_at_playhead_blank_draft_uses_default_text() {
        let mut state = CaptionsPanelState::default();
        let added = state.add_caption_at_playhead(1.0);
        assert_eq!(added.text, DEFAULT_NEW_CUE_TEXT);
        assert_eq!(state.cues.len(), 1);
    }

    #[test]
    fn state_edit_and_delete_selected_adjust_selection() {
        let mut state = CaptionsPanelState {
            cues: vec![
                cue(0.0, 2.0, "a"),
                cue(5.0, 7.0, "b"),
                cue(10.0, 12.0, "c"),
            ],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        assert!(state.update_selected_text("b-edited"));
        assert_eq!(state.cues[1].text, "b-edited");

        // Delete middle: selection lands on the cue that shifted into idx 1.
        let removed = state.delete_selected().expect("selected cue removed");
        assert_eq!(removed.text, "b-edited");
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("c"));

        // Delete last element: selection falls back to the new last cue.
        let removed = state.delete_selected().expect("selected cue removed");
        assert_eq!(removed.text, "c");
        assert_eq!(state.selected, Some(0));

        // Delete the only remaining cue: selection clears; further deletes no-op.
        assert!(state.delete_selected().is_some());
        assert_eq!(state.selected, None);
        assert!(state.delete_selected().is_none());
        assert!(!state.update_selected_text("nope"));
    }

    #[test]
    fn state_from_model_converts_and_sorts() {
        let mut late = model_subtitle();
        late.id = "sub-2".to_string();
        late.start_time = 20.0;
        late.end_time = 22.0;
        let state = CaptionsPanelState::from_model(&[late, model_subtitle()]);
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.cues[0].start_sec, 1.5);
        assert_eq!(state.cues[1].start_sec, 20.0);
        assert_eq!(state.selected, None);
    }

    // -- presets + timecode label --------------------------------------------

    #[test]
    fn style_preset_defaults_to_pop_and_lists_all() {
        assert_eq!(CaptionStylePreset::default(), CaptionStylePreset::Pop);
        assert_eq!(
            CaptionStylePreset::ALL,
            [
                CaptionStylePreset::Pop,
                CaptionStylePreset::Minimal,
                CaptionStylePreset::Bold
            ]
        );
        let labels: Vec<&str> = CaptionStylePreset::ALL.iter().map(|p| p.label()).collect();
        assert_eq!(labels, ["Pop", "Minimal", "Bold"]);
        assert_eq!(
            CaptionsPanelState::default().style_preset,
            CaptionStylePreset::Pop
        );
    }

    #[test]
    fn timecode_range_formats_both_ends() {
        let c = cue(65.5, 68.0, "hi");
        assert_eq!(c.timecode_range(), "01:05.5 – 01:08.0");
        assert_eq!(timecode_range(&c), c.timecode_range());
    }
}
