//! Timeline widget prototype (T501, editing tools T524, waveform
//! strips T535): ruler with ticks/timecodes, track rows of coloured
//! clips, a playhead, click-to-seek, click-to-select, horizontal
//! drag-to-move with simple snapping, edge-drag trim, and
//! split/delete/duplicate editing, inside a horizontal
//! [`egui::ScrollArea`].
//!
//! Rendering is painter-based only (`egui::Painter` rects/lines/text);
//! there are no extra dependencies and the pixel/second math lives in
//! small pure helpers ([`x_at_sec`], [`sec_at_x`], [`seek_from_x`],
//! [`drag_delta_sec`], [`moved_start_sec`], [`snap_start_sec`],
//! [`trim_edge_at_x`], [`trim_left_start_sec`], [`trim_right_end_sec`],
//! [`split_at_playhead`], [`freeze_frame_at`], [`delete_selected`],
//! [`duplicate_selected`],
//! [`ripple_delete_at`], [`ripple_delete_selected`],
//! [`format_timecode`], [`choose_tick_step_sec`],
//! [`peaks_for_clip_range`], [`peak_bar_rects`]) that are unit-tested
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
//! [`timeline_ui`] takes `&mut [TimelineClip]` and applies drag moves
//! and trims to the slice live. [`timeline_ui_readonly`] takes the plain
//! `&[TimelineClip]` slice from the spec and *reports* moves/trims
//! through [`TimelineOutcome`] (`preview_move`/`preview_trim` while
//! dragging, `moved_clip`/`trimmed_clip` on release) without mutating
//! the clips; it still paints the dragged clip at its preview position,
//! so a readonly caller only has to apply the reported range to see
//! persistent movement. Length-changing edits (split/delete/duplicate)
//! cannot be applied to a slice: use [`timeline_ui_vec`], which takes
//! `&mut Vec<TimelineClip>`, applies moves/trims live, and applies any
//! requested split/delete/duplicate through the pure helpers, reporting
//! the affected index in the outcome. The slice/readonly variants still
//! detect the editing keys and report them as
//! `delete_requested`/`duplicate_requested`/`split_requested` for the
//! caller to apply with [`delete_selected`]/[`duplicate_selected`]/
//! [`split_at_playhead`].
//!
//! # Behaviour / limitations (prototype scope)
//!
//! - Ruler: minor ticks every second while zoomed in enough
//!   (`px_per_sec >= 10`), major ticks + `MM:SS`/`HH:MM:SS` labels at an
//!   adaptive step ([`choose_tick_step_sec`]) so labels stay readable
//!   when zoomed out. Clicking or dragging on the ruler seeks.
//! - Clips are painted per track row (`clip.track`, rows derived from
//!   the slice, at least one row). Clicking selects (white outline);
//!   dragging the body moves horizontally only (no track change, no
//!   collision handling for moves — overlapping clips can be created),
//!   while dragging within [`TRIM_EDGE_PX`] of the left/right edge
//!   trims that edge (minimum [`MIN_CLIP_DURATION_SEC`], clamped to the
//!   neighbouring clip on the same track). `Delete` deletes the
//!   selection, `Ctrl`/`Cmd+D` duplicates it and `Ctrl`/`Cmd+B` splits
//!   at the playhead, each only while the timeline canvas is hovered or
//!   focused and no text field wants keyboard input.
//! - A clip with `peaks: Some(..)` (see `TimelineClip::peaks`) also
//!   paints a waveform strip: dark mini-bars of the precomputed peaks
//!   stretched across the clip rect, on top of the clip fill and under
//!   the label/selection outline. This is an approximation — peaks are
//!   computed once for the whole clip, so trims/scrolling do not crop
//!   them (see [`peaks_for_clip_range`]).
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

use egui::{
    Align2, Color32, CursorIcon, FontId, Id, Key, Pos2, Rect, Rounding, Sense, Shape, Stroke, Ui,
    Vec2,
};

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
/// Width of the left/right trim grab zones at a clip's edges, in points.
pub const TRIM_EDGE_PX: f32 = 6.0;
/// Shortest duration a trim can produce, in seconds. Clips already
/// shorter than this keep their current duration as the floor, so a
/// trim never shrinks them further (see [`trim_left_start_sec`]).
pub const MIN_CLIP_DURATION_SEC: f32 = 0.1;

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
/// becomes `0.0`, and `peaks` starts as `None` (attach peaks with
/// [`TimelineClip::with_peaks`]).
///
/// This is a UI-side value type: it derives neither `Serialize` nor
/// `Deserialize` (unlike the project model in `model.rs`), so the
/// `peaks` field needs no serde skip/default handling.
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
    /// Precomputed waveform peaks for the whole clip, at full-clip
    /// resolution (one amplitude per bucket, e.g. produced by
    /// `crate::waveform::compute_peaks` on the decoded samples before
    /// the clip reaches the timeline — never computed on the fly while
    /// painting). `None` (the [`TimelineClip::new`] default) paints a
    /// solid clip; `Some(..)` paints mini-bars stretched across the
    /// clip rect (see [`peaks_for_clip_range`] for the approximation).
    /// Amplitudes are expected in `0.0..=1.0`; painting clamps them
    /// (non-finite values paint as silence), so out-of-range input is
    /// stored verbatim but never overflows the clip rect.
    pub peaks: Option<Vec<f32>>,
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
            peaks: None,
        }
    }

    /// Attach precomputed whole-clip waveform peaks (see the
    /// `peaks` field) and return the clip, for chaining off
    /// [`Self::new`]:
    /// `TimelineClip::new(..).with_peaks(waveform::compute_peaks(..))`.
    /// The signature of [`Self::new`] is unchanged, so existing callers
    /// (e.g. the media-pool conversion) keep compiling and simply get
    /// `peaks: None`. An empty vec is stored as `Some(empty)`, which
    /// paints exactly like `None`.
    pub fn with_peaks(mut self, peaks: Vec<f32>) -> Self {
        self.peaks = Some(peaks);
        self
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

/// Which part of a clip a drag is moving: the body (move) or one edge
/// (trim). Decided once at drag start from [`trim_edge_at_x`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    Move,
    TrimLeft,
    TrimRight,
}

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
    /// Clip duration when the drag started (`end - start` anchor for
    /// trims; unchanged by moves).
    original_duration_sec: f32,
    /// Current snapped/clamped start the clip is being dragged to.
    preview_start_sec: f32,
    /// Current trimmed duration (equals `original_duration_sec` for
    /// moves).
    preview_duration_sec: f32,
    /// Move vs. edge-trim for this drag.
    mode: DragMode,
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

/// A clip trim reported by the widget: clip `clip_index` should span
/// `[start_sec, start_sec + duration_sec)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipTrim {
    pub clip_index: usize,
    pub start_sec: f32,
    pub duration_sec: f32,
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
    /// Live trim range while an edge is being dragged. With
    /// [`timeline_ui`]/[`timeline_ui_vec`] it is already applied.
    pub preview_trim: Option<ClipTrim>,
    /// Final range of a clip whose trim drag ended this frame. With
    /// [`timeline_ui`]/[`timeline_ui_vec`] it is already applied.
    pub trimmed_clip: Option<ClipTrim>,
    /// `Delete` was pressed while the canvas was hovered/focused with a
    /// clip selected. [`timeline_ui_vec`] has already applied it via
    /// [`delete_selected`]; slice/readonly callers apply it themselves.
    pub delete_requested: bool,
    /// `Ctrl`/`Cmd+D` was pressed (same conditions as
    /// `delete_requested`). Applied by [`timeline_ui_vec`] via
    /// [`duplicate_selected`] (see `duplicated_clip`).
    pub duplicate_requested: bool,
    /// `Ctrl`/`Cmd+B` was pressed (same conditions, but no selection is
    /// required). Applied by [`timeline_ui_vec`] via
    /// [`split_at_playhead`] (see `split_clip`).
    pub split_requested: bool,
    /// Index removed by an applied delete this frame
    /// ([`timeline_ui_vec`] only; `None` for slice/readonly variants).
    pub deleted_clip: Option<usize>,
    /// Index of the copy inserted by an applied duplicate this frame
    /// ([`timeline_ui_vec`] only; also the new selection).
    pub duplicated_clip: Option<usize>,
    /// Index of the first piece produced by an applied split this
    /// frame ([`timeline_ui_vec`] only; the second piece is at
    /// `split_clip + 1`). `None` also when the playhead was not
    /// strictly inside any clip and the split was a no-op.
    pub split_clip: Option<usize>,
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

