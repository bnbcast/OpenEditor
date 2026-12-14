//! Timeline widget prototype (T501): ruler with ticks/timecodes, track
//! rows of coloured clips, a playhead, click-to-seek, click-to-select and
//! horizontal drag-to-move with simple snapping, inside a horizontal
//! [`egui::ScrollArea`].
//!
//! Rendering is painter-based only (`egui::Painter` rects/lines/text);
//! there are no extra dependencies and the pixel/second math lives in
//! small pure helpers ([`x_at_sec`], [`sec_at_x`], [`seek_from_x`],
//! [`drag_delta_sec`], [`moved_start_sec`], [`snap_start_sec`],
//! [`format_timecode`], [`choose_tick_step_sec`]) that are unit-tested
//! without a `Context`.
//!
//! # Coordination with the T498 scaffold
//!
//! `app.rs` (T498) currently carries a placeholder
//! `TimelineState { playhead_seconds: f64 }` for the bottom panel and no
//! clip model yet. This module is standalone on purpose: its
//! [`TimelineState`] is *view-local* state (zoom in px/sec, playhead,
//! selection, in-progress drag) in `f32` seconds, and its [`TimelineClip`]
//! is a simple value type. The integrator maps between the app/transport
//! `f64` playhead and this `f32` state at the panel boundary, e.g.
//! `state.playhead_sec = transport.playhead_sec as f32` before the call
//! and `transport.seek(outcome.seeked_to.unwrap() as f64)` after it.
//! Selection is positional (an index into the clips slice), so the
//! caller must keep the slice's ordering stable while a selection or a
//! drag is active.
//!
//! # Usage
//!
//! ```ignore
//! let mut state = TimelineState::default(); // 80 px/sec, playhead at 0
//! let mut clips = vec![TimelineClip::new(0, 0.0, 4.0, "Intro", egui::Color32::from_rgb(80, 140, 220))];
//! // Optional zoom control in the panel chrome (outside the scroll area):
//! ui.add(egui::Slider::new(&mut state.px_per_sec, 5.0..=300.0).text("px/s"));
//! let outcome = timeline_ui(ui, &mut state, &mut clips);
//! if let Some(sec) = outcome.seeked_to { /* transport.seek(sec as f64) */ }
//! if let Some(mv) = outcome.moved_clip { /* undo bookkeeping, persist, ... */ }
//! ```
//!
//! [`timeline_ui`] takes `&mut [TimelineClip]` and applies drag moves to
//! the slice live. [`timeline_ui_readonly`] takes the plain
//! `&[TimelineClip]` slice from the spec and *reports* moves through
//! [`TimelineOutcome`] (`preview_move` while dragging, `moved_clip` on
//! release) without mutating the clips; it still paints the dragged clip
//! at its preview position, so a readonly caller only has to apply the
//! reported start to see persistent movement.
//!
//! # Behaviour / limitations (prototype scope)
//!
//! - Ruler: minor ticks every second while zoomed in enough
//!   (`px_per_sec >= 10`), major ticks + `MM:SS`/`HH:MM:SS` labels at an
//!   adaptive step ([`choose_tick_step_sec`]) so labels stay readable
//!   when zoomed out. Clicking or dragging on the ruler seeks.
//! - Clips are painted per track row (`clip.track`, rows derived from
//!   the slice, at least one row). Clicking selects (white outline);
//!   dragging moves horizontally only (no trim/resize, no track change,
//!   no collision handling — overlapping clips can be created).
//! - Snapping is intentionally simple: while dragging, the clip's start
//!   edge snaps to time 0, to the playhead, or to the end of the
//!   timeline, and its end edge snaps to the playhead, within
//!   [`SNAP_THRESHOLD_PX`] worth of seconds ([`snap_start_sec`]).
//! - Horizontal scrolling is the [`egui::ScrollArea`]; there is no
//!   vertical scrolling and no follow-playhead behaviour. Content width
//!   is `effective_duration * px_per_sec`, but at least the viewport
//!   width so a short timeline still fills the panel.
//! - One timeline instance per window: egui ids for the ruler/clips are
//!   fixed strings, which is fine for a single bottom panel.

use egui::{Align2, Color32, FontId, Id, Pos2, Rect, Rounding, Sense, Shape, Stroke, Ui, Vec2};

/// Default zoom: pixels per second of timeline time.
pub const DEFAULT_PX_PER_SEC: f32 = 80.0;
/// Smallest zoom kept by [`sanitize_px_per_sec`].
pub const MIN_PX_PER_SEC: f32 = 1.0;
/// Largest zoom kept by [`sanitize_px_per_sec`].
pub const MAX_PX_PER_SEC: f32 = 1000.0;
/// Height of the ruler strip at the top of the widget, in points.
pub const RULER_HEIGHT: f32 = 28.0;
/// Height of one track row, in points.
pub const TRACK_HEIGHT: f32 = 36.0;
/// Vertical gap between track rows (and around the row block), in points.
pub const TRACK_GAP: f32 = 4.0;
/// Drag-snapping threshold, in pixels (converted to seconds per zoom).
pub const SNAP_THRESHOLD_PX: f32 = 8.0;