// ---------------------------------------------------------------------------
// Editing operations (pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Which edge of a clip a pointer x-position is over, for trim grabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimEdge {
    /// Within [`TRIM_EDGE_PX`] of the clip's left edge: resize the start.
    Left,
    /// Within [`TRIM_EDGE_PX`] of the clip's right edge: resize the end.
    Right,
}

/// Trim edge under `pointer_x` for a clip painted between `clip_min_x`
/// and `clip_max_x`: `Some(TrimEdge::Left)` within [`TRIM_EDGE_PX`] of
/// the left edge, `Some(TrimEdge::Right)` within that distance of the
/// right edge, otherwise `None`. Left wins for clips narrower than two
/// edge zones. Non-finite inputs and empty/inverted rects yield `None`;
/// a pointer outside the rect is never an edge.
pub fn trim_edge_at_x(pointer_x: f32, clip_min_x: f32, clip_max_x: f32) -> Option<TrimEdge> {
    if !pointer_x.is_finite()
        || !clip_min_x.is_finite()
        || !clip_max_x.is_finite()
        || clip_max_x <= clip_min_x
    {
        return None;
    }
    if pointer_x >= clip_min_x && pointer_x <= clip_min_x + TRIM_EDGE_PX {
        Some(TrimEdge::Left)
    } else if pointer_x <= clip_max_x && pointer_x >= clip_max_x - TRIM_EDGE_PX {
        Some(TrimEdge::Right)
    } else {
        None
    }
}

/// End of the nearest preceding clip on the same track (the largest
/// same-track end at or before this clip's start), if any. Overlapping
/// clips that end after this clip's start are ignored — this is the
/// simple no-overlap clamp the trim helpers use.
fn previous_same_track_end_sec(clips: &[TimelineClip], clip_index: usize) -> Option<f32> {
    let target = clips.get(clip_index)?;
    let start = sanitize_non_negative(target.start_sec);
    let mut previous: Option<f32> = None;
    for (index, clip) in clips.iter().enumerate() {
        if index == clip_index || clip.track != target.track {
            continue;
        }
        let end = sanitize_non_negative(clip.end_sec());
        if end <= start {
            previous = Some(previous.map_or(end, |current| current.max(end)));
        }
    }
    previous
}

/// Start of the nearest following clip on the same track (the smallest
/// same-track start at or after this clip's end), if any.
fn next_same_track_start_sec(clips: &[TimelineClip], clip_index: usize) -> Option<f32> {
    let target = clips.get(clip_index)?;
    let end = sanitize_non_negative(target.end_sec());
    let mut next: Option<f32> = None;
    for (index, clip) in clips.iter().enumerate() {
        if index == clip_index || clip.track != target.track {
            continue;
        }
        let start = sanitize_non_negative(clip.start_sec);
        if start >= end {
            next = Some(next.map_or(start, |current| current.min(start)));
        }
    }
    next
}

/// Duration floor for trims of `clip`: [`MIN_CLIP_DURATION_SEC`], or the
/// clip's own duration when it is already shorter (so trimming never
/// shrinks a sub-minimum clip further).
fn trim_min_duration_sec(clip: &TimelineClip) -> f32 {
    MIN_CLIP_DURATION_SEC.min(sanitize_non_negative(clip.duration_sec))
}

/// New start for a left-edge trim of `clips[clip_index]` dragged to
/// `desired_start_sec` (the clip's end stays fixed, so the result is
/// the new start; subtract from the end to get the new duration).
/// Clamped below by the previous same-track clip's end (or `0.0`) and
/// above by `end - MIN_CLIP_DURATION_SEC`. In a degenerate gap next to
/// a neighbour smaller than the minimum duration the minimum duration
/// wins (the neighbour bound is applied first). A non-finite desired
/// start leaves the clip unchanged; an out-of-range index yields `None`.
pub fn trim_left_start_sec(
    clips: &[TimelineClip],
    clip_index: usize,
    desired_start_sec: f32,
) -> Option<f32> {
    let clip = clips.get(clip_index)?;
    if !desired_start_sec.is_finite() {
        return Some(sanitize_non_negative(clip.start_sec));
    }
    let end_sec = sanitize_non_negative(clip.end_sec());
    let previous_end = previous_same_track_end_sec(clips, clip_index).unwrap_or(0.0);
    let mut start = sanitize_non_negative(desired_start_sec);
    start = start.min(end_sec);
    start = start.max(previous_end);
    start = start.min((end_sec - trim_min_duration_sec(clip)).max(0.0));
    Some(start)
}

/// New end for a right-edge trim of `clips[clip_index]` dragged to
/// `desired_end_sec` (the clip's start stays fixed). Clamped above by
/// the next same-track clip's start, and by `timeline_duration_sec`
/// when finite/positive (`0.0` means unbounded), and below by
/// `start + MIN_CLIP_DURATION_SEC`. As in [`trim_left_start_sec`] the
/// minimum duration wins in a degenerate sub-minimum neighbour gap. A
/// non-finite desired end leaves the clip unchanged; an out-of-range
/// index yields `None`.
pub fn trim_right_end_sec(
    clips: &[TimelineClip],
    clip_index: usize,
    desired_end_sec: f32,
    timeline_duration_sec: f32,
) -> Option<f32> {
    let clip = clips.get(clip_index)?;
    if !desired_end_sec.is_finite() {
        return Some(sanitize_non_negative(clip.end_sec()));
    }
    let start_sec = sanitize_non_negative(clip.start_sec);
    let min_end = start_sec + trim_min_duration_sec(clip);
    let mut end = sanitize_non_negative(desired_end_sec);
    end = end.max(min_end);
    if let Some(next_start) = next_same_track_start_sec(clips, clip_index) {
        end = end.min(next_start);
    }
    if timeline_duration_sec.is_finite() && timeline_duration_sec > 0.0 {
        end = end.min(timeline_duration_sec);
    }
    end = end.max(min_end);
    Some(end)
}

/// Label for the right-hand piece of a split: `"Intro"` becomes
/// `"Intro (2)"`; an empty label stays empty (nothing is painted for
/// empty labels anyway).
fn derived_split_label(label: &str) -> String {
    if label.is_empty() {
        String::new()
    } else {
        format!("{label} (2)")
    }
}

/// Label for a duplicate: `"Intro"` becomes `"Intro copy"`; an empty
/// label stays empty.
fn derived_copy_label(label: &str) -> String {
    if label.is_empty() {
        String::new()
    } else {
        format!("{label} copy")
    }
}

/// Label for a freeze-frame held copy: `"Intro"` becomes
/// `"Intro (freeze)"`; an empty label becomes bare `"(freeze)"` so the
/// held copy stays identifiable.
fn derived_freeze_label(label: &str) -> String {
    if label.is_empty() {
        "(freeze)".to_string()
    } else {
        format!("{label} (freeze)")
    }
}

/// Index of the first clip strictly containing `playhead_sec`
/// (`start < playhead < end`), if any. Non-finite playheads contain
/// nothing; edges/boundaries are not "strictly inside" (see
/// [`split_at_playhead`]).
fn index_strictly_containing(clips: &[TimelineClip], playhead_sec: f32) -> Option<usize> {
    if !playhead_sec.is_finite() {
        return None;
    }
    let playhead = sanitize_non_negative(playhead_sec);
    clips.iter().position(|clip| {
        playhead > sanitize_non_negative(clip.start_sec)
            && playhead < sanitize_non_negative(clip.end_sec())
    })
}