/// Hard cap on painted ruler ticks, so a huge duration at high zoom
/// cannot turn into an unbounded loop.
const MAX_TICKS: usize = 10_000;
/// Minimum on-screen spacing targeted between labelled ruler ticks.
const MIN_LABEL_SPACING_PX: f32 = 48.0;

// ---------------------------------------------------------------------------
// Clip model
// ---------------------------------------------------------------------------

/// One clip on the timeline: a coloured block on one track row.
///
/// Times are `f32` seconds (see the module docs for the `f64` transport
/// boundary). [`TimelineClip::new`] sanitizes: a non-finite or negative
/// `start_sec` becomes `0.0`, a non-finite or negative `duration_sec`
/// becomes `0.0`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineClip {
    /// Track row index (0-based from the top row under the ruler).
    pub track: usize,
    /// Start time on the timeline, in seconds.
    pub start_sec: f32,
    /// Length of the clip on the timeline, in seconds.
    pub duration_sec: f32,
    /// Text painted inside the clip when it is wide enough.
    pub label: String,
    /// Fill colour of the clip block.
    pub color: Color32,
}

impl TimelineClip {
    pub fn new(
        track: usize,
        start_sec: f32,
        duration_sec: f32,
        label: impl Into<String>,
        color: Color32,
    ) -> Self {
        Self {
            track,
            start_sec: sanitize_non_negative(start_sec),
            duration_sec: sanitize_non_negative(duration_sec),
            label: label.into(),
            color,
        }
    }

    /// End time on the timeline (`start_sec + duration_sec`).
    pub fn end_sec(&self) -> f32 {
        self.start_sec + self.duration_sec
    }

    /// Whether `sec` lies in `[start_sec, end_sec)`.
    pub fn contains_sec(&self, sec: f32) -> bool {
        sec >= self.start_sec && sec < self.end_sec()
    }
}

// ---------------------------------------------------------------------------
// Widget state and per-frame outcome
// ---------------------------------------------------------------------------

/// An in-progress horizontal drag of one clip, anchored to the clip's
/// start at grab time so that [`timeline_ui`] applying preview moves to
/// the slice each frame cannot feed back into the drag math.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ClipDrag {
    clip_index: usize,
    /// Pointer time (`sec_at_x` of the pointer) when the drag started.
    grab_pointer_sec: f32,
    /// Clip start when the drag started; the drag delta is applied to
    /// this anchor, never to the (possibly already-previewed) slice.
    original_start_sec: f32,
    /// Current snapped/clamped start the clip is being dragged to.
    preview_start_sec: f32,
}

/// View-local timeline state, owned by the caller and passed to every
/// [`timeline_ui`] call. This is distinct from the T498 placeholder
/// `app::TimelineState` (see module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineState {
    /// Zoom in pixels per second. Sanitized (clamped to
    /// [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`], invalid values fall back
    /// to [`DEFAULT_PX_PER_SEC`]) at the start of every frame.
    pub px_per_sec: f32,
    /// Playhead position in seconds. Clicking/dragging the ruler sets
    /// it; the app may also set it directly between frames (playback).
    pub playhead_sec: f32,
    /// Declared timeline length in seconds. `0.0` (or invalid) means
    /// "derive from the clips/playhead" — see
    /// [`effective_duration_sec`]; when positive it also clamps seeking
    /// and dragging.
    pub duration_sec: f32,
    /// Selected clip as an index into the clips slice, if any.
    pub selected: Option<usize>,
    /// Active clip drag, if the pointer is currently dragging one.
    drag: Option<ClipDrag>,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            px_per_sec: DEFAULT_PX_PER_SEC,
            playhead_sec: 0.0,
            duration_sec: 0.0,
            selected: None,
            drag: None,
        }
    }
}

impl TimelineState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move the playhead, clamped to `>= 0` and, when a positive
    /// declared [`Self::duration_sec`] is set, to that duration.
    pub fn seek_to(&mut self, sec: f32) {
        let mut target = sanitize_non_negative(sec);
        if self.duration_sec.is_finite() && self.duration_sec > 0.0 {
            target = target.min(self.duration_sec);
        }
        self.playhead_sec = target;
    }

    /// Whether a clip drag is currently in progress.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Index of the clip being dragged, if any.
    pub fn dragging_clip(&self) -> Option<usize> {
        self.drag.map(|drag| drag.clip_index)
    }

    fn sanitized_px_per_sec(&mut self) -> f32 {
        self.px_per_sec = sanitize_px_per_sec(self.px_per_sec);
        self.px_per_sec
    }
}

/// A clip move reported by the widget: clip `clip_index` should start
/// at `start_sec`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipMove {
    pub clip_index: usize,
    pub start_sec: f32,
}

/// What happened during one [`timeline_ui`] frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TimelineOutcome {
    /// `Some(sec)` if a ruler click/drag set the playhead this frame.
    pub seeked_to: Option<f32>,
    /// Selection after this frame (mirrors [`TimelineState::selected`]).
    pub selected: Option<usize>,
    /// Whether the selection changed this frame.
    pub selection_changed: bool,
    /// Live drag position while a clip is being dragged. With
    /// [`timeline_ui_readonly`] the caller applies this to the clip;
    /// with [`timeline_ui`] it is already applied.
    pub preview_move: Option<ClipMove>,
    /// Final position of a clip whose drag ended this frame. With
    /// [`timeline_ui`] it is already applied to the slice.
    pub moved_clip: Option<ClipMove>,
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

/// `value` if finite and `> 0`, else `0.0`.
fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Whether `px_per_sec` is usable for time<->pixel conversion.
fn px_per_sec_is_valid(px_per_sec: f32) -> bool {
    px_per_sec.is_finite() && px_per_sec > 0.0
}

/// Clamp a zoom value for storage: invalid values become
/// [`DEFAULT_PX_PER_SEC`], valid ones are clamped to
/// [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`].
pub fn sanitize_px_per_sec(px_per_sec: f32) -> f32 {
    if px_per_sec_is_valid(px_per_sec) {
        px_per_sec.clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC)
    } else {
        DEFAULT_PX_PER_SEC
    }
}

/// Screen x for timeline time `sec`: `origin_x + sec * px_per_sec`.
/// Negative/non-finite `sec` clamps to `origin_x`; an invalid
/// `px_per_sec` also yields `origin_x`.
pub fn x_at_sec(sec: f32, origin_x: f32, px_per_sec: f32) -> f32 {
    if !px_per_sec_is_valid(px_per_sec) {
        return origin_x;
    }
    origin_x + sanitize_non_negative(sec) * px_per_sec
}

/// Timeline time for screen x: `(x - origin_x) / px_per_sec`, clamped
/// to `>= 0.0`. An invalid `px_per_sec` yields `0.0`.
pub fn sec_at_x(x: f32, origin_x: f32, px_per_sec: f32) -> f32 {
    if !px_per_sec_is_valid(px_per_sec) || !x.is_finite() {
        return 0.0;
    }
    sanitize_non_negative((x - origin_x) / px_per_sec)
}

/// Seek target for a pointer x on the ruler: [`sec_at_x`] additionally
/// clamped to `duration_sec` when that is finite and positive.
pub fn seek_from_x(x: f32, origin_x: f32, px_per_sec: f32, duration_sec: f32) -> f32 {
    let sec = sec_at_x(x, origin_x, px_per_sec);
    if duration_sec.is_finite() && duration_sec > 0.0 {
        sec.min(duration_sec)
    } else {
        sec
    }
}

/// Seconds represented by a horizontal pixel delta at this zoom.
/// Invalid zoom or non-finite delta yields `0.0`.
pub fn drag_delta_sec(delta_px: f32, px_per_sec: f32) -> f32 {
    if !px_per_sec_is_valid(px_per_sec) || !delta_px.is_finite() {
        0.0
    } else {
        delta_px / px_per_sec
    }
}

/// Clamp a desired clip start so the clip stays on the timeline:
/// `>= 0` and, when `timeline_duration_sec` is finite/positive, its
/// end at or before the timeline end.
fn clamp_start_sec(desired_start: f32, clip_duration_sec: f32, timeline_duration_sec: f32) -> f32 {
    let start = sanitize_non_negative(desired_start);
    if timeline_duration_sec.is_finite() && timeline_duration_sec > 0.0 {
        let max_start = (timeline_duration_sec - sanitize_non_negative(clip_duration_sec)).max(0.0);
        start.min(max_start)
    } else {
        start
    }
}

/// New clip start after a horizontal drag of `delta_px` pixels:
/// `start_sec + delta_px / px_per_sec`, clamped by
/// [`clamp_start_sec`].
pub fn moved_start_sec(
    start_sec: f32,
    delta_px: f32,
    px_per_sec: f32,
    clip_duration_sec: f32,
    timeline_duration_sec: f32,
) -> f32 {
    let desired = sanitize_non_negative(start_sec) + drag_delta_sec(delta_px, px_per_sec);
    clamp_start_sec(desired, clip_duration_sec, timeline_duration_sec)
}

/// Snap a desired clip start to nearby targets, then clamp (see
/// [`clamp_start_sec`]). Targets are time 0, the playhead (start edge
/// and end edge), and the timeline end (end edge) when a positive
/// `timeline_duration_sec` is known. The nearest target within
/// `threshold_sec` wins; a non-positive/non-finite threshold disables
/// snapping (clamping still applies).
pub fn snap_start_sec(
    desired_start: f32,
    clip_duration_sec: f32,
    playhead_sec: f32,
    timeline_duration_sec: f32,
    threshold_sec: f32,
) -> f32 {
    let clip_duration = sanitize_non_negative(clip_duration_sec);
    let start = clamp_start_sec(desired_start, clip_duration, timeline_duration_sec);
    if !threshold_sec.is_finite() || threshold_sec <= 0.0 {
        return start;
    }
    let playhead = sanitize_non_negative(playhead_sec);
    let mut targets = vec![0.0, playhead, playhead - clip_duration];
    if timeline_duration_sec.is_finite() && timeline_duration_sec > 0.0 {
        targets.push(timeline_duration_sec - clip_duration);
    }
    let mut best: Option<f32> = None;
    for target in targets {
        let candidate = clamp_start_sec(target, clip_duration, timeline_duration_sec);
        let distance = (candidate - start).abs();
        if distance <= threshold_sec && best.is_none_or(|current| distance < (current - start).abs()) {
            best = Some(candidate);
        }
    }
    best.unwrap_or(start)
}