/// Split the first clip that strictly contains `playhead_sec` into two
/// same-track clips at the playhead: the original keeps its index,
/// start, track, colour, label and peaks with a shortened duration, and
/// a new clip (derived label, see `derived_split_label`) is inserted
/// right after it covering `[playhead_sec, original_end)`. Both pieces
/// keep a copy of the original peaks (the whole-clip-stretched
/// approximation of [`peaks_for_clip_range`]; neither piece is
/// re-bucketed). Returns `true` if a split happened.
///
/// No-ops (return `false`, slice unchanged) when the playhead is
/// non-finite, exactly on a clip edge/boundary between neighbours, or
/// outside every clip. When several clips contain the playhead
/// (overlapping clips from drag moves, or different tracks) only the
/// first in slice order splits. There is no state/selection parameter:
/// an existing selection index still points at the first piece.
pub fn split_at_playhead(clips: &mut Vec<TimelineClip>, playhead_sec: f32) -> bool {
    let Some(index) = index_strictly_containing(clips, playhead_sec) else {
        return false;
    };
    let playhead = sanitize_non_negative(playhead_sec);
    let original = clips[index].clone();
    let start_sec = sanitize_non_negative(original.start_sec);
    let end_sec = sanitize_non_negative(original.end_sec());
    let mut right_piece = TimelineClip::new(
        original.track,
        playhead,
        end_sec - playhead,
        derived_split_label(&original.label),
        original.color,
    );
    // `new` defaults peaks to None; the right piece keeps the original
    // clip's peaks verbatim (`None` stays `None`). The left piece keeps
    // its peaks untouched in `clips[index]`.
    right_piece.peaks = original.peaks.clone();
    clips[index].duration_sec = playhead - start_sec;
    clips.insert(index + 1, right_piece);
    true
}

/// Freeze-frame `clips[clip_idx]` at `at_sec`: insert a held copy of the
/// clip lasting `hold_sec` seconds and return `true`. The held copy
/// starts at `at_sec`, keeps the clip's track/colour/peaks, and is
/// labelled with the `"(freeze)"` suffix (see `derived_freeze_label`).
///
/// In the middle of the clip (`start < at_sec < end`) this mirrors
/// [`split_at_playhead`] targeted at `clip_idx` (that helper splits the
/// first clip containing a playhead, so it cannot be reused directly
/// here): the original keeps its index/start/track/colour/label/peaks
/// shortened to end at `at_sec`, the freeze copy is inserted after it,
/// and the remainder keeps the derived split label (see
/// `derived_split_label`) with its duration preserved but shifted later
/// by `hold_sec`, so the three pieces are contiguous and the clip's end
/// moves out by `hold_sec`. At the clip's edges no zero-duration piece
/// is produced: `at_sec == start` inserts the freeze at the clip's
/// index and shifts the (otherwise unchanged) clip later by `hold_sec`,
/// and `at_sec == end` leaves the clip unchanged and appends the freeze
/// right after it.
///
/// Only the frozen clip's remainder shifts: later clips are neither
/// rippled nor collision-checked (as with [`duplicate_selected`]), so a
/// caller wanting a full insert-edit ripple shifts them itself. There
/// is no state/selection parameter: at the start edge the freeze copy
/// takes `clip_idx` (the original moves to `clip_idx + 1`); in the
/// middle/at the end an existing selection index still points at the
/// first piece.
///
/// No-ops (return `false`, slice unchanged) when `clip_idx` is out of
/// range, the clip has zero (sanitized) duration, `at_sec` is
/// non-finite or outside `[start_sec, end_sec]`, or `hold_sec` is
/// non-finite or `<= 0.0`.
pub fn freeze_frame_at(
    clips: &mut Vec<TimelineClip>,
    clip_idx: usize,
    at_sec: f32,
    hold_sec: f32,
) -> bool {
    if !at_sec.is_finite() {
        return false;
    }
    let hold_sec = sanitize_non_negative(hold_sec);
    if hold_sec <= 0.0 {
        return false;
    }
    let Some(original) = clips.get(clip_idx).cloned() else {
        return false;
    };
    let start_sec = sanitize_non_negative(original.start_sec);
    let end_sec = sanitize_non_negative(original.end_sec());
    if end_sec <= start_sec || at_sec < start_sec || at_sec > end_sec {
        return false;
    }
    // The remainder resumes (and the clip ends) `hold_sec` later; a hold
    // so large that this overflows `f32` would corrupt the shifted
    // start via `TimelineClip::new` sanitization, so refuse it.
    let resume_sec = at_sec + hold_sec;
    if !resume_sec.is_finite() {
        return false;
    }

    let mut freeze = TimelineClip::new(
        original.track,
        at_sec,
        hold_sec,
        derived_freeze_label(&original.label),
        original.color,
    );
    // `new` defaults peaks to None; the held copy keeps the original
    // clip's peaks verbatim (`None` stays `None`), as in a split.
    freeze.peaks = original.peaks.clone();

    if at_sec == end_sec {
        // End edge: no right piece to split off; the freeze simply
        // extends the clip by `hold_sec`.
        clips.insert(clip_idx + 1, freeze);
        return true;
    }
    if at_sec == start_sec {
        // Start edge: hold the first frame before the clip plays; the
        // clip itself is unchanged apart from starting `hold_sec` later.
        clips[clip_idx].start_sec = start_sec + hold_sec;
        clips.insert(clip_idx, freeze);
        return true;
    }

    // Middle: split at `at_sec` (split_at_playhead-style code targeted
    // at `clip_idx`), shifting the remainder out by the hold.
    let mut right_piece = TimelineClip::new(
        original.track,
        resume_sec,
        end_sec - at_sec,
        derived_split_label(&original.label),
        original.color,
    );
    right_piece.peaks = original.peaks.clone();
    clips[clip_idx].duration_sec = at_sec - start_sec;
    clips.insert(clip_idx + 1, freeze);
    clips.insert(clip_idx + 2, right_piece);
    true
}

/// Keep an in-progress drag pointing at the same clip after the clip at
/// `removed_index` is taken out (dropping the drag if it was that clip).
fn adjust_drag_after_remove(state: &mut TimelineState, removed_index: usize) {
    if let Some(mut drag) = state.drag {
        if drag.clip_index == removed_index {
            state.drag = None;
        } else if drag.clip_index > removed_index {
            drag.clip_index -= 1;
            state.drag = Some(drag);
        }
    }
}

/// Keep an in-progress drag pointing at the same clip after a clip is
/// inserted at `inserted_index`.
fn adjust_drag_after_insert(state: &mut TimelineState, inserted_index: usize) {
    if let Some(mut drag) = state.drag {
        if drag.clip_index >= inserted_index {
            drag.clip_index += 1;
            state.drag = Some(drag);
        }
    }
}

/// Remove the selected clip from `clips` and clear the selection,
/// leaving a gap (later clips do not ripple). Returns `true` if a clip
/// was removed. With no selection this is a no-op; a stale selection
/// past the end of the slice is cleared and also returns `false`. An
/// in-progress drag is dropped if it was dragging the removed clip, or
/// shifted to keep pointing at the same clip otherwise.
pub fn delete_selected(state: &mut TimelineState, clips: &mut Vec<TimelineClip>) -> bool {
    let Some(index) = state.selected else {
        return false;
    };
    if index >= clips.len() {
        state.selected = None;
        return false;
    }
    clips.remove(index);
    state.selected = None;
    adjust_drag_after_remove(state, index);
    true
}