/// Format seconds as `MM:SS`, or `HH:MM:SS` at/after one hour.
/// Fractional seconds truncate; negative/non-finite input is `00:00`.
pub fn format_timecode(sec: f32) -> String {
    let total = sanitize_non_negative(sec).floor() as u64;
    let seconds = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Labelled-tick step in seconds for a zoom: the smallest step from
/// \[1, 2, 5, 10, 15, 30, 60, 300, 600\] whose on-screen spacing is at
/// least about 48px, so labels never crowd. Invalid zoom yields `1.0`.
pub fn choose_tick_step_sec(px_per_sec: f32) -> f32 {
    if !px_per_sec_is_valid(px_per_sec) {
        return 1.0;
    }
    const STEPS: [f32; 9] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 300.0, 600.0];
    for step in STEPS {
        if step * px_per_sec >= MIN_LABEL_SPACING_PX {
            return step;
        }
    }
    STEPS[STEPS.len() - 1]
}

/// Timeline length to paint/use: the largest of the declared duration,
/// every clip end, and `0.0` (invalid values count as `0.0`).
pub fn effective_duration_sec(declared_sec: f32, clips: &[TimelineClip]) -> f32 {
    let mut duration = sanitize_non_negative(declared_sec);
    for clip in clips {
        duration = duration.max(sanitize_non_negative(clip.end_sec()));
    }
    duration
}

/// Number of track rows to paint: highest used track + 1, and at least
/// one row even for an empty clip list.
pub fn track_count(clips: &[TimelineClip]) -> usize {
    clips.iter().map(|clip| clip.track + 1).max().unwrap_or(1)
}

// ---------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------

/// Show the timeline, mutating `clips` in place: ruler seeks update
/// `state.playhead_sec`, clicks update `state.selected`, and clip drags
/// update `start_sec` live (and are also reported in the outcome).
pub fn timeline_ui(
    ui: &mut Ui,
    state: &mut TimelineState,
    clips: &mut [TimelineClip],
) -> TimelineOutcome {
    let outcome = timeline_ui_readonly(ui, state, clips);
    if let Some(mv) = outcome.preview_move {
        if let Some(clip) = clips.get_mut(mv.clip_index) {
            clip.start_sec = mv.start_sec;
        }
    }
    if let Some(mv) = outcome.moved_clip {
        if let Some(clip) = clips.get_mut(mv.clip_index) {
            clip.start_sec = mv.start_sec;
        }
    }
    outcome
}

/// Show the timeline over a plain `&[TimelineClip]` slice (the spec'd
/// signature): seeks and selection are written into `state`, drags are
/// painted at their preview position and reported via
/// [`TimelineOutcome::preview_move`] / [`TimelineOutcome::moved_clip`]
/// for the caller to apply.
pub fn timeline_ui_readonly(
    ui: &mut Ui,
    state: &mut TimelineState,
    clips: &[TimelineClip],
) -> TimelineOutcome {
    let mut outcome = TimelineOutcome::default();
    let previous_selection = state.selected;

    let px_per_sec = state.sanitized_px_per_sec();
    // Drop stale selection/drag left behind by a caller-side slice that
    // shrank or reordered since the last frame.
    if state.selected.is_some_and(|index| index >= clips.len()) {
        state.selected = None;
    }
    if state.drag.is_some_and(|drag| drag.clip_index >= clips.len()) {
        state.drag = None;
    }
    let declared_duration = effective_duration_sec(state.duration_sec, clips);
    // Clamp to what will actually be painted below: the declared/clip
    // duration, widened to at least the visible viewport (the scroll
    // content is never narrower than the panel). Clamping only to the
    // declared duration here would snap the playhead back after a
    // ruler seek into that wider-than-declared area.
    let viewport_duration = declared_duration.max(ui.available_width() / px_per_sec);
    state.playhead_sec =
        sanitize_non_negative(state.playhead_sec).min(viewport_duration.max(1.0));

    egui::ScrollArea::horizontal().show(ui, |ui| {
        let available_width = ui.available_width();
        let visible_sec = if px_per_sec > 0.0 {
            available_width / px_per_sec
        } else {
            0.0
        };
        let content_duration = declared_duration.max(visible_sec).max(1.0);
        let content_width = (content_duration * px_per_sec).max(available_width);
        let rows = track_count(clips);
        let content_height = RULER_HEIGHT + rows as f32 * (TRACK_HEIGHT + TRACK_GAP) + TRACK_GAP;

        ui.set_min_width(content_width);
        let (canvas, _background) =
            ui.allocate_exact_size(Vec2::new(content_width, content_height), Sense::hover());
        let origin_x = canvas.min.x;
        let ruler_rect = Rect::from_min_size(
            canvas.min,
            Vec2::new(content_width, RULER_HEIGHT),
        );
        let track_rect = |track: usize| {
            Rect::from_min_size(
                Pos2::new(
                    canvas.min.x,
                    canvas.min.y
                        + RULER_HEIGHT
                        + TRACK_GAP
                        + track as f32 * (TRACK_HEIGHT + TRACK_GAP),
                ),
                Vec2::new(content_width, TRACK_HEIGHT),
            )
        };
        let clip_pixel_rect = |start_sec: f32, clip: &TimelineClip| {
            let x0 = x_at_sec(start_sec, origin_x, px_per_sec);
            let x1 = x_at_sec(start_sec + clip.duration_sec, origin_x, px_per_sec).max(x0 + 2.0);
            let row = track_rect(clip.track);
            Rect::from_min_max(
                Pos2::new(x0, row.min.y + 3.0),
                Pos2::new(x1, row.max.y - 3.0),
            )
        };
        let pointer_sec = |ui: &Ui| {
            ui.input(|input| input.pointer.interact_pos())
                .map(|pos| sec_at_x(pos.x, origin_x, px_per_sec))
        };
        let snap_threshold_sec = SNAP_THRESHOLD_PX / px_per_sec;

        // ---- interaction: clips (select + drag) ----
        // Painted positions for this frame, after interaction. A drag
        // that ended this frame is recorded here so the release frame
        // still paints the clip at its final spot.
        let mut paint_starts: Vec<Option<f32>> = vec![None; clips.len()];
        for (index, clip) in clips.iter().enumerate() {
            let rect_start = match state.drag {
                Some(drag) if drag.clip_index == index => drag.preview_start_sec,
                _ => clip.start_sec,
            };
            let clip_rect = clip_pixel_rect(rect_start, clip);
            let response = ui.interact(
                clip_rect,
                Id::new(("timeline.clip", index)),
                Sense::click_and_drag(),
            );

            if response.clicked() {
                state.selected = Some(index);
            }
            if response.drag_started() {
                state.selected = Some(index);
                if state.drag.is_none() {
                    // Anchor with the pointer position on the *original*
                    // clip rect so the drag delta is stable all drag.
                    let grab_pointer_sec = pointer_sec(ui).unwrap_or(clip.start_sec);
                    state.drag = Some(ClipDrag {
                        clip_index: index,
                        grab_pointer_sec,
                        original_start_sec: clip.start_sec,
                        preview_start_sec: clip.start_sec,
                    });
                }
            }
            let dragging_this = state
                .drag
                .is_some() && state.drag.map(|drag| drag.clip_index) == Some(index);
            if dragging_this && response.dragged() {
                if let Some(sec) = pointer_sec(ui) {
                    let drag = state.drag.expect("checked is_some above");
                    let desired = drag.original_start_sec
                        + (sec - drag.grab_pointer_sec);
                    let preview = snap_start_sec(
                        desired,
                        clip.duration_sec,
                        state.playhead_sec,
                        content_duration,
                        snap_threshold_sec,
                    );
                    if let Some(active) = state.drag.as_mut() {
                        active.preview_start_sec = preview;
                    }
                    outcome.preview_move = Some(ClipMove {
                        clip_index: index,
                        start_sec: preview,
                    });
                    paint_starts[index] = Some(preview);
                }
            }
            if dragging_this && response.drag_stopped() {
                let finished = state.drag.take().expect("checked is_some above");
                let start_sec = outcome
                    .preview_move
                    .filter(|mv| mv.clip_index == index)
                    .map(|mv| mv.start_sec)
                    .unwrap_or(finished.preview_start_sec);
                outcome.moved_clip = Some(ClipMove {
                    clip_index: index,
                    start_sec,
                });
                paint_starts[index] = Some(start_sec);
            }
            if let Some(active) = state.drag {
                if active.clip_index == index {
                    paint_starts[index] = Some(active.preview_start_sec);
                }
            }
        }

        // ---- interaction: ruler (seek) ----
        let ruler_response = ui.interact(
            ruler_rect,
            Id::new("timeline.ruler"),
            Sense::click_and_drag(),
        );
        if ruler_response.clicked() || ruler_response.dragged() {
            if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
                let sec = seek_from_x(pos.x, origin_x, px_per_sec, content_duration);
                state.playhead_sec = sec;
                outcome.seeked_to = Some(sec);
            }
        }

        // ---- painting (after interaction, so playhead/selection win) ----
        let painter = ui.painter();
        painter.rect_filled(
            canvas,
            Rounding::same(4.0),
            Color32::from_rgb(28, 28, 32),
        );

        // Ruler background + baseline.
        painter.rect_filled(
            ruler_rect,
            Rounding::same(4.0),
            Color32::from_rgb(38, 38, 44),
        );
        painter.line_segment(
            [Pos2::new(ruler_rect.min.x, ruler_rect.max.y), ruler_rect.max],
            Stroke::new(1.0, Color32::from_rgb(70, 70, 80)),
        );

        // Track row backgrounds.
        for track in 0..rows {
            let row = track_rect(track);
            if track % 2 == 0 {
                painter.rect_filled(
                    row,
                    Rounding::ZERO,
                    Color32::from_rgb(34, 34, 39),
                );
            }
            painter.line_segment(
                [
                    Pos2::new(row.min.x, row.max.y),
                    Pos2::new(row.max.x, row.max.y),
                ],
                Stroke::new(1.0, Color32::from_rgb(52, 52, 60)),
            );
        }

        // Ruler ticks + timecode labels.
        let major_step = choose_tick_step_sec(px_per_sec);
        let minor_step = if major_step > 1.0 && px_per_sec >= 10.0 {
            1.0
        } else {
            major_step
        };
        if minor_step < major_step {
            let mut tick = 0.0;
            let mut count = 0usize;
            while tick <= content_duration && count < MAX_TICKS {
                let x = x_at_sec(tick, origin_x, px_per_sec);
                painter.line_segment(
                    [
                        Pos2::new(x, ruler_rect.max.y),
                        Pos2::new(x, ruler_rect.max.y - 5.0),
                    ],
                    Stroke::new(1.0, Color32::from_rgb(110, 110, 122)),
                );
                tick += minor_step;
                count += 1;
            }
        }
        {
            let mut tick = 0.0;
            let mut count = 0usize;
            while tick <= content_duration && count < MAX_TICKS {
                let x = x_at_sec(tick, origin_x, px_per_sec);
                painter.line_segment(
                    [
                        Pos2::new(x, ruler_rect.max.y),
                        Pos2::new(x, ruler_rect.max.y - 10.0),
                    ],
                    Stroke::new(1.0, Color32::from_rgb(170, 170, 182)),
                );
                painter.text(
                    Pos2::new(x + 3.0, ruler_rect.min.y + 3.0),
                    Align2::LEFT_TOP,
                    format_timecode(tick),
                    FontId::monospace(10.0),
                    Color32::from_rgb(190, 190, 200),
                );
                tick += major_step;
                count += 1;
            }
        }

        // Clips.
        for (index, clip) in clips.iter().enumerate() {
            let start_sec = paint_starts[index].unwrap_or(clip.start_sec);
            let rect = clip_pixel_rect(start_sec, clip);
            let is_selected = state.selected == Some(index);
            let fill = if is_selected {
                lighten(clip.color, 0.18)
            } else {
                clip.color
            };
            painter.rect_filled(rect, Rounding::same(3.0), fill);
            if is_selected {
                painter.rect_stroke(
                    rect,
                    Rounding::same(3.0),
                    Stroke::new(2.0, Color32::WHITE),
                );
            } else {
                painter.rect_stroke(
                    rect,
                    Rounding::same(3.0),
                    Stroke::new(1.0, Color32::from_black_alpha(90)),
                );
            }
            if rect.width() > 44.0 && !clip.label.is_empty() {
                painter.text(
                    Pos2::new(rect.min.x + 6.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    clip.label.as_str(),
                    FontId::proportional(11.0),
                    text_color_for(fill),
                );
            }
        }

        // Playhead line + ruler marker, painted last (on top).
        let playhead_x = x_at_sec(state.playhead_sec, origin_x, px_per_sec);
        let playhead_color = Color32::from_rgb(255, 64, 64);
        painter.line_segment(
            [
                Pos2::new(playhead_x, canvas.min.y),
                Pos2::new(playhead_x, canvas.max.y),
            ],
            Stroke::new(2.0, playhead_color),
        );
        let marker = Shape::convex_polygon(
            vec![
                Pos2::new(playhead_x - 5.0, ruler_rect.min.y),
                Pos2::new(playhead_x + 5.0, ruler_rect.min.y),
                Pos2::new(playhead_x, ruler_rect.min.y + 9.0),
            ],
            playhead_color,
            Stroke::NONE,
        );
        painter.add(marker);
    });

    outcome.selected = state.selected;
    outcome.selection_changed = outcome.selected != previous_selection;
    outcome
}