/// Ripple-delete the clip at global slice index `idx` in `clips`:
/// remove it and shift every following clip on the same track left by
/// the removed clip's duration, closing the gap it leaves. Returns
/// `true` if a clip was removed.
///
/// `track` must match `clips[idx].track`; a mismatch (or an
/// out-of-range `idx`) is a no-op returning `false`. "Following" is
/// temporal, not slice position: same-track clips starting at or
/// after the removed clip's end shift, while preceding clips and
/// clips on other tracks are untouched, so slice order does not
/// matter. Shifting is by exactly the removed duration (an existing
/// gap before a follower shrinks by that much but is not snapped
/// shut), clamped to `>= 0.0`. Clips shift in place, so their
/// label, colour and `peaks` are carried along verbatim (peaks are
/// not re-bucketed, matching the [`split_at_playhead`] and
/// [`duplicate_selected`] approximation).
pub fn ripple_delete_at(clips: &mut Vec<TimelineClip>, track: usize, idx: usize) -> bool {
    let (duration_sec, removed_end_sec) = {
        let Some(removed) = clips.get(idx) else {
            return false;
        };
        if removed.track != track {
            return false;
        }
        (
            sanitize_non_negative(removed.duration_sec),
            sanitize_non_negative(removed.end_sec()),
        )
    };
    clips.remove(idx);
    for clip in clips.iter_mut() {
        if clip.track != track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec);
        if start_sec >= removed_end_sec {
            // In-place shift: label, colour and peaks carry along.
            clip.start_sec = sanitize_non_negative(start_sec - duration_sec);
        }
    }
    true
}

/// Ripple-delete the selected clip (see [`ripple_delete_at`]):
/// remove it, shift following same-track clips left by its duration
/// (their `peaks` are carried along), and clear the selection.
/// Returns `true` if a clip was removed. With no selection this is a
/// no-op; a stale selection past the end of the slice is cleared and
/// also returns `false`. An in-progress drag is dropped if it was
/// dragging the removed clip, shifted to keep pointing at the same
/// clip otherwise, and — when that clip itself ripples left — its
/// drag anchors shift by the same amount.
pub fn ripple_delete_selected(state: &mut TimelineState, clips: &mut Vec<TimelineClip>) -> bool {
    let Some(index) = state.selected else {
        return false;
    };
    let Some(removed) = clips.get(index).cloned() else {
        state.selected = None;
        return false;
    };
    let duration_sec = sanitize_non_negative(removed.duration_sec);
    let removed_end_sec = sanitize_non_negative(removed.end_sec());
    // Capture before removal reindexes the slice: is an active drag
    // sitting on a clip that is about to ripple left?
    let drag_will_shift = state.drag.is_some_and(|drag| {
        drag.clip_index != index
            && clips.get(drag.clip_index).is_some_and(|clip| {
                clip.track == removed.track
                    && sanitize_non_negative(clip.start_sec) >= removed_end_sec
            })
    });
    if !ripple_delete_at(clips, removed.track, index) {
        state.selected = None;
        return false;
    }
    state.selected = None;
    adjust_drag_after_remove(state, index);
    if drag_will_shift {
        if let Some(drag) = state.drag.as_mut() {
            drag.original_start_sec =
                sanitize_non_negative(drag.original_start_sec - duration_sec);
            drag.preview_start_sec =
                sanitize_non_negative(drag.preview_start_sec - duration_sec);
        }
    }
    true
}

/// Duplicate the selected clip: insert a same-track copy (same colour,
/// peaks and duration, derived `"… copy"` label) starting where the
/// original ends, select the copy, and return its index. The copy is
/// not collision-checked against following neighbours on the track, in
/// keeping with drag moves. Returns `None` (and clears a stale
/// selection) when nothing valid is selected.
pub fn duplicate_selected(
    state: &mut TimelineState,
    clips: &mut Vec<TimelineClip>,
) -> Option<usize> {
    let index = state.selected?;
    let Some(original) = clips.get(index).cloned() else {
        state.selected = None;
        return None;
    };
    let mut copy = TimelineClip::new(
        original.track,
        original.end_sec(),
        original.duration_sec,
        derived_copy_label(&original.label),
        original.color,
    );
    // `new` defaults peaks to None; the copy keeps the original's peaks
    // verbatim (`None` stays `None`).
    copy.peaks = original.peaks.clone();
    let new_index = index + 1;
    clips.insert(new_index, copy);
    adjust_drag_after_insert(state, new_index);
    state.selected = Some(new_index);
    Some(new_index)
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
// Waveform strips (pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Inset (points) between a clip rect's edge and its waveform strip on
/// every side.
pub const PEAK_STRIP_INSET_PX: f32 = 3.0;

/// Peaks to paint for a clip that starts at `clip_start_sec`, spans
/// `clip_duration_sec`, and is viewed over
/// `[view_start_sec, view_end_sec)`.
///
/// Approximation (intentional): returns *all* of `peaks`, unchanged.
/// Peaks are precomputed once for the whole clip (see the `peaks`
/// field on [`TimelineClip`]) and a clip stores no source in/out points
/// or decode-time duration, so there is nothing truthful to crop by:
/// a trimmed or partially scrolled clip still paints every peak
/// stretched across its painted rect (see [`peak_bar_rects`]) rather
/// than the slice that is actually audible/visible. The range
/// parameters are carried now so a future source-offset-aware clip can
/// crop here without changing callers; today they are unused.
pub fn peaks_for_clip_range<'a>(
    peaks: &'a [f32],
    _clip_start_sec: f32,
    _clip_duration_sec: f32,
    _view_start_sec: f32,
    _view_end_sec: f32,
) -> &'a [f32] {
    peaks
}