/// Blend `color` toward white by `amount` (0 = unchanged, 1 = white).
fn lighten(color: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let blend = |channel: u8| {
        let value = channel as f32 + (255.0 - channel as f32) * amount;
        value.round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(blend(color.r()), blend(color.g()), blend(color.b()))
}

/// Readable label colour on a clip fill: near-black on bright fills,
/// near-white on dark fills (Rec. 709 luma threshold).
fn text_color_for(fill: Color32) -> Color32 {
    let luma = 0.2126 * fill.r() as f32 + 0.7152 * fill.g() as f32 + 0.0722 * fill.b() as f32;
    if luma > 150.0 {
        Color32::from_rgb(24, 24, 28)
    } else {
        Color32::from_rgb(240, 240, 245)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    fn clip(track: usize, start_sec: f32, duration_sec: f32) -> TimelineClip {
        TimelineClip::new(
            track,
            start_sec,
            duration_sec,
            "clip",
            Color32::from_rgb(80, 140, 220),
        )
    }

    // -- x <-> sec conversion -------------------------------------------

    #[test]
    fn x_at_sec_and_sec_at_x_roundtrip_with_origin_offset() {
        approx(x_at_sec(0.0, 100.0, 80.0), 100.0);
        approx(x_at_sec(2.5, 100.0, 80.0), 300.0);
        approx(sec_at_x(300.0, 100.0, 80.0), 2.5);
        approx(sec_at_x(100.0, 100.0, 80.0), 0.0);
        // Left of the origin clamps to zero instead of going negative.
        approx(sec_at_x(40.0, 100.0, 80.0), 0.0);
        approx(x_at_sec(-3.0, 100.0, 80.0), 100.0);
    }

    #[test]
    fn sec_conversions_reject_invalid_zoom() {
        for bad_zoom in [0.0, -80.0, f32::NAN, f32::INFINITY] {
            approx(sec_at_x(300.0, 100.0, bad_zoom), 0.0);
            approx(x_at_sec(2.5, 100.0, bad_zoom), 100.0);
        }
        approx(sec_at_x(f32::NAN, 100.0, 80.0), 0.0);
    }

    #[test]
    fn seek_from_x_clamps_to_duration() {
        approx(seek_from_x(180.0, 100.0, 80.0, 10.0), 1.0);
        approx(seek_from_x(10_000.0, 100.0, 80.0, 10.0), 10.0);
        approx(seek_from_x(0.0, 100.0, 80.0, 10.0), 0.0);
        // Unknown duration (0) leaves the upper side unclamped.
        approx(seek_from_x(900.0, 100.0, 80.0, 0.0), 10.0);
    }

    // -- drag moving ------------------------------------------------------

    #[test]
    fn drag_delta_sec_scales_by_zoom() {
        approx(drag_delta_sec(160.0, 80.0), 2.0);
        approx(drag_delta_sec(-40.0, 80.0), -0.5);
        approx(drag_delta_sec(0.0, 80.0), 0.0);
        approx(drag_delta_sec(160.0, 0.0), 0.0);
        approx(drag_delta_sec(f32::NAN, 80.0), 0.0);
    }

    #[test]
    fn moved_start_sec_moves_and_clamps_to_timeline() {
        // 160px at 80px/s = +2s.
        approx(moved_start_sec(5.0, 160.0, 80.0, 3.0, 20.0), 7.0);
        // Cannot drag before time zero.
        approx(moved_start_sec(5.0, -800.0, 80.0, 3.0, 20.0), 0.0);
        // Clip end cannot pass the timeline end (20 - 3 = 17 max start).
        approx(moved_start_sec(5.0, 8_000.0, 80.0, 3.0, 20.0), 17.0);
        // Unknown timeline duration: only the >= 0 clamp applies.
        approx(moved_start_sec(5.0, 8_000.0, 80.0, 3.0, 0.0), 105.0);
        // A clip longer than the timeline clamps to 0.
        approx(moved_start_sec(5.0, 80.0, 80.0, 30.0, 20.0), 0.0);
    }

    // -- snapping ---------------------------------------------------------

    #[test]
    fn snap_start_sec_snaps_start_edge_to_playhead() {
        // Playhead at 10s, threshold 0.1s.
        approx(snap_start_sec(10.05, 3.0, 10.0, 20.0, 0.1), 10.0);
        approx(snap_start_sec(9.95, 3.0, 10.0, 20.0, 0.1), 10.0);
        // Outside the threshold: unchanged (but still clamped).
        approx(snap_start_sec(10.2, 3.0, 10.0, 20.0, 0.1), 10.2);
    }

    #[test]
    fn snap_start_sec_snaps_end_edge_to_playhead_and_edges_to_timeline_bounds() {
        // End edge (7 + 3 = 10) lands on the playhead.
        approx(snap_start_sec(7.05, 3.0, 10.0, 20.0, 0.1), 7.0);
        // Start edge near time zero.
        approx(snap_start_sec(0.05, 3.0, 10.0, 20.0, 0.1), 0.0);
        // End edge near the timeline end (start 17 + 3 = 20).
        approx(snap_start_sec(16.95, 3.0, 10.0, 20.0, 0.1), 17.0);
    }

    #[test]
    fn snap_start_sec_clamps_and_zero_threshold_disables_snapping() {
        approx(snap_start_sec(25.0, 3.0, 10.0, 20.0, 0.1), 17.0);
        approx(snap_start_sec(-2.0, 3.0, 10.0, 20.0, 0.1), 0.0);
        approx(snap_start_sec(10.05, 3.0, 10.0, 20.0, 0.0), 10.05);
        approx(snap_start_sec(10.05, 3.0, 10.0, 20.0, f32::NAN), 10.05);
    }

    // -- ruler formatting / steps -----------------------------------------

    #[test]
    fn format_timecode_cases() {
        assert_eq!(format_timecode(0.0), "00:00");
        assert_eq!(format_timecode(5.0), "00:05");
        assert_eq!(format_timecode(59.9), "00:59");
        assert_eq!(format_timecode(60.0), "01:00");
        assert_eq!(format_timecode(65.0), "01:05");
        assert_eq!(format_timecode(600.0), "10:00");
        assert_eq!(format_timecode(3599.0), "59:59");
        assert_eq!(format_timecode(3600.0), "01:00:00");
        assert_eq!(format_timecode(3661.5), "01:01:01");
        assert_eq!(format_timecode(-30.0), "00:00");
        assert_eq!(format_timecode(f32::NAN), "00:00");
    }

    #[test]
    fn choose_tick_step_sec_adapts_to_zoom() {
        approx(choose_tick_step_sec(80.0), 1.0);
        approx(choose_tick_step_sec(48.0), 1.0);
        approx(choose_tick_step_sec(47.0), 2.0);
        approx(choose_tick_step_sec(10.0), 5.0);
        approx(choose_tick_step_sec(1.0), 60.0);
        approx(choose_tick_step_sec(0.1), 600.0);
        // Invalid zoom falls back to second ticks.
        approx(choose_tick_step_sec(0.0), 1.0);
        approx(choose_tick_step_sec(f32::NAN), 1.0);
    }

    #[test]
    fn sanitize_px_per_sec_clamps_and_falls_back() {
        approx(sanitize_px_per_sec(80.0), 80.0);
        approx(sanitize_px_per_sec(0.5), MIN_PX_PER_SEC);
        approx(sanitize_px_per_sec(5000.0), MAX_PX_PER_SEC);
        approx(sanitize_px_per_sec(0.0), DEFAULT_PX_PER_SEC);
        approx(sanitize_px_per_sec(-10.0), DEFAULT_PX_PER_SEC);
        approx(sanitize_px_per_sec(f32::NAN), DEFAULT_PX_PER_SEC);
        approx(sanitize_px_per_sec(f32::INFINITY), DEFAULT_PX_PER_SEC);
    }

    // -- duration / tracks / model ----------------------------------------

    #[test]
    fn effective_duration_sec_takes_declared_or_clip_max() {
        let clips = vec![clip(0, 2.0, 4.0), clip(1, 10.0, 2.5)];
        approx(effective_duration_sec(30.0, &clips), 30.0);
        approx(effective_duration_sec(5.0, &clips), 12.5);
        approx(effective_duration_sec(0.0, &clips), 12.5);
        approx(effective_duration_sec(-1.0, &[]), 0.0);
        approx(effective_duration_sec(f32::NAN, &[]), 0.0);
    }

    #[test]
    fn track_count_derives_from_clips_with_one_empty_row() {
        assert_eq!(track_count(&[]), 1);
        assert_eq!(track_count(&[clip(0, 0.0, 1.0)]), 1);
        assert_eq!(track_count(&[clip(0, 0.0, 1.0), clip(2, 0.0, 1.0)]), 3);
    }

    #[test]
    fn clip_new_sanitizes_and_end_contains_account_for_duration() {
        let normal = clip(1, 2.0, 3.0);
        approx(normal.end_sec(), 5.0);
        assert!(normal.contains_sec(2.0));
        assert!(normal.contains_sec(4.999));
        assert!(!normal.contains_sec(5.0));
        assert!(!normal.contains_sec(1.999));

        let broken = TimelineClip::new(0, -5.0, f32::NAN, "x", Color32::BLACK);
        approx(broken.start_sec, 0.0);
        approx(broken.duration_sec, 0.0);
        approx(broken.end_sec(), 0.0);
    }

    // -- state ------------------------------------------------------------

    #[test]
    fn state_defaults_and_seek_clamping() {
        let mut state = TimelineState::default();
        approx(state.px_per_sec, DEFAULT_PX_PER_SEC);
        approx(state.playhead_sec, 0.0);
        approx(state.duration_sec, 0.0);
        assert_eq!(state.selected, None);
        assert!(!state.is_dragging());
        assert_eq!(state.dragging_clip(), None);

        // Unknown declared duration: only the lower clamp applies.
        state.seek_to(12.0);
        approx(state.playhead_sec, 12.0);
        state.seek_to(-1.0);
        approx(state.playhead_sec, 0.0);

        state.duration_sec = 10.0;
        state.seek_to(42.0);
        approx(state.playhead_sec, 10.0);
    }

    #[test]
    fn paint_helpers_pick_readable_colours() {
        assert_eq!(lighten(Color32::BLACK, 0.0), Color32::BLACK);
        assert_eq!(lighten(Color32::BLACK, 1.0), Color32::WHITE);
        assert_eq!(lighten(Color32::WHITE, 0.5), Color32::WHITE);
        // Bright fill -> dark text; dark fill -> light text.
        assert_eq!(text_color_for(Color32::from_rgb(240, 240, 240)), Color32::from_rgb(24, 24, 28));
        assert_eq!(text_color_for(Color32::from_rgb(20, 20, 60)), Color32::from_rgb(240, 240, 245));
    }
}