/// Bar rects for `peaks` painted inside `clip_rect`: one vertically
/// centred bar per peak, slots spanning the rect width (minus
/// [`PEAK_STRIP_INSET_PX`] on every side), mirroring
/// `crate::waveform::render_waveform` (bars take 75% of their slot).
///
/// Amplitudes are taken by absolute value and clamped to `0.0..=1.0`
/// (non-finite paints as silence), a non-zero peak gets at least a
/// 1pt-tall bar so quiet audio stays visible, and silent peaks get no
/// rect at all. An empty slice or a degenerate/non-finite rect yields
/// an empty vec.
pub fn peak_bar_rects(peaks: &[f32], clip_rect: Rect) -> Vec<Rect> {
    if peaks.is_empty()
        || !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
    {
        return Vec::new();
    }
    let inner = Rect::from_min_max(
        Pos2::new(
            clip_rect.min.x + PEAK_STRIP_INSET_PX,
            clip_rect.min.y + PEAK_STRIP_INSET_PX,
        ),
        Pos2::new(
            clip_rect.max.x - PEAK_STRIP_INSET_PX,
            clip_rect.max.y - PEAK_STRIP_INSET_PX,
        ),
    );
    if inner.width() <= 0.0 || inner.height() <= 0.0 {
        return Vec::new();
    }
    let slot_width = inner.width() / peaks.len() as f32;
    // Bars take 75% of their slot, leaving a 25% gutter between buckets
    // (same proportion as `waveform::render_waveform`).
    let bar_width = (slot_width * 0.75).min(slot_width);
    if bar_width <= 0.0 {
        return Vec::new();
    }
    let center_y = inner.center().y;
    let mut rects = Vec::with_capacity(peaks.len());
    for (index, &peak) in peaks.iter().enumerate() {
        let amplitude = if peak.is_finite() {
            peak.abs().clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut bar_height = amplitude * inner.height();
        if amplitude > 0.0 && bar_height < 1.0 {
            bar_height = 1.0.min(inner.height());
        }
        if bar_height <= 0.0 {
            continue;
        }
        let x = inner.min.x + index as f32 * slot_width + (slot_width - bar_width) / 2.0;
        rects.push(Rect::from_min_size(
            Pos2::new(x, center_y - bar_height / 2.0),
            Vec2::new(bar_width, bar_height),
        ));
    }
    rects
}

// ---------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------

/// Apply the outcome's live move/trim reports to a clips slice (the
/// length-preserving edits shared by [`timeline_ui`] and
/// [`timeline_ui_vec`]). Preview and final reports carry the same
/// values on the release frame, so applying both is idempotent.
fn apply_move_and_trim(clips: &mut [TimelineClip], outcome: &TimelineOutcome) {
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
    if let Some(trim) = outcome.preview_trim {
        if let Some(clip) = clips.get_mut(trim.clip_index) {
            clip.start_sec = trim.start_sec;
            clip.duration_sec = trim.duration_sec;
        }
    }
    if let Some(trim) = outcome.trimmed_clip {
        if let Some(clip) = clips.get_mut(trim.clip_index) {
            clip.start_sec = trim.start_sec;
            clip.duration_sec = trim.duration_sec;
        }
    }
}

/// Show the timeline, mutating `clips` in place: ruler seeks update
/// `state.playhead_sec`, clicks update `state.selected`, and clip drags
/// (moves and edge trims) update the slice live (also reported in the
/// outcome). Split/delete/duplicate cannot change a slice's length, so
/// this variant only *reports* them (`delete_requested` etc. in the
/// outcome) — use [`timeline_ui_vec`] to have them applied.
pub fn timeline_ui(
    ui: &mut Ui,
    state: &mut TimelineState,
    clips: &mut [TimelineClip],
) -> TimelineOutcome {
    let outcome = timeline_ui_readonly(ui, state, clips);
    apply_move_and_trim(clips, &outcome);
    outcome
}

/// Show the timeline over a `Vec` of clips, applying every edit live:
/// moves/trims like [`timeline_ui`], plus a requested delete
/// (`Delete`), duplicate (`Ctrl`/`Cmd+D`) or split at the playhead
/// (`Ctrl`/`Cmd+B`, no selection required) via [`delete_selected`] /
/// [`duplicate_selected`] / [`split_at_playhead`]. The applied index (if
/// any) is reported as `deleted_clip` / `duplicated_clip` / `split_clip`
/// and `selected`/`selection_changed` reflect the post-edit state.
/// This is the entry point to prefer for editing; it needs `Vec`
/// because split/duplicate insert and delete removes.
pub fn timeline_ui_vec(
    ui: &mut Ui,
    state: &mut TimelineState,
    clips: &mut Vec<TimelineClip>,
) -> TimelineOutcome {
    let previous_selection = state.selected;
    let mut outcome = timeline_ui_readonly(ui, state, clips);
    apply_move_and_trim(clips, &outcome);

    if outcome.delete_requested {
        let removed_index = state.selected;
        if delete_selected(state, clips) {
            outcome.deleted_clip = removed_index;
        }
    }
    if outcome.duplicate_requested {
        outcome.duplicated_clip = duplicate_selected(state, clips);
    }
    if outcome.split_requested {
        let playhead = state.playhead_sec;
        // Locate the piece about to split first so the outcome can name
        // it; split_at_playhead itself returns only whether it split.
        let split_index = index_strictly_containing(clips, playhead);
        if split_at_playhead(clips, playhead) {
            outcome.split_clip = split_index;
        }
    }

    outcome.selected = state.selected;
    outcome.selection_changed = outcome.selected != previous_selection;
    outcome
}

/// Show the timeline over a plain `&[TimelineClip]` slice (the spec'd
/// signature): seeks and selection are written into `state`, drags are
/// painted at their preview position/range and reported via
/// [`TimelineOutcome::preview_move`] / [`TimelineOutcome::moved_clip`]
/// and [`TimelineOutcome::preview_trim`] / [`TimelineOutcome::trimmed_clip`]
/// for the caller to apply. Split/delete/duplicate keys are likewise
/// only reported (`*_requested` flags) — see [`timeline_ui_vec`] for a
/// `Vec`-based variant that applies them.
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
        let (canvas, canvas_response) =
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
        let clip_pixel_rect = |start_sec: f32, duration_sec: f32, clip: &TimelineClip| {
            let x0 = x_at_sec(start_sec, origin_x, px_per_sec);
            let x1 = x_at_sec(start_sec + duration_sec, origin_x, px_per_sec).max(x0 + 2.0);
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

        // ---- interaction: clips (select + drag move / edge trim) ----
        // Painted ranges for this frame, after interaction. A drag
        // that ended this frame is recorded here so the release frame
        // still paints the clip at its final range.
        let mut paint_ranges: Vec<Option<(f32, f32)>> = vec![None; clips.len()];
        for (index, clip) in clips.iter().enumerate() {
            let (rect_start, rect_duration) = match state.drag {
                Some(drag) if drag.clip_index == index => {
                    (drag.preview_start_sec, drag.preview_duration_sec)
                }
                _ => (clip.start_sec, clip.duration_sec),
            };
            let clip_rect = clip_pixel_rect(rect_start, rect_duration, clip);
            // Edge grab zones are judged on the rect painted this frame;
            // once a trim drag starts its mode is latched in `ClipDrag`,
            // so the moving edge does not need re-detection mid-drag.
            // While any drag is active only an active trim keeps the
            // resize cursor (a move in progress must not flip it).
            let active_trim = matches!(
                state.drag,
                Some(drag) if drag.clip_index == index && drag.mode != DragMode::Move
            );
            let hovered_edge = if state.drag.is_none() {
                ui.input(|input| input.pointer.interact_pos())
                    .and_then(|pos| trim_edge_at_x(pos.x, clip_rect.min.x, clip_rect.max.x))
            } else {
                None
            };
            if active_trim || hovered_edge.is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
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
                        original_duration_sec: clip.duration_sec,
                        preview_start_sec: clip.start_sec,
                        preview_duration_sec: clip.duration_sec,
                        mode: match hovered_edge {
                            Some(TrimEdge::Left) => DragMode::TrimLeft,
                            Some(TrimEdge::Right) => DragMode::TrimRight,
                            None => DragMode::Move,
                        },
                    });
                }
            }
            let dragging_this = state
                .drag
                .is_some() && state.drag.map(|drag| drag.clip_index) == Some(index);
            if dragging_this && response.dragged() {
                if let Some(sec) = pointer_sec(ui) {
                    let drag = state.drag.expect("checked is_some above");
                    let original_end_sec =
                        drag.original_start_sec + drag.original_duration_sec;
                    let delta_sec = sec - drag.grab_pointer_sec;
                    match drag.mode {
                        DragMode::Move => {
                            let desired = drag.original_start_sec + delta_sec;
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
                            paint_ranges[index] = Some((preview, drag.original_duration_sec));
                        }
                        DragMode::TrimLeft => {
                            let desired_start = drag.original_start_sec + delta_sec;
                            let new_start =
                                trim_left_start_sec(clips, index, desired_start)
                                    .unwrap_or(drag.original_start_sec);
                            let new_duration = (original_end_sec - new_start).max(0.0);
                            if let Some(active) = state.drag.as_mut() {
                                active.preview_start_sec = new_start;
                                active.preview_duration_sec = new_duration;
                            }
                            outcome.preview_trim = Some(ClipTrim {
                                clip_index: index,
                                start_sec: new_start,
                                duration_sec: new_duration,
                            });
                            paint_ranges[index] = Some((new_start, new_duration));
                        }
                        DragMode::TrimRight => {
                            let desired_end = original_end_sec + delta_sec;
                            let new_end = trim_right_end_sec(
                                clips,
                                index,
                                desired_end,
                                content_duration,
                            )
                            .unwrap_or(original_end_sec);
                            let new_duration =
                                (new_end - drag.original_start_sec).max(0.0);
                            if let Some(active) = state.drag.as_mut() {
                                active.preview_start_sec = drag.original_start_sec;
                                active.preview_duration_sec = new_duration;
                            }
                            outcome.preview_trim = Some(ClipTrim {
                                clip_index: index,
                                start_sec: drag.original_start_sec,
                                duration_sec: new_duration,
                            });
                            paint_ranges[index] =
                                Some((drag.original_start_sec, new_duration));
                        }
                    }
                }
            }
            if dragging_this && response.drag_stopped() {
                let finished = state.drag.take().expect("checked is_some above");
                match finished.mode {
                    DragMode::Move => {
                        let start_sec = outcome
                            .preview_move
                            .filter(|mv| mv.clip_index == index)
                            .map(|mv| mv.start_sec)
                            .unwrap_or(finished.preview_start_sec);
                        outcome.moved_clip = Some(ClipMove {
                            clip_index: index,
                            start_sec,
                        });
                        paint_ranges[index] = Some((start_sec, finished.original_duration_sec));
                    }
                    DragMode::TrimLeft | DragMode::TrimRight => {
                        let trim = outcome
                            .preview_trim
                            .filter(|trim| trim.clip_index == index)
                            .unwrap_or(ClipTrim {
                                clip_index: index,
                                start_sec: finished.preview_start_sec,
                                duration_sec: finished.preview_duration_sec,
                            });
                        outcome.trimmed_clip = Some(trim);
                        paint_ranges[index] = Some((trim.start_sec, trim.duration_sec));
                    }
                }
            }
            if let Some(active) = state.drag {
                if active.clip_index == index {
                    paint_ranges[index] =
                        Some((active.preview_start_sec, active.preview_duration_sec));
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

        // ---- interaction: editing keys (delete / duplicate / split) ----
        // Only while the canvas is hovered or focused, and never while a
        // text field wants keyboard input (so `Delete` still edits text
        // elsewhere). At most one request fires per frame, in
        // delete > duplicate > split order. This readonly variant only
        // reports them; `timeline_ui_vec` applies them to its `Vec`.
        let canvas_active = canvas_response.hovered() || canvas_response.has_focus();
        if canvas_active && !ui.ctx().wants_keyboard_input() {
            let (delete_pressed, duplicate_pressed, split_pressed) = ui.input(|input| {
                let modifiers = &input.modifiers;
                let cmd = modifiers.ctrl || modifiers.command || modifiers.mac_cmd;
                (
                    !cmd && !modifiers.alt && input.key_pressed(Key::Delete),
                    cmd && !modifiers.alt && input.key_pressed(Key::D),
                    cmd && !modifiers.alt && input.key_pressed(Key::B),
                )
            });
            if delete_pressed && state.selected.is_some() {
                outcome.delete_requested = true;
            } else if duplicate_pressed && state.selected.is_some() {
                outcome.duplicate_requested = true;
            } else if split_pressed {
                outcome.split_requested = true;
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
            let (start_sec, duration_sec) =
                paint_ranges[index].unwrap_or((clip.start_sec, clip.duration_sec));
            let rect = clip_pixel_rect(start_sec, duration_sec, clip);
            let is_selected = state.selected == Some(index);
            let fill = if is_selected {
                lighten(clip.color, 0.18)
            } else {
                clip.color
            };
            painter.rect_filled(rect, Rounding::same(3.0), fill);
            // Waveform strip (T535): dark mini-bars on the clip fill,
            // under the outline and label painted below. Peaks are
            // precomputed on the clip; painting never decodes audio.
            if let Some(peaks) = clip.peaks.as_deref() {
                let visible_peaks = peaks_for_clip_range(
                    peaks,
                    start_sec,
                    duration_sec,
                    start_sec,
                    start_sec + duration_sec,
                );
                let bar_color = peak_bar_color_for(fill);
                for bar_rect in peak_bar_rects(visible_peaks, rect) {
                    painter.rect_filled(bar_rect, Rounding::ZERO, bar_color);
                }
            }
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
            if is_selected {
                // Trim grab-zone hints just inside both edges.
                let handle_stroke = Stroke::new(2.0, Color32::from_white_alpha(160));
                painter.line_segment(
                    [
                        Pos2::new(rect.min.x + 1.0, rect.min.y + 3.0),
                        Pos2::new(rect.min.x + 1.0, rect.max.y - 3.0),
                    ],
                    handle_stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(rect.max.x - 1.0, rect.min.y + 3.0),
                        Pos2::new(rect.max.x - 1.0, rect.max.y - 3.0),
                    ],
                    handle_stroke,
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

/// Blend `color` toward black by `amount` (0 = unchanged, 1 = black).
fn darken(color: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let blend = |channel: u8| (channel as f32 * (1.0 - amount)).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(blend(color.r()), blend(color.g()), blend(color.b()))
}

/// Colour of waveform-strip bars on a clip painted with `fill`: clearly
/// darker than the fill so the bars read as a strip on the clip colour.
fn peak_bar_color_for(fill: Color32) -> Color32 {
    darken(fill, 0.55)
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

    // -- editing: trim edge detection -------------------------------------

    #[test]
    fn trim_edge_at_x_detects_six_pixel_edge_zones() {
        // Clip painted from x=100 to x=200; zones are [100, 106] / [194, 200].
        assert_eq!(trim_edge_at_x(100.0, 100.0, 200.0), Some(TrimEdge::Left));
        assert_eq!(trim_edge_at_x(105.9, 100.0, 200.0), Some(TrimEdge::Left));
        assert_eq!(trim_edge_at_x(106.0, 100.0, 200.0), Some(TrimEdge::Left));
        assert_eq!(trim_edge_at_x(200.0, 100.0, 200.0), Some(TrimEdge::Right));
        assert_eq!(trim_edge_at_x(194.0, 100.0, 200.0), Some(TrimEdge::Right));
        assert_eq!(trim_edge_at_x(150.0, 100.0, 200.0), None);
        // Outside the clip is never an edge.
        assert_eq!(trim_edge_at_x(99.9, 100.0, 200.0), None);
        assert_eq!(trim_edge_at_x(200.1, 100.0, 200.0), None);
        // Narrower than two zones: left wins.
        assert_eq!(trim_edge_at_x(102.0, 100.0, 104.0), Some(TrimEdge::Left));
        // Invalid input.
        assert_eq!(trim_edge_at_x(f32::NAN, 100.0, 200.0), None);
        assert_eq!(trim_edge_at_x(150.0, 200.0, 100.0), None);
        assert_eq!(trim_edge_at_x(150.0, 100.0, 100.0), None);
    }

    // -- editing: trim clamps ----------------------------------------------

    #[test]
    fn trim_left_start_sec_moves_grows_and_clamps() {
        // Subject clip spans 4..8 on track 0, previous clip ends at 2,
        // next starts at 9; the long track-1 clip must be ignored.
        let clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 4.0, 4.0),
            clip(0, 9.0, 2.0),
            clip(1, 0.0, 20.0),
        ];
        // Shrink from the left; end (8) stays fixed so duration is 3.
        let shrunk = trim_left_start_sec(&clips, 1, 5.0).unwrap();
        approx(shrunk, 5.0);
        approx(8.0 - shrunk, 3.0);
        // Grow leftwards, but not into/through the previous clip.
        approx(trim_left_start_sec(&clips, 1, 3.0).unwrap(), 3.0);
        approx(trim_left_start_sec(&clips, 1, 0.0).unwrap(), 2.0);
        // Minimum duration: start at most end - 0.1 = 7.9.
        approx(trim_left_start_sec(&clips, 1, 7.95).unwrap(), 7.9);
        approx(trim_left_start_sec(&clips, 1, 100.0).unwrap(), 7.9);
        // Non-finite desired leaves the clip unchanged; bad index is None.
        approx(trim_left_start_sec(&clips, 1, f32::NAN).unwrap(), 4.0);
        assert_eq!(trim_left_start_sec(&clips, 9, 5.0), None);
    }

    #[test]
    fn trim_right_end_sec_moves_and_clamps_to_neighbour_and_timeline() {
        let clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 4.0, 4.0),
            clip(0, 9.0, 2.0),
            clip(1, 0.0, 20.0),
        ];
        // Shrink from the right (start 4 stays fixed).
        approx(trim_right_end_sec(&clips, 1, 7.5, 20.0).unwrap(), 7.5);
        // Grow rightwards, but not into the next clip on the track.
        approx(trim_right_end_sec(&clips, 1, 20.0, 20.0).unwrap(), 9.0);
        // Minimum duration: end at least start + 0.1 = 4.1.
        approx(trim_right_end_sec(&clips, 1, 4.05, 20.0).unwrap(), 4.1);
        approx(trim_right_end_sec(&clips, 1, 0.0, 20.0).unwrap(), 4.1);
        // Non-finite desired leaves the clip unchanged; bad index is None.
        approx(trim_right_end_sec(&clips, 1, f32::NAN, 20.0).unwrap(), 8.0);
        assert_eq!(trim_right_end_sec(&clips, 9, 8.0, 20.0), None);

        // With no following neighbour the timeline end is the clamp
        // (and an unknown/non-positive duration means unbounded).
        let lone = vec![clip(0, 4.0, 4.0)];
        approx(trim_right_end_sec(&lone, 0, 20.0, 10.0).unwrap(), 10.0);
        approx(trim_right_end_sec(&lone, 0, 20.0, 0.0).unwrap(), 20.0);
        approx(trim_right_end_sec(&lone, 0, 20.0, f32::NAN).unwrap(), 20.0);
    }

    // -- editing: split ------------------------------------------------------

    #[test]
    fn split_at_playhead_splits_middle_of_first_containing_clip() {
        let color = Color32::from_rgb(10, 20, 30);
        let mut clips = vec![
            TimelineClip::new(1, 2.0, 4.0, "Intro", color),
            clip(0, 0.0, 10.0),
        ];
        assert!(split_at_playhead(&mut clips, 4.0));
        assert_eq!(clips.len(), 3);
        // Left piece keeps index/start/track/colour/label, shortened.
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 2.0);
        assert_eq!(clips[0].track, 1);
        assert_eq!(clips[0].label, "Intro");
        assert_eq!(clips[0].color, color);
        // Right piece is inserted after it, same track/colour, derived label.
        approx(clips[1].start_sec, 4.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[1].track, 1);
        assert_eq!(clips[1].label, "Intro (2)");
        assert_eq!(clips[1].color, color);
        // The other containing clip (also covering t=4) is untouched:
        // only the first strictly-containing clip splits.
        approx(clips[2].start_sec, 0.0);
        approx(clips[2].duration_sec, 10.0);
    }

    #[test]
    fn split_at_playhead_is_noop_on_edges_boundaries_and_outside() {
        // Adjacent clips share the boundary at t=2.
        let base = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 4.0), clip(0, 10.0, 2.0)];
        for playhead in [0.0, 2.0, 6.0, 9.0, 12.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut clips = base.clone();
            assert!(!split_at_playhead(&mut clips, playhead), "playhead {playhead}");
            assert_eq!(clips, base, "playhead {playhead}");
        }
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!split_at_playhead(&mut empty, 1.0));
        assert!(empty.is_empty());
    }

    // -- editing: delete ------------------------------------------------------

    #[test]
    fn delete_selected_removes_clip_and_clears_selection() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 4.0, 2.0), clip(1, 9.0, 2.0)];
        let mut state = TimelineState::default();
        state.selected = Some(1);
        assert!(delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 9.0);
        assert_eq!(state.selected, None);

        // No selection: no-op.
        let before = clips.clone();
        assert!(!delete_selected(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);

        // Stale selection: cleared, nothing removed.
        state.selected = Some(9);
        assert!(!delete_selected(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn delete_selected_shifts_an_active_drag_to_the_same_clip() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 4.0, 2.0), clip(0, 9.0, 2.0)];
        let mut state = TimelineState::default();
        state.selected = Some(0);
        state.drag = Some(ClipDrag {
            clip_index: 2,
            grab_pointer_sec: 10.0,
            original_start_sec: 9.0,
            original_duration_sec: 2.0,
            preview_start_sec: 9.0,
            preview_duration_sec: 2.0,
            mode: DragMode::Move,
        });
        assert!(delete_selected(&mut state, &mut clips));
        assert_eq!(state.dragging_clip(), Some(1));
    }

    // -- editing: ripple delete -----------------------------------------------

    #[test]
    fn ripple_delete_at_closes_gap_and_carries_peaks() {
        let following_peaks = vec![0.25, 0.75];
        let other_peaks = vec![0.5];
        let mut clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 2.0, 2.0).with_peaks(vec![0.9]),
            clip(0, 4.0, 3.0).with_peaks(following_peaks.clone()),
            clip(1, 4.0, 3.0).with_peaks(other_peaks.clone()),
            clip(0, 9.0, 1.0),
        ];
        assert!(ripple_delete_at(&mut clips, 0, 1));
        assert_eq!(clips.len(), 4);
        // Preceding same-track clip is untouched.
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 2.0);
        // The follower ripples left by the removed duration (2.0),
        // closing the gap, and carries its peaks along.
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 3.0);
        assert_eq!(clips[1].peaks, Some(following_peaks));
        // Other tracks are untouched, peaks included.
        assert_eq!(clips[2].track, 1);
        approx(clips[2].start_sec, 4.0);
        assert_eq!(clips[2].peaks, Some(other_peaks));
        // Every later same-track clip shifts, not just the neighbour.
        approx(clips[3].start_sec, 7.0);
        assert_eq!(clips[3].peaks, None);
    }

    #[test]
    fn ripple_delete_selected_shifts_by_duration_and_leaves_other_tracks() {
        let following_peaks = vec![0.3, 0.6];
        let mut clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 2.0, 2.0),
            clip(0, 10.0, 2.0).with_peaks(following_peaks.clone()),
            clip(1, 10.0, 2.0),
        ];
        let mut state = TimelineState::default();
        state.selected = Some(1);
        assert!(ripple_delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 3);
        approx(clips[0].start_sec, 0.0);
        // Shifted left by exactly the removed duration (2.0): the
        // pre-existing gap shrinks but is not snapped shut.
        approx(clips[1].start_sec, 8.0);
        assert_eq!(clips[1].peaks, Some(following_peaks));
        // Other track untouched.
        assert_eq!(clips[2].track, 1);
        approx(clips[2].start_sec, 10.0);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn ripple_delete_last_clip_leaves_earlier_clips_unchanged() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(1, 2.0, 2.0), clip(0, 4.0, 2.0)];
        let mut state = TimelineState::default();
        state.selected = Some(2);
        assert!(ripple_delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 2.0);
        assert_eq!(state.selected, None);

        // The last clip *on its track* likewise ripples nothing,
        // even when another track's clip follows it in the slice.
        let mut clips = vec![clip(0, 8.0, 2.0), clip(1, 8.0, 2.0)];
        assert!(ripple_delete_at(&mut clips, 0, 0));
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].track, 1);
        approx(clips[0].start_sec, 8.0);
    }

    #[test]
    fn ripple_delete_stale_selection_or_index_is_noop() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(1, 2.0, 2.0)];
        let before = clips.clone();
        let mut state = TimelineState::default();
        // No selection: no-op.
        assert!(!ripple_delete_selected(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
        // Stale selection: cleared, nothing removed or shifted.
        state.selected = Some(9);
        assert!(!ripple_delete_selected(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
        // Stale index / track mismatch for the pure helper: no-op.
        assert!(!ripple_delete_at(&mut clips, 0, 9));
        assert_eq!(clips, before);
        assert!(!ripple_delete_at(&mut clips, 1, 0));
        assert_eq!(clips, before);
        // Stale selection on an empty timeline is cleared too.
        let mut empty: Vec<TimelineClip> = Vec::new();
        state.selected = Some(0);
        assert!(!ripple_delete_selected(&mut state, &mut empty));
        assert!(empty.is_empty());
        assert_eq!(state.selected, None);
    }

    #[test]
    fn ripple_delete_selected_shifts_an_active_drag_with_its_clip() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 2.0), clip(0, 4.0, 2.0)];
        let mut state = TimelineState::default();
        state.selected = Some(1);
        state.drag = Some(ClipDrag {
            clip_index: 2,
            grab_pointer_sec: 5.0,
            original_start_sec: 4.0,
            original_duration_sec: 2.0,
            preview_start_sec: 4.0,
            preview_duration_sec: 2.0,
            mode: DragMode::Move,
        });
        assert!(ripple_delete_selected(&mut state, &mut clips));
        approx(clips[1].start_sec, 2.0);
        assert_eq!(state.dragging_clip(), Some(1));
        let drag = state.drag.expect("drag on the follower survives");
        approx(drag.original_start_sec, 2.0);
        approx(drag.preview_start_sec, 2.0);
    }

    // -- editing: duplicate ---------------------------------------------------

    #[test]
    fn duplicate_selected_copies_offset_by_duration_and_selects_copy() {
        let color = Color32::from_rgb(200, 40, 40);
        let mut clips = vec![
            TimelineClip::new(1, 2.0, 3.0, "Intro", color),
            clip(0, 0.0, 10.0),
        ];
        let mut state = TimelineState::default();
        state.selected = Some(0);
        assert_eq!(duplicate_selected(&mut state, &mut clips), Some(1));
        assert_eq!(clips.len(), 3);
        // Original unchanged; copy starts where it ends, same track.
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 5.0);
        approx(clips[1].duration_sec, 3.0);
        assert_eq!(clips[1].track, 1);
        assert_eq!(clips[1].label, "Intro copy");
        assert_eq!(clips[1].color, color);
        assert_eq!(state.selected, Some(1));

        // Duplicating the last clip appends after it.
        state.selected = Some(2);
        assert_eq!(duplicate_selected(&mut state, &mut clips), Some(3));
        approx(clips[3].start_sec, clips[2].end_sec());
        assert_eq!(state.selected, Some(3));

        // No selection / stale selection: None, slice unchanged.
        let mut state = TimelineState::default();
        let before = clips.clone();
        assert_eq!(duplicate_selected(&mut state, &mut clips), None);
        assert_eq!(clips, before);
        state.selected = Some(99);
        assert_eq!(duplicate_selected(&mut state, &mut clips), None);
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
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

    // -- waveform strips (T535) -------------------------------------------

    #[test]
    fn clip_new_defaults_peaks_to_none() {
        let plain = clip(1, 2.0, 3.0);
        assert_eq!(plain.peaks, None);
        let direct = TimelineClip::new(0, 0.0, 4.0, "Intro", Color32::from_rgb(80, 140, 220));
        assert_eq!(direct.peaks, None);
    }

    #[test]
    fn clip_with_peaks_builder_attaches_peaks() {
        let peaks = vec![0.25, 0.5, 1.0];
        let built = clip(1, 2.0, 3.0).with_peaks(peaks.clone());
        assert_eq!(built.peaks, Some(peaks));
        // The rest of the clip is untouched by the builder.
        assert_eq!(built.track, 1);
        approx(built.start_sec, 2.0);
        approx(built.duration_sec, 3.0);
        assert_eq!(built.label, "clip");
        assert_eq!(built.color, Color32::from_rgb(80, 140, 220));

        // An empty vec is stored as Some(empty) (paints like None), and
        // the pub field can be cleared again by direct assignment.
        let empty = clip(0, 0.0, 1.0).with_peaks(Vec::new());
        assert_eq!(empty.peaks, Some(Vec::new()));
        let mut cleared = clip(0, 0.0, 1.0).with_peaks(vec![0.5]);
        cleared.peaks = None;
        assert_eq!(cleared.peaks, None);
    }

    #[test]
    fn peaks_for_clip_range_returns_all_peaks_regardless_of_range() {
        // Documented approximation: whole-clip peaks are stretched
        // across the painted rect even for a trimmed/scrolled view.
        let peaks = [0.1, 0.5, 0.9];
        assert_eq!(peaks_for_clip_range(&peaks, 2.0, 4.0, 2.0, 6.0), &peaks[..]);
        assert_eq!(peaks_for_clip_range(&peaks, 2.0, 4.0, 0.0, 100.0), &peaks[..]);
        assert_eq!(peaks_for_clip_range(&peaks, 5.0, 300.0, f32::NAN, -1.0), &peaks[..]);
        assert!(peaks_for_clip_range(&[], 0.0, 0.0, 0.0, 0.0).is_empty());
    }

    #[test]
    fn peak_bar_rects_scale_bars_to_clip_rect_and_skip_silence() {
        // 200x30 clip rect -> inner strip 194x24 at (103, 203).
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        let bars = peak_bar_rects(&[0.0, 0.5, 1.0, 2.0], rect);
        // Silent first peak gets no bar; the 2.0 peak clamps to full height.
        assert_eq!(bars.len(), 3);
        // Slot 48.5 wide, bars 75% of their slot, vertically centred.
        approx(bars[0].min.x, 157.5625);
        approx(bars[0].width(), 36.375);
        approx(bars[0].height(), 12.0);
        approx(bars[0].center().y, 215.0);
        approx(bars[1].min.x, 206.0625);
        approx(bars[1].height(), 24.0);
        approx(bars[1].min.y, 203.0);
        approx(bars[2].height(), 24.0);
        // Every bar stays inside the clip rect.
        for bar in &bars {
            assert!(bar.min.x >= rect.min.x && bar.max.x <= rect.max.x);
            assert!(bar.min.y >= rect.min.y && bar.max.y <= rect.max.y);
        }
    }

    #[test]
    fn peak_bar_rects_sanitize_amplitudes_and_degenerate_rects() {
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 30.0));
        // Negative peaks use their absolute value.
        let bars = peak_bar_rects(&[-0.5], rect);
        assert_eq!(bars.len(), 1);
        approx(bars[0].height(), 12.0);
        // A tiny non-zero peak still gets the 1pt minimum bar.
        let bars = peak_bar_rects(&[0.01], rect);
        assert_eq!(bars.len(), 1);
        approx(bars[0].height(), 1.0);
        // Non-finite and zero peaks are silence: no bars.
        assert!(peak_bar_rects(&[f32::NAN, f32::INFINITY, 0.0], rect).is_empty());
        assert!(peak_bar_rects(&[], rect).is_empty());
        // Degenerate rects (no room for the inset) paint nothing.
        let tiny = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(5.0, 5.0));
        assert!(peak_bar_rects(&[1.0], tiny).is_empty());
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(100.0, 30.0));
        assert!(peak_bar_rects(&[1.0], nan_rect).is_empty());
    }

    #[test]
    fn peak_bar_color_is_darker_than_clip_fill() {
        let fill = Color32::from_rgb(80, 140, 220);
        let bars = peak_bar_color_for(fill);
        // darken(fill, 0.55): each channel scaled by 0.45.
        assert_eq!(bars, Color32::from_rgb(36, 63, 99));
        assert!(bars.r() < fill.r() && bars.g() < fill.g() && bars.b() < fill.b());
        assert_eq!(darken(fill, 0.0), fill);
        assert_eq!(darken(fill, 1.0), Color32::BLACK);
    }

    #[test]
    fn split_and_duplicate_preserve_peaks() {
        let peaks = vec![0.2, 0.4, 0.6];
        let mut clips = vec![clip(0, 0.0, 4.0).with_peaks(peaks.clone())];
        assert!(split_at_playhead(&mut clips, 2.0));
        assert_eq!(clips[0].peaks, Some(peaks.clone()));
        assert_eq!(clips[1].peaks, Some(peaks.clone()));

        let mut state = TimelineState::default();
        state.selected = Some(0);
        let copy_index = duplicate_selected(&mut state, &mut clips).expect("duplicate");
        assert_eq!(clips[copy_index].peaks, Some(peaks));

        // `None` stays `None` through both operations.
        let mut plain = vec![clip(0, 0.0, 4.0)];
        assert!(split_at_playhead(&mut plain, 1.0));
        assert_eq!(plain[0].peaks, None);
        assert_eq!(plain[1].peaks, None);
    }
}
