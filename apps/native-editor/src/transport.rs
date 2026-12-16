//! Transport + timeline-view state and egui keyboard shortcuts (T506).
//!
//! Pure state, plus the loop toolbar row ([`render_loop_status_row`])
//! and the egui keyboard shortcuts ([`handle_shortcuts`]): the app
//! owns a [`TransportState`] and a [`TimelineViewState`], calls
//! `transport.tick(dt)` once per frame while playing, and calls
//! [`handle_shortcuts`] once per frame before its widgets.
//!
//! Conventions shared with `preview.rs` / `timeline.rs`:
//! - Times are `f64` seconds at this boundary (`f32` inside the timeline
//!   widget); non-finite or negative times sanitize to `0.0`.
//! - `duration_sec == 0.0` means "unknown": the playhead is then only
//!   clamped at zero and ticking is unbounded (live/streaming).
//! - Frame stepping pauses (`preview.rs` behaviour) and moves to the
//!   adjacent frame boundary, tolerating float error at exact boundaries
//!   (mirrors the web `stepEditingFrame`).
//!
//! This module is distinct from `preview::TransportState` (which predates
//! it and has no shuttle rate / looping): the integrator should pick one
//! at the crate root, not re-export both under the same name. This type is
//! the richer one (`fps`, `rate`, `loop_enabled`, a marked loop range,
//! `seek_clamped`).

use egui::{Context, Event, Id, InputState, Key, Modifiers};
use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Frame rate used when the stored rate is invalid (mirrors the web
/// `normalizeEditingFrameRate` default).
pub const DEFAULT_FPS: f64 = 30.0;
/// Upper bound kept by fps normalization (web parity).
pub const MAX_FPS: f64 = 240.0;
/// Fastest shuttle magnitude, and the last [`SHUTTLE_RATE_TIERS`] entry:
/// the web cap (`useKeyboardShortcuts.ts:361` L: `min(4, rate * 2)`;
/// `source-monitor-store.ts:120` reverse: `max(-4, rate * 2)`).
pub const MAX_SHUTTLE_RATE: f64 = 4.0;
/// Shuttle magnitude tiers for one direction, in press order (T901).
///
/// Mirrors the web tiers exactly: the Source Monitor's
/// `nextShuttleRate` steps 1x, 2x, 4x in each direction
/// (`apps/web/src/stores/source-monitor-store.ts:117-121`), and the
/// timeline L handler doubles the playing rate up to the same 4x cap
/// (`apps/web/src/hooks/useKeyboardShortcuts.ts:357-366`). No -5/-10 or
/// 8x tier exists in the web code, so none is defined here either; a
/// larger tier would also be clamped away by [`MAX_SHUTTLE_RATE`] in
/// [`TransportState::set_rate`] / [`TransportState::tick`].
pub const SHUTTLE_RATE_TIERS: [f64; 3] = [1.0, 2.0, 4.0];
/// Same-direction J/L presses at most this many milliseconds apart
/// escalate to the next [`SHUTTLE_RATE_TIERS`] tier; a press after a
/// longer gap (or after K/stop, or in the opposite direction) restarts
/// at tier 1.
///
/// The web handlers have no time window — any repeat press while
/// playing escalates (`useKeyboardShortcuts.ts:360-362`,
/// `source-monitor-store.ts:118-121`) — so this 500 ms window is a
/// documented native addition: it keeps a press made long after the
/// previous one from unexpectedly jumping to a high tier.
pub const ESCALATION_WINDOW_MS: u64 = 500;
/// Full J/K/L shuttle ladder (T1282), slowest to fastest:
///
/// `[-8, -4, -2, -1, 0, 1, 2, 4, 8]` — L moves one rung up, J one rung
/// down, K to `0` (see [`shuttle_rate_after`]). Unlike the windowed
/// T901 tiers ([`SHUTTLE_RATE_TIERS`], magnitudes 1/2/4 only), this
/// ladder is stateless and continuous through zero: repeated L from
/// `-8` walks `-4, -2, -1, 0, 1, 2, 4, 8`, and repeated J mirrors it,
/// instead of an opposite-direction press restarting at tier 1. The
/// `8` rung is above [`MAX_SHUTTLE_RATE`]: [`TransportState::tick`] /
/// [`TransportState::set_rate`] still clamp to 4 (`MAX_SHUTTLE_RATE`),
/// so an 8 stored by [`TransportState::apply_shuttle`] is clamped on
/// the next tick/set_rate until the integrator raises that cap.
pub const SHUTTLE_LADDER: [f64; 9] = [-8.0, -4.0, -2.0, -1.0, 0.0, 1.0, 2.0, 4.0, 8.0];
/// Largest magnitude on [`SHUTTLE_LADDER`] (its last rung), as opposed
/// to the T901 windowed cap [`MAX_SHUTTLE_RATE`] (4.0).
pub const MAX_LADDER_SHUTTLE_RATE: f64 = 8.0;
/// Smallest loop range the trim helpers keep (T1688), in seconds:
/// [`TransportState::nudge_loop_in`] clamps the in point to at most
/// `out - MIN_LOOP_SEC`, [`TransportState::nudge_loop_out`] clamps the
/// out point to at least `in + MIN_LOOP_SEC`, and the
/// `set_loop_*_at_playhead` setters clamp the same way before
/// delegating to [`TransportState::set_loop_in`] /
/// [`TransportState::set_loop_out`]. Those plain setters *reject* a
/// point that is not strictly inside the other endpoint instead of
/// clamping it, with no minimum gap — so a sub-minimum range
/// (`out - in < MIN_LOOP_SEC`) is reachable through them (or direct
/// field writes), and the trim helpers preserve such a pre-existing
/// range only where the `>= 0.0` clamp wins over the minimum at the
/// timeline start (see the nudge docs).
pub const MIN_LOOP_SEC: f64 = 0.1;

/// Smallest zoom kept by [`TimelineViewState`], matching `timeline.rs`.
pub const MIN_PX_PER_SEC: f32 = 1.0;
/// Default zoom (px per second), matching `timeline.rs`.
pub const DEFAULT_PX_PER_SEC: f32 = 80.0;
/// Largest zoom kept by [`TimelineViewState`], matching `timeline.rs`.
pub const MAX_PX_PER_SEC: f32 = 1000.0;
/// Multiplicative step of one zoom-in/out press (web parity).
pub const ZOOM_FACTOR: f32 = 1.5;

fn sanitize_duration(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

fn normalize_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps.min(MAX_FPS)
    } else {
        DEFAULT_FPS
    }
}

/// Clamp `sec` to `[0.0, duration]` (upper bound only when `duration > 0`,
/// i.e. known). NaN and -inf become `0.0`; +inf becomes the duration (or
/// `0.0` when the duration is unknown).
fn clamp_time(sec: f64, duration: f64) -> f64 {
    let duration = sanitize_duration(duration);
    let clamped = if sec.is_nan() || sec == f64::NEG_INFINITY {
        0.0
    } else if sec == f64::INFINITY {
        duration
    } else {
        sec.max(0.0)
    };
    if duration > 0.0 {
        clamped.min(duration)
    } else {
        clamped
    }
}

fn sanitize_px_per_sec(px: f32) -> f32 {
    if px.is_finite() && px > 0.0 {
        px.clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC)
    } else {
        DEFAULT_PX_PER_SEC
    }
}

fn sanitize_scroll_x(x: f32) -> f32 {
    if x.is_finite() && x > 0.0 {
        x
    } else {
        0.0
    }
}

/// A stored loop endpoint usable as itself (T1688): finite and
/// `>= 0.0`, with `-0.0` normalized to `0.0` like the loop setters.
/// `None` for a non-finite/negative endpoint (only reachable by direct
/// field writes — [`TransportState::set_loop_in`] /
/// [`TransportState::set_loop_out`] reject those). The trim helpers
/// use this for the *other* endpoint's clamp bound: an invalid other
/// endpoint provides no bound (mirroring [`TransportState::loop_range`],
/// which reads such a range as no range at all), rather than
/// sanitizing to `0.0` and clamping against a phantom timeline start.
fn valid_loop_endpoint(sec: f64) -> Option<f64> {
    if sec.is_finite() && sec >= 0.0 {
        Some(if sec == 0.0 { 0.0 } else { sec })
    } else {
        None
    }
}

/// One J/K/L shuttle key press (T1282): `J` reverses, `K` pauses, `L`
/// forwards. Passed to [`shuttle_rate_after`] (pure) and
/// [`TransportState::apply_shuttle`] (stateful).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShuttleKey {
    /// `J`: move one rung down [`SHUTTLE_LADDER`].
    Reverse,
    /// `K`: pause — the ladder rate `0.0`.
    Pause,
    /// `L`: move one rung up [`SHUTTLE_LADDER`].
    Forward,
}

impl Default for ShuttleKey {
    /// `Pause` (rate `0.0`): stopped is the neutral shuttle state.
    fn default() -> Self {
        Self::Pause
    }
}

/// Sanitize a current rate for [`shuttle_rate_after`] (T1282): a
/// non-finite value (NaN/±∞) reads as `0.0` first, then a finite value
/// is clamped to the ladder range `[-8, 8]`
/// ([`MAX_LADDER_SHUTTLE_RATE`]). Keeping this separate from the snap
/// search makes the off-ladder rule below exact.
fn sanitize_shuttle_current(current: f64) -> f64 {
    if current.is_finite() {
        current.clamp(-MAX_LADDER_SHUTTLE_RATE, MAX_LADDER_SHUTTLE_RATE)
    } else {
        0.0
    }
}

/// Pure J/K/L shuttle step on [`SHUTTLE_LADDER`] (T1282; web parity:
/// J reverse, K pause, L forward): the rate after one key press from
/// `current`, with no timing window and no memory of earlier presses.
///
/// Defined precisely, in order:
///
/// 1. *Sanitize*: a non-finite `current` (NaN/±∞) becomes `0.0`; a
///    finite `current` is clamped to `[-8, 8]` (so `100.0` reads as
///    `8.0`, `-100.0` as `-8.0`, but `f64::INFINITY` reads as `0.0`,
///    *not* `8.0`).
/// 2. *K* ([`ShuttleKey::Pause`]) returns `0.0` from any current.
/// 3. *L* ([`ShuttleKey::Forward`]) returns the smallest ladder rung
///    strictly greater than the sanitized current, or `8.0` when
///    there is none (sanitized current `8.0`: the top rung clamps).
/// 4. *J* ([`ShuttleKey::Reverse`]) returns the largest ladder rung
///    strictly less than the sanitized current, or `-8.0` when there
///    is none (sanitized current `-8.0`: the bottom rung clamps).
///
/// Consequences: on a rung, J/L move exactly one rung (`0 -> 1 -> 2 ->
/// 4 -> 8 -> 8` for repeated L; `0 -> -1` for J); off a rung, the
/// strict comparison snaps in the direction of travel (`2.5`: L ->
/// `4.0`, J -> `2.0`; `-0.5`: L -> `0.0`, J -> `-1.0`); and the ladder
/// walks through zero changing direction gradually (L from `-4.0` ->
/// `-2.0`, not a restart at `+1.0` — that restart-at-tier-1 behaviour
/// is the separate windowed path in [`next_shuttle_rate`]).
pub fn shuttle_rate_after(current: f64, key: ShuttleKey) -> f64 {
    if matches!(key, ShuttleKey::Pause) {
        return 0.0;
    }
    let current = sanitize_shuttle_current(current);
    match key {
        ShuttleKey::Forward => SHUTTLE_LADDER
            .iter()
            .copied()
            .find(|&rung| rung > current)
            .unwrap_or(MAX_LADDER_SHUTTLE_RATE),
        ShuttleKey::Reverse => SHUTTLE_LADDER
            .iter()
            .copied()
            .rev()
            .find(|&rung| rung < current)
            .unwrap_or(-MAX_LADDER_SHUTTLE_RATE),
        // Handled by the early return above; kept for exhaustiveness
        // without a panic path.
        ShuttleKey::Pause => 0.0,
    }
}

/// Exact-modifier predicate shared by `take_key_press` and
/// [`shuttle_key_for`]: the press must have `shift == shift` and no
/// `alt`/`ctrl`/`command`/`mac_cmd` at all (T748).
fn exact_modifiers_match(modifiers: &Modifiers, shift: bool) -> bool {
    modifiers.shift == shift
        && !modifiers.alt
        && !modifiers.ctrl
        && !modifiers.command
        && !modifiers.mac_cmd
}

/// Pure J/K/L key dispatch (T1319): the [`ShuttleKey`] for a plain
/// (no modifiers) `J`/`K`/`L` press, or `None` for every other chord.
///
/// Exact-modifier only, mirroring the `take_key_press(..., shift=false)`
/// matching [`handle_shortcuts`] applies to its event stream (shared
/// predicate `exact_modifiers_match`): any Shift/Alt/Ctrl/Cmd
/// (`command`/`mac_cmd`) disqualifies the press, so e.g. `Alt+J`/
/// `Ctrl+L` never shuttle (they belong to app-level handlers) and
/// `Shift+J`/`Shift+K` are no-ops. `Shift+L` is also `None` here:
/// [`handle_shortcuts`] routes that distinct chord to
/// [`TransportState::toggle_loop`] (unchanged by T1319), not to
/// `Forward`. Every non-J/K/L key is `None`.
///
/// This predicate says nothing about key repeats (egui's `Modifiers`
/// carries no repeat flag): `handle_shortcuts` still drops OS repeats
/// for J/K/L (`take_shuttle_press` requires `repeat == false`, as the
/// former `take_key_press` shuttle calls did).
pub fn shuttle_key_for(key: Key, modifiers: Modifiers) -> Option<ShuttleKey> {
    if !exact_modifiers_match(&modifiers, false) {
        return None;
    }
    match key {
        Key::J => Some(ShuttleKey::Reverse),
        Key::K => Some(ShuttleKey::Pause),
        Key::L => Some(ShuttleKey::Forward),
        _ => None,
    }
}

/// Seconds one Alt+bracket loop-trim press moves an endpoint (T1688);
/// the same `0.1` as [`MIN_LOOP_SEC`] by design, kept as its own
/// constant because the keyboard step and the minimum range are
/// independent choices that happen to coincide.
pub const LOOP_NUDGE_STEP_SEC: f64 = 0.1;
/// Shift multiplier on [`LOOP_NUDGE_STEP_SEC`] for Alt+Shift+bracket
/// presses (T1688): `10x`, i.e. a `1.0s` nudge.
pub const LOOP_NUDGE_SHIFT_MULTIPLIER: f64 = 10.0;

/// One Alt+bracket loop-trim press (T1688): the endpoint to move and
/// the signed delta in seconds to move it by (negative = earlier).
/// Returned by [`loop_nudge_key`] and consumed by `handle_shortcuts`
/// via [`TransportState::nudge_loop_in`] / [`TransportState::nudge_loop_out`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LoopNudge {
    /// Move the loop in point by this many seconds (negative earlier).
    In(f64),
    /// Move the loop out point by this many seconds (negative earlier).
    Out(f64),
}

/// Pure Alt+bracket loop-trim dispatch (T1688): the [`LoopNudge`] for
/// an `Alt+[` / `Alt+]` press, or `None` for every other chord.
///
/// - `Alt+[` (`Key::OpenBracket`, egui 0.29 names — there are no
///   `BracketLeft/Right`) is
///   `LoopNudge::In(-LOOP_NUDGE_STEP_SEC)`: the in point *earlier* by
///   `0.1s`.
/// - `Alt+]` (`Key::CloseBracket`) is
///   `LoopNudge::Out(LOOP_NUDGE_STEP_SEC)`: the out point *later* by
///   `0.1s`.
/// - Shift is allowed and multiplies the step by
///   [`LOOP_NUDGE_SHIFT_MULTIPLIER`] (`Alt+Shift+[` in by `-1.0s`,
///   `Alt+Shift+]` out by `+1.0s`).
///
/// `Alt` is required; any `Ctrl`/`Cmd` (`command`/`mac_cmd`)
/// disqualifies the press, so app-level chords are never stolen.
/// Only the outward direction is bound here (expand the range); the
/// inward moves are the direct `nudge_loop_in(+d)` /
/// `nudge_loop_out(-d)` calls and the playhead setters. Plain `[`/`]`
/// are deliberately *not* matched: since T2967 the app poll consumes
/// every exact-plain bracket press before the timeline widget renders,
/// seeking to the previous/next edit point instead — the widget's
/// former plain-bracket cycling was removed in T2974. `Alt+arrows`
/// already nudge clips in the widget, and `Alt+brackets` (±Shift) are
/// modifier-distinct from the exact-plain app-poll chords, so they
/// remain this module's loop-nudge chords.
/// Key repeats are allowed by the consuming scan in
/// `handle_shortcuts` (held-press nudging, like the zoom keys), so
/// this predicate, like [`shuttle_key_for`], says nothing about
/// repeats.
pub fn loop_nudge_key(key: Key, modifiers: Modifiers) -> Option<LoopNudge> {
    if !modifiers.alt || modifiers.ctrl || modifiers.command || modifiers.mac_cmd {
        return None;
    }
    let step = if modifiers.shift {
        LOOP_NUDGE_STEP_SEC * LOOP_NUDGE_SHIFT_MULTIPLIER
    } else {
        LOOP_NUDGE_STEP_SEC
    };
    match key {
        Key::OpenBracket => Some(LoopNudge::In(-step)),
        Key::CloseBracket => Some(LoopNudge::Out(step)),
        _ => None,
    }
}

/// Shuttle-rate display label (T1717): the exact, simple string for a
/// signed shuttle `rate`, for a status readout next to the transport
/// controls.
///
/// Documented choice (deliberately plain, no words such as
/// `"Paused"`/`"(reverse)"`): a sanitized rate of `0.0` (including
/// `-0.0`) renders as `"0x"`; every other finite rate renders as
/// `"{rate}x"` — sign included for reverse rates, so `1.0 -> "1x"`,
/// `2.5 -> "2.5x"`, `0.25 -> "0.25x"`, `-2.0 -> "-2x"`, and
/// `-8.0 -> "-8x"`. Rust's `Display` formatting for `f64` already
/// trims trailing zeros / a bare decimal point (`1.0` prints as
/// `"1"`, not `"1.0"`), and no other number-formatting helper in
/// this file suits a bare rate ([`format_transport_timecode`] is a
/// timecode formatter), so none is reused.
///
/// Sanitization: a non-finite `rate` (NaN or ±∞) reads as `0.0`,
/// hence `"0x"` — never `"NaNx"`/`"infx"`. Finite rates are *not*
/// clamped to [`MAX_SHUTTLE_RATE`] / [`MAX_LADDER_SHUTTLE_RATE`]:
/// this is a pure display of the given/stored rate (e.g. a stored
/// ladder `8.0` shows `"8x"`), not a setter. See
/// [`TransportState::shuttle_status_label`] for the state-level
/// delegate.
pub fn shuttle_label(rate: f64) -> String {
    let rate = if rate.is_finite() { rate } else { 0.0 };
    if rate == 0.0 {
        "0x".to_string()
    } else {
        format!("{rate}x")
    }
}

/// Pure J/L shuttle tier step (T901), mirroring the web
/// `nextShuttleRate` (`source-monitor-store.ts:117-121`):
/// magnitudes step through [`SHUTTLE_RATE_TIERS`] (1, 2, 4, capped at
/// [`MAX_SHUTTLE_RATE`]) instead of doubling an arbitrary rate.
///
/// - `same_dir_recent == false` — first press, opposite direction, a
///   K/stop reset, or the [`ESCALATION_WINDOW_MS`] window expired:
///   tier 1 in `dir` (`-1.0` for J, `+1.0` for L), whatever
///   `current_rate` was.
/// - `same_dir_recent == true`: the next tier above `|current_rate|`
///   in `dir`, capped at the last tier — so `-1 -> -2 -> -4 -> -4`
///   (and `1 -> 2 -> 4 -> 4`) on repeated same-direction presses, and
///   a between-tiers current (e.g. `3.0`) steps to the next tier
///   above it (`4.0`). A non-finite or zero `current_rate` reads as
///   magnitude `0.0`, i.e. tier 1.
/// - `dir == 0` (no direction): the reset rate `1.0`, matching
///   [`TransportState::stop`].
///
/// The caller (`TransportState::apply_shuttle_press`) supplies
/// `same_dir_recent` from its stored direction/timestamp, which keeps
/// this helper — and the tier choice above — unit-testable without
/// real time.
pub fn next_shuttle_rate(current_rate: f64, dir: i32, same_dir_recent: bool) -> f64 {
    if dir == 0 {
        return 1.0;
    }
    let sign = if dir < 0 { -1.0 } else { 1.0 };
    if !same_dir_recent {
        return sign * SHUTTLE_RATE_TIERS[0];
    }
    let magnitude = if current_rate.is_finite() {
        current_rate.abs()
    } else {
        0.0
    };
    for tier in SHUTTLE_RATE_TIERS {
        if magnitude < tier {
            return sign * tier;
        }
    }
    sign * MAX_SHUTTLE_RATE
}

/// Pure loop-range progress for UI display (T976):
/// `(playhead - range_in) / (range_out - range_in)` clamped to
/// `0.0..=1.0` — a playhead before (or at) `range_in` reads `0.0`, one
/// at (or past) `range_out` reads `1.0`.
///
/// Degenerate ranges (`range_out <= range_in`, including a NaN bound,
/// where the `>` comparison is false) return `1.0` regardless of the
/// playhead: such a range has no span to be partway through, and the
/// UI reads it as complete rather than dividing by a zero/negative
/// span. A NaN playhead with a valid range reads `0.0` (not started),
/// matching the `0.0` a NaN time sanitizes to elsewhere here; the
/// state-level [`TransportState::loop_progress`] only passes the
/// finite, non-degenerate range from
/// [`TransportState::effective_loop_range`].
pub fn loop_progress_for(playhead: f64, range_in: f64, range_out: f64) -> f32 {
    if range_out.partial_cmp(&range_in) != Some(std::cmp::Ordering::Greater) {
        return 1.0;
    }
    let progress = (playhead - range_in) / (range_out - range_in);
    if progress.is_nan() {
        0.0
    } else {
        (progress as f32).clamp(0.0, 1.0)
    }
}

/// Pure seek-bar fraction for a position in seconds (T1851):
/// `sec / duration_sec` with `sec` clamped to `0.0..=duration_sec`, so
/// the result is always `0.0..=1.0`.
///
/// An invalid duration (`<= 0.0` or non-finite, i.e. unknown) returns
/// `0.0`: there is no span to be a fraction of. `sec` itself follows
/// `clamp_time`: NaN and `-inf` read as `0.0`, `+inf` reads as the
/// duration (fraction `1.0`), and a finite `sec` past either end clamps
/// to that end. [`sec_at_fraction`] is the inverse for a valid duration.
pub fn seek_fraction(sec: f64, duration_sec: f64) -> f64 {
    let duration = sanitize_duration(duration_sec);
    if duration <= 0.0 {
        return 0.0;
    }
    (clamp_time(sec, duration) / duration).clamp(0.0, 1.0)
}

/// Pure seconds at a seek-bar fraction (T1851): `fraction * duration_sec`
/// with `fraction` clamped to `0.0..=1.0`, the inverse of
/// [`seek_fraction`] for a valid duration.
///
/// A non-finite `fraction` (NaN or either infinity, `+inf` included)
/// returns `0.0` rather than clamping to an end, and an invalid duration
/// (`<= 0.0` or non-finite) also returns `0.0`.
pub fn sec_at_fraction(fraction: f64, duration_sec: f64) -> f64 {
    let duration = sanitize_duration(duration_sec);
    if duration <= 0.0 || !fraction.is_finite() {
        return 0.0;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction == 0.0 {
        0.0
    } else {
        fraction * duration
    }
}

/// Pure seek-bar click position to seconds (T1851): the horizontal
/// fraction `(click_x - bar_rect.min.x) / width` fed through
/// [`sec_at_fraction`].
///
/// Returns `None` when `click_x` lies outside the bar's horizontal
/// extent `bar_rect.min.x..=bar_rect.max.x` — the edges are inclusive
/// (left edge -> `0.0`, right edge -> `duration_sec`), but a click
/// *outside* is rejected, not clamped to the nearer end, so callers
/// can tell a missed click from an end-of-bar seek. Only the horizontal
/// extent is consulted (height is irrelevant): callers must have
/// established the click hit the bar vertically before calling. `None`
/// is also returned for a degenerate rect (width `<= 0.0` or
/// non-finite, including a NaN/infinite edge) and for a non-finite
/// `click_x`. An invalid duration with an in-bar click gives
/// `Some(0.0)` via [`sec_at_fraction`].
pub fn seek_bar_click_sec(
    click_x: f32,
    bar_rect: egui::Rect,
    duration_sec: f64,
) -> Option<f64> {
    if !click_x.is_finite() {
        return None;
    }
    let width = bar_rect.max.x - bar_rect.min.x;
    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    if click_x < bar_rect.min.x || click_x > bar_rect.max.x {
        return None;
    }
    let fraction = ((click_x - bar_rect.min.x) / width) as f64;
    Some(sec_at_fraction(fraction, duration_sec))
}

/// `mm:ss.s` transport timecode for a time in seconds (T1064),
/// delegating to [`crate::preview::format_timecode`] — the pub
/// formatter shared with the preview pane — so transport labels match
/// preview timecodes exactly (minutes zero-padded and allowed past
/// 59, tenths rounded as an integer so the seconds field never renders
/// as `60.0`, and non-finite/negative times sanitize to `00:00.0`).
/// Shared by [`TransportState::format_loop_range`].
pub fn format_transport_timecode(sec: f64) -> String {
    crate::preview::format_timecode(sec)
}

/// `"{cur} / {dur}"` transport timecode label (T1882): the current
/// playhead and the duration, each rendered by
/// [`format_transport_timecode`] (`mm:ss.s`), joined by `" / "` — e.g.
/// `"00:12.0 / 00:34.5"`.
///
/// Sanitization reuses this module's boundary helpers without
/// mutating the inputs: the duration reads through
/// [`sanitize_duration`] (non-finite, negative, or zero is `0.0`,
/// i.e. unknown, rendering as `"00:00.0"`), and the playhead reads
/// through [`clamp_time`] against that sanitized duration (NaN /
/// `-inf` / negative read as `0.0`; a finite playhead is clamped to
/// the duration when it is known and left unbounded when it is
/// unknown; `+inf` reads as the duration, hence `0.0` when unknown).
/// So a zero/unknown duration keeps a finite playhead — e.g.
/// `(12.0, 0.0)` renders `"00:12.0 / 00:00.0"` — while a playhead
/// past a known duration renders clamped to that duration.
pub fn transport_timecode_label_for(playhead_sec: f64, duration_sec: f64) -> String {
    let duration = sanitize_duration(duration_sec);
    let playhead = clamp_time(playhead_sec, duration);
    format!(
        "{} / {}",
        format_transport_timecode(playhead),
        format_transport_timecode(duration)
    )
}

/// `"{cur} / {dur}"` transport timecode label for a [`TransportState`]
/// (T1882): [`transport_timecode_label_for`] applied to the stored
/// `playhead_sec` / `duration_sec` fields (sanitized there via
/// [`sanitize_duration`] / [`clamp_time`]; direct field writes of
/// invalid values therefore still render sanely, and the state is
/// not mutated — it takes `&TransportState`). A default/zero-duration
/// state renders `"00:00.0 / 00:00.0"`.
pub fn transport_timecode_label(state: &TransportState) -> String {
    transport_timecode_label_for(state.playhead_sec, state.duration_sec)
}

/// Duration-only transport timecode label (T2143): the duration alone,
/// rendered by [`format_transport_timecode`] (`mm:ss.s`) — e.g. `65.5`
/// renders `"01:05.5"`. No playhead is consulted or clamped, so a UI
/// total-duration readout can reuse this without the `"{cur} / {dur}"`
/// pair from [`transport_timecode_label_for`].
///
/// Sanitization reuses [`sanitize_duration`] without mutating the
/// input: a non-finite, negative, or zero duration is `0.0` (i.e.
/// unknown), rendering as `"00:00.0"`. Formatting itself is delegated
/// to [`format_transport_timecode`], not duplicated here.
pub fn transport_duration_label_for(duration_sec: f64) -> String {
    format_transport_timecode(sanitize_duration(duration_sec))
}

/// Duration-only transport timecode label for a [`TransportState`]
/// (T2143): [`transport_duration_label_for`] applied to the stored
/// `duration_sec` field, i.e.
/// `format_transport_timecode(sanitize_duration(state.duration_sec))`
/// (sanitized there via [`sanitize_duration`]; direct field writes of
/// invalid values therefore still render sanely, and the state is
/// not mutated — it takes `&TransportState`). A default/zero-duration
/// state renders `"00:00.0"`.
pub fn transport_duration_label(state: &TransportState) -> String {
    transport_duration_label_for(state.duration_sec)
}

/// UI-ready snapshot of the effective loop range (T1064): the
/// *effective* endpoints (see
/// [`TransportState::effective_loop_range`], so an out point past a
/// shrunk duration is already clamped) plus the playhead progress
/// through the range and the seconds remaining to its out point,
/// taken from [`TransportState::loop_progress`] /
/// [`TransportState::loop_remaining_sec`]. Constructed only by
/// [`TransportState::loop_range_display`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopRangeDisplay {
    /// Effective range start in seconds.
    pub in_sec: f64,
    /// Effective range end in seconds (clamped to a known duration).
    pub out_sec: f64,
    /// Playhead progress through the range, `0.0..=1.0`.
    pub progress: f32,
    /// Seconds from the playhead to `out_sec`, clamped to `>= 0.0`.
    pub remaining_sec: f64,
}

// ---------------------------------------------------------------------------
// Transport state
// ---------------------------------------------------------------------------

/// Playhead / playback state shared between preview, timeline and
/// transport controls.
///
/// `rate` is the signed shuttle speed multiplier applied by [`Self::tick`]:
/// `1.0` is normal forward play, negative values play in reverse, and
/// repeated same-direction J/L presses within
/// [`ESCALATION_WINDOW_MS`] step through [`SHUTTLE_RATE_TIERS`]
/// (magnitudes 1, 2, 4, capped at [`MAX_SHUTTLE_RATE`]; see
/// [`next_shuttle_rate`]). [`Self::apply_shuttle`] (the plain
/// J/K/L path in `handle_shortcuts` since T1319) applies
/// the stateless T1282 ladder ([`shuttle_rate_after`] /
/// [`SHUTTLE_LADDER`], magnitudes up to 8 through `0`): it stores the
/// ladder rate in `rate` (including `0.0`/`±8.0`) and derives
/// `playing` from it — the rate representation is this existing
/// `rate` field, no parallel rate field is kept. Invariant maintained
/// by the methods here:
/// `playing == false` after [`Self::shuttle_stop`] / [`Self::stop`], and
/// reaching either end of a known duration stops playback (unless
/// `loop_enabled`, in which case a valid marked loop range bounds the
/// wrap instead of the full timeline — see [`Self::tick`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TransportState {
    /// Playhead position in seconds, `>= 0` (and `<= duration_sec` when known).
    pub playhead_sec: f64,
    /// Timeline/media duration in seconds; `0.0` means unknown/unbounded.
    pub duration_sec: f64,
    pub playing: bool,
    /// Frame rate for frame stepping, in frames per second (e.g. `29.97`,
    /// or `30000.0 / 1001.0` for exact NTSC). Normalized on use.
    pub fps: f64,
    /// Signed playback-rate multiplier (see the type docs).
    pub rate: f64,
    /// When true, ticking past either end wraps to the other end instead
    /// of stopping. Without a marked range this is full-timeline looping
    /// and has no effect while the duration is unknown; with a valid
    /// marked range (see [`Self::effective_loop_range`]) the wrap is
    /// bounded by that range instead, even when the duration is unknown.
    pub loop_enabled: bool,
    /// Marked loop-range start in seconds (`>= 0` when set via
    /// [`Self::set_loop_in`]); `None` when unset (the default).
    pub loop_in_sec: Option<f64>,
    /// Marked loop-range end in seconds (`> loop_in_sec` when both are
    /// set via the setters); `None` when unset (the default). Only
    /// bounds [`Self::tick`] wrapping while [`Self::loop_enabled`] is
    /// true and the range is valid for the current duration.
    pub loop_out_sec: Option<f64>,
    /// Direction of the most recent J/L shuttle press: `-1` (J), `+1`
    /// (L), or `0` when there is none (the default, and after
    /// [`Self::stop`] / the K key). Together with
    /// [`Self::last_shuttle_press`] this decides whether the next
    /// press escalates a tier or restarts at tier 1 (see
    /// [`next_shuttle_rate`]).
    pub last_shuttle_dir: i32,
    /// When the most recent J/L shuttle press happened, as a monotonic
    /// [`Instant`] (the state has no egui clock of its own — `tick`
    /// gets its `dt` from the caller). `None` when there is no
    /// press to escalate from (the default, and after
    /// [`Self::stop`] / K). Real time is used by
    /// [`Self::shuttle_reverse`] / [`Self::shuttle_forward`]; the
    /// window comparison itself is factored into
    /// `apply_shuttle_press` so tests can pass synthetic instants.
    pub last_shuttle_press: Option<Instant>,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            playhead_sec: 0.0,
            duration_sec: 0.0,
            playing: false,
            fps: DEFAULT_FPS,
            rate: 1.0,
            loop_enabled: false,
            loop_in_sec: None,
            loop_out_sec: None,
            last_shuttle_dir: 0,
            last_shuttle_press: None,
        }
    }
}

impl TransportState {
    /// New stopped transport at `0.0` for a known `duration_sec` (sanitized:
    /// non-finite/negative becomes `0.0` = unknown) at `fps`
    /// (normalized: invalid becomes [`DEFAULT_FPS`], capped at [`MAX_FPS`]).
    pub fn new(duration_sec: f64, fps: f64) -> Self {
        Self {
            duration_sec: sanitize_duration(duration_sec),
            fps: normalize_fps(fps),
            ..Self::default()
        }
    }

    /// New stopped transport with a known duration at [`DEFAULT_FPS`]
    /// (the `preview::TransportState::new` shape).
    pub fn with_duration(duration_sec: f64) -> Self {
        Self::new(duration_sec, DEFAULT_FPS)
    }

    /// Set the duration (sanitized) and re-clamp the playhead into it.
    pub fn set_duration(&mut self, duration_sec: f64) {
        self.duration_sec = sanitize_duration(duration_sec);
        self.clamp_playhead();
    }

    /// Set the frame rate (normalized like [`Self::new`]).
    pub fn set_fps(&mut self, fps: f64) {
        self.fps = normalize_fps(fps);
    }

    /// Alias using the `preview.rs` / web spelling.
    pub fn set_frame_rate(&mut self, fps: f64) {
        self.set_fps(fps);
    }

    /// The effective frame rate: the stored `fps` normalized, so direct
    /// field writes of `0.0`/NaN still step by a sane amount.
    pub fn frame_rate(&self) -> f64 {
        normalize_fps(self.fps)
    }

    /// Seconds per frame at the effective frame rate (`1.0 / fps`).
    pub fn frame_seconds(&self) -> f64 {
        1.0 / self.frame_rate()
    }

    /// Frame index containing the playhead (`floor(playhead * fps)`).
    pub fn current_frame(&self) -> i64 {
        (self.playhead_sec.max(0.0) * self.frame_rate()).floor() as i64
    }

    /// Clamp the stored playhead into `[0.0, duration_sec]` (upper bound
    /// only when the duration is known) and sanitize the duration.
    pub fn clamp_playhead(&mut self) {
        self.duration_sec = sanitize_duration(self.duration_sec);
        self.playhead_sec = clamp_time(self.playhead_sec, self.duration_sec);
    }

    /// Seek to `sec`, clamped into the timeline, and return the clamped
    /// position. Does not change `playing`/`rate`: callers that want
    /// editor-style "seek pauses" (see [`handle_shortcuts`]) pause
    /// explicitly.
    pub fn seek_clamped(&mut self, sec: f64) -> f64 {
        self.duration_sec = sanitize_duration(self.duration_sec);
        self.playhead_sec = clamp_time(sec, self.duration_sec);
        self.playhead_sec
    }

    /// Alias for [`Self::seek_clamped`] with the `preview.rs` spelling
    /// (returns nothing).
    pub fn seek(&mut self, sec: f64) {
        self.seek_clamped(sec);
    }

    /// Seek by `delta_sec` (relative, clamped); a non-finite delta is a
    /// no-op. Returns the new playhead.
    pub fn seek_by(&mut self, delta_sec: f64) -> f64 {
        if delta_sec.is_finite() {
            self.seek_clamped(self.playhead_sec + delta_sec);
        }
        self.playhead_sec
    }

    /// Step by `delta_frames` frames at the effective fps (typically
    /// `+1`/`-1`): moves to the adjacent frame boundary in that direction,
    /// so stepping from a fractional-frame position lands on the next
    /// boundary rather than overshooting by a whole frame. Pauses and
    /// resets the shuttle rate to `1.0`, like editor frame-step keys.
    /// Returns the new playhead.
    pub fn step_frame(&mut self, delta_frames: i32) -> f64 {
        self.stop();
        self.clamp_playhead();
        if delta_frames == 0 {
            return self.playhead_sec;
        }
        let fps = self.frame_rate();
        // Tolerate float error when the playhead is exactly on a boundary
        // (mirrors the web stepEditingFrame epsilon).
        const EPS: f64 = 1e-7;
        let frame = self.playhead_sec * fps;
        let next = if delta_frames > 0 {
            (frame + EPS).floor() + delta_frames as f64
        } else {
            (frame - EPS).ceil() + delta_frames as f64
        };
        self.playhead_sec = clamp_time(next / fps, self.duration_sec);
        self.playhead_sec
    }

    /// Step one frame forward; see [`Self::step_frame`].
    pub fn step_forward(&mut self) -> f64 {
        self.step_frame(1)
    }

    /// Step one frame back; see [`Self::step_frame`].
    pub fn step_back(&mut self) -> f64 {
        self.step_frame(-1)
    }

    /// Play forward at normal speed: sets `rate` to `1.0` and `playing`,
    /// restarting from `0.0` when already at (or past) the end of a known
    /// duration.
    pub fn play(&mut self) {
        self.clamp_playhead();
        if self.duration_sec > 0.0 && self.playhead_sec >= self.duration_sec {
            self.playhead_sec = 0.0;
        }
        self.rate = 1.0;
        self.playing = true;
    }

    /// Pause, preserving the shuttle `rate`. Use [`Self::stop`] to also
    /// reset the rate to `1.0`.
    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Stop playback and reset the shuttle rate to `1.0`; the playhead
    /// does not move. This was the legacy K-key / shuttle-stop action:
    /// since T1319 `handle_shortcuts` K pauses at rate `0.0` via
    /// [`Self::apply_shuttle`] ([`ShuttleKey::Pause`]), while this
    /// reset-to-`1.0` stop remains for seek/step keys and direct
    /// callers. Also clears the shuttle-escalation tracking
    /// ([`Self::last_shuttle_dir`] / [`Self::last_shuttle_press`]), so
    /// the next J/L press restarts at tier 1 instead of resuming the
    /// pre-stop tier.
    pub fn stop(&mut self) {
        self.playing = false;
        self.rate = 1.0;
        self.last_shuttle_dir = 0;
        self.last_shuttle_press = None;
    }

    /// Alias for [`Self::stop`] under its shuttle name.
    pub fn shuttle_stop(&mut self) {
        self.stop();
    }

    /// Toggle looping (`loop_enabled`, the master switch) and return
    /// the new value; the `Shift+L` action (web `playback.toggleLoop`,
    /// `keyboard-shortcuts.ts:352`). The marked range (if any) is left
    /// untouched: while `loop_enabled` is true a valid marked range
    /// bounds the [`Self::tick`] wrap, otherwise the wrap is
    /// full-timeline. Toggling therefore needs no range/full variant —
    /// [`Self::tick`] selects by [`Self::effective_loop_range`].
    pub fn toggle_loop(&mut self) -> bool {
        self.loop_enabled = !self.loop_enabled;
        self.loop_enabled
    }

    /// Mark the loop-range start at `sec`, returning whether it was
    /// stored. `sec` must be finite and `>= 0.0`; when an out point is
    /// already stored, `sec` must also be `< loop_out_sec` (a valid
    /// range requires `in < out`). Any rejection leaves the state
    /// unchanged. The duration is not consulted: the point may be
    /// marked before the duration is known or beyond a later-shrunk
    /// duration (see [`Self::effective_loop_range`]). Setting the in
    /// point alone does not create a range; see [`Self::loop_range`].
    pub fn set_loop_in(&mut self, sec: f64) -> bool {
        if !sec.is_finite() || sec < 0.0 {
            return false;
        }
        if let Some(out) = self.loop_out_sec {
            if sec.partial_cmp(&out) != Some(std::cmp::Ordering::Less) {
                return false;
            }
        }
        // Normalize `-0.0` to `0.0`.
        self.loop_in_sec = Some(if sec == 0.0 { 0.0 } else { sec });
        true
    }

    /// Mark the loop-range end at `sec`, returning whether it was
    /// stored. `sec` must be finite and `>= 0.0`; when an in point is
    /// already stored, `sec` must also be `> loop_in_sec` (a valid
    /// range requires `in < out`). Any rejection leaves the state
    /// unchanged. The duration is not consulted (see
    /// [`Self::set_loop_in`]); setting the out point alone does not
    /// create a range.
    pub fn set_loop_out(&mut self, sec: f64) -> bool {
        if !sec.is_finite() || sec < 0.0 {
            return false;
        }
        if let Some(inn) = self.loop_in_sec {
            if sec.partial_cmp(&inn) != Some(std::cmp::Ordering::Greater) {
                return false;
            }
        }
        self.loop_out_sec = Some(if sec == 0.0 { 0.0 } else { sec });
        true
    }

    /// Move the stored loop in point by `delta_sec` (negative =
    /// earlier), clamping instead of rejecting (T1688), and return
    /// whether the stored value changed.
    ///
    /// * The endpoint must be set: with no in point marked this is a
    ///   no-op (`false`); nudging alone never creates a point (use
    ///   [`Self::set_loop_in`] / [`Self::set_loop_in_at_playhead`]).
    /// * Sanitizing: a non-finite or zero `delta_sec` is a no-op
    ///   (`false`, the stored endpoint preserved verbatim, like the
    ///   `seek_by` delta rule). The stored in point is read sanitized
    ///   (`sanitize_duration`: non-finite/negative counts as `0.0`,
    ///   this module's boundary convention), so a directly-written
    ///   invalid in point nudges from `0.0` and the clamped candidate
    ///   overwrites it. A candidate that overflows to `+inf` with no
    ///   finite upper bound to clamp to is likewise rejected
    ///   unchanged.
    /// * Clamps: the candidate `current + delta` is clamped into
    ///   `[0.0, out - MIN_LOOP_SEC]` when a *valid* out point is
    ///   stored (finite, `>= 0.0`; the ceiling is floored at `0.0` so
    ///   a pre-existing sub-minimum out at the timeline start lands
    ///   the in point on `0.0` rather than inverting the clamp), and
    ///   into `[0.0, ∞)` when no valid out point bounds it — the
    ///   duration is never consulted, mirroring [`Self::set_loop_in`]
    ///   (see [`Self::effective_loop_range`] for the duration clamp at
    ///   playback time). An invalid stored out point provides no
    ///   bound and is itself left untouched. Because this clamps
    ///   rather than rejecting (unlike `set_loop_in`), nudging a
    ///   pre-existing sub-[`MIN_LOOP_SEC`] range (reachable via the
    ///   plain setters) lands the in point exactly on
    ///   `out - MIN_LOOP_SEC` — for a positive delta on such a range
    ///   that is a step *backwards* onto the minimum boundary.
    ///
    /// Only `loop_in_sec` changes (normalized `-0.0` -> `0.0` like
    /// the setters); `loop_enabled`, the out point, the playhead and
    /// the duration are untouched, so this works whether or not
    /// looping is currently enabled.
    pub fn nudge_loop_in(&mut self, delta_sec: f64) -> bool {
        if !delta_sec.is_finite() || delta_sec == 0.0 {
            return false;
        }
        let Some(current) = self.loop_in_sec else {
            return false;
        };
        let upper = match self.loop_out_sec.and_then(valid_loop_endpoint) {
            Some(out) => (out - MIN_LOOP_SEC).max(0.0),
            None => f64::INFINITY,
        };
        let candidate = (sanitize_duration(current) + delta_sec).clamp(0.0, upper);
        if !candidate.is_finite() {
            return false;
        }
        let candidate = if candidate == 0.0 { 0.0 } else { candidate };
        if candidate == current {
            return false;
        }
        self.loop_in_sec = Some(candidate);
        true
    }

    /// Move the stored loop out point by `delta_sec` (negative =
    /// earlier), clamping instead of rejecting (T1688), and return
    /// whether the stored value changed. The mirror of
    /// [`Self::nudge_loop_in`]:
    ///
    /// * The endpoint must be set: with no out point marked this is a
    ///   no-op (`false`); nudging alone never creates a point (use
    ///   [`Self::set_loop_out`] / [`Self::set_loop_out_at_playhead`]).
    /// * Sanitizing: a non-finite or zero `delta_sec` is a no-op
    ///   (`false`, stored endpoint preserved verbatim). The stored
    ///   out point reads sanitized (`sanitize_duration`), and a
    ///   candidate overflowing to `+inf` is rejected unchanged (there
    ///   is no upper bound to clamp it to).
    /// * Clamps: the candidate `current + delta` is clamped into
    ///   `[in + MIN_LOOP_SEC, ∞)` when a *valid* in point is stored
    ///   (finite, `>= 0.0`), and into `[0.0, ∞)` when no valid in
    ///   point bounds it — the duration is never consulted, mirroring
    ///   [`Self::set_loop_out`], so the out point can be nudged past
    ///   a known duration exactly as it can be set there. An invalid
    ///   stored in point provides no bound and is left untouched.
    ///   Clamping (not rejecting) means nudging a pre-existing
    ///   sub-[`MIN_LOOP_SEC`] range lands the out point exactly on
    ///   `in + MIN_LOOP_SEC`.
    ///
    /// Only `loop_out_sec` changes; `loop_enabled`, the in point, the
    /// playhead and the duration are untouched.
    pub fn nudge_loop_out(&mut self, delta_sec: f64) -> bool {
        if !delta_sec.is_finite() || delta_sec == 0.0 {
            return false;
        }
        let Some(current) = self.loop_out_sec else {
            return false;
        };
        let lower = match self.loop_in_sec.and_then(valid_loop_endpoint) {
            Some(inn) => inn + MIN_LOOP_SEC,
            None => 0.0,
        };
        let candidate = (sanitize_duration(current) + delta_sec).clamp(lower, f64::INFINITY);
        if !candidate.is_finite() {
            return false;
        }
        let candidate = if candidate == 0.0 { 0.0 } else { candidate };
        if candidate == current {
            return false;
        }
        self.loop_out_sec = Some(candidate);
        true
    }

    /// Mark the loop in point at the playhead (T1688), returning
    /// whether it was stored — the [`Self::set_loop_in`] result.
    ///
    /// The playhead is read sanitized (`sanitize_duration`:
    /// non-finite/negative counts as `0.0`) and *not* clamped to the
    /// duration, mirroring `set_loop_in` (the point may sit past a
    /// later-shrunk duration; see [`Self::effective_loop_range`]). It
    /// is then clamped to at most `out - MIN_LOOP_SEC` (floored at
    /// `0.0`) when a valid out point is stored, and stored through
    /// [`Self::set_loop_in`], so the edge cases fall out of that
    /// setter's semantics:
    ///
    /// * playhead strictly inside the range (at least
    ///   [`MIN_LOOP_SEC`] before the out point): `in = playhead`;
    /// * playhead at or past the out point (or within
    ///   `MIN_LOOP_SEC` of it): `in = out - MIN_LOOP_SEC` instead of
    ///   the rejection a raw `set_loop_in(playhead)` would give;
    /// * no out point stored: `in = playhead` (a partial range, like
    ///   setting the in point alone);
    /// * an invalid stored out point (non-finite/negative, direct
    ///   field writes only): no clamp bound applies and
    ///   `set_loop_in`'s own validation decides — against a NaN out
    ///   point it rejects (`false`, state unchanged), against `+inf`
    ///   it stores the playhead.
    ///
    /// `loop_enabled`, the out point, the playhead and the duration
    /// are untouched. Clearing both endpoints remains
    /// [`Self::clear_loop_range`].
    pub fn set_loop_in_at_playhead(&mut self) -> bool {
        let playhead = sanitize_duration(self.playhead_sec);
        let candidate = match self.loop_out_sec.and_then(valid_loop_endpoint) {
            Some(out) => playhead.min((out - MIN_LOOP_SEC).max(0.0)),
            None => playhead,
        };
        self.set_loop_in(candidate)
    }

    /// Mark the loop out point at the playhead (T1688), returning
    /// whether it was stored — the [`Self::set_loop_out`] result. The
    /// mirror of [`Self::set_loop_in_at_playhead`]:
    ///
    /// * playhead strictly inside the range (at least
    ///   [`MIN_LOOP_SEC`] past the in point): `out = playhead`;
    /// * playhead at or before the in point (or within
    ///   `MIN_LOOP_SEC` of it): `out = in + MIN_LOOP_SEC` instead of
    ///   the rejection a raw `set_loop_out(playhead)` would give;
    /// * no in point stored: `out = playhead` (a partial range);
    /// * an invalid stored in point: no clamp bound applies and
    ///   `set_loop_out`'s own validation decides.
    ///
    /// The playhead is sanitized and not duration-clamped, exactly as
    /// in [`Self::set_loop_in_at_playhead`]; `loop_enabled`, the in
    /// point, the playhead and the duration are untouched.
    pub fn set_loop_out_at_playhead(&mut self) -> bool {
        let playhead = sanitize_duration(self.playhead_sec);
        let candidate = match self.loop_in_sec.and_then(valid_loop_endpoint) {
            Some(inn) => playhead.max(inn + MIN_LOOP_SEC),
            None => playhead,
        };
        self.set_loop_out(candidate)
    }

    /// Clear both marked loop-range endpoints. `loop_enabled`, the
    /// playhead and the duration are untouched, so with looping on the
    /// next [`Self::tick`] wrap is full-timeline again.
    pub fn clear_loop_range(&mut self) {
        self.loop_in_sec = None;
        self.loop_out_sec = None;
    }

    /// The marked `(in, out)` range, iff both endpoints are set and
    /// valid (finite, `>= 0.0`, `in < out`). This is the raw stored
    /// range: it ignores the duration and `loop_enabled`, and it
    /// validates direct field writes. Use
    /// [`Self::effective_loop_range`] for the range that bounds
    /// [`Self::tick`] at a given duration.
    pub fn loop_range(&self) -> Option<(f64, f64)> {
        let inn = self.loop_in_sec?;
        let out = self.loop_out_sec?;
        if inn.is_finite() && out.is_finite() && inn >= 0.0 && out > inn {
            Some((inn, out))
        } else {
            None
        }
    }

    /// The loop range that bounds [`Self::tick`] wrapping for
    /// `duration_sec`, purely (the stored endpoints are not mutated).
    ///
    /// Starts from [`Self::loop_range`]. An unknown duration
    /// (sanitized like [`Self::set_duration`]: non-finite or `<= 0.0`)
    /// yields the raw range unchanged. For a known duration the out
    /// point is clamped to it, so a duration shrink shortens — never
    /// removes — a range that still starts inside the timeline; if the
    /// clamped out point is not past the in point (the range sits
    /// wholly at/past the end) the result is `None` and ticking falls
    /// back to full-timeline looping. `loop_enabled` is not consulted.
    pub fn effective_loop_range(&self, duration_sec: f64) -> Option<(f64, f64)> {
        let (inn, out) = self.loop_range()?;
        let duration = sanitize_duration(duration_sec);
        if duration <= 0.0 {
            return Some((inn, out));
        }
        let effective_out = out.min(duration);
        if inn < effective_out {
            Some((inn, effective_out))
        } else {
            None
        }
    }

    /// Whether a marked loop range currently bounds looping: looping
    /// is enabled and [`Self::effective_loop_range`] at the stored
    /// [`Self::duration_sec`] is `Some`. The playhead position is
    /// irrelevant — a playhead before the range still counts as
    /// active (see [`Self::loop_progress`]).
    pub fn is_loop_range_active(&self) -> bool {
        self.loop_enabled && self.effective_loop_range(self.duration_sec).is_some()
    }

    /// Progress of the playhead through the effective loop range, for
    /// UI progress bars (T976): `Some(p)` with `p` in `0.0..=1.0` from
    /// [`loop_progress_for`] over
    /// [`Self::effective_loop_range`] at the stored
    /// [`Self::duration_sec`] — so a duration shrink shortens the
    /// denominator via the clamped out point. A playhead before the
    /// range in point reads `0.0`, one past the effective out point
    /// reads `1.0`. `None` when `loop_enabled` is false or there is
    /// no effective range (unset/partial/invalid range, or one lying
    /// wholly at/past a shrunk duration).
    pub fn loop_progress(&self) -> Option<f32> {
        if !self.loop_enabled {
            return None;
        }
        let (range_in, range_out) = self.effective_loop_range(self.duration_sec)?;
        Some(loop_progress_for(self.playhead_sec, range_in, range_out))
    }

    /// Seconds until the playhead reaches the effective loop-range
    /// out point (T976): `Some(range_out - playhead)` clamped to
    /// `>= 0.0`, over [`Self::effective_loop_range`] at the stored
    /// [`Self::duration_sec`]. At the in point this is the effective
    /// range length, at/past the out point it is `0.0`, and before
    /// the in point it exceeds the range length (it still counts the
    /// lead-in to the out point). `None` under the same conditions
    /// as [`Self::loop_progress`].
    pub fn loop_remaining_sec(&self) -> Option<f64> {
        if !self.loop_enabled {
            return None;
        }
        let (range_in, range_out) = self.effective_loop_range(self.duration_sec)?;
        // A NaN playhead reads as the range start, matching
        // `loop_progress_for` (progress `0.0`), so the two helpers
        // agree instead of one returning a full span and the other 0.
        let playhead = if self.playhead_sec.is_nan() {
            range_in
        } else {
            self.playhead_sec
        };
        Some((range_out - playhead).max(0.0))
    }

    /// UI-ready snapshot of the effective loop range (T1064): `None`
    /// exactly when [`Self::loop_progress`] is `None` (looping off, or
    /// no effective range — unset/partial/invalid, or one lying wholly
    /// at/past a shrunk duration); otherwise the effective range from
    /// [`Self::effective_loop_range`] at the stored
    /// [`Self::duration_sec`] bundled with the progress from
    /// [`Self::loop_progress`] and the remaining seconds from
    /// [`Self::loop_remaining_sec`], so a UI label/progress bar can
    /// read one snapshot instead of re-deriving the three helpers.
    pub fn loop_range_display(&self) -> Option<LoopRangeDisplay> {
        // Gate on `loop_progress` first so the `None` cases match it
        // exactly; the other two lookups share its conditions (enabled
        // + effective range present), so they agree whenever it does.
        let progress = self.loop_progress()?;
        let remaining_sec = self.loop_remaining_sec()?;
        let (in_sec, out_sec) = self.effective_loop_range(self.duration_sec)?;
        Some(LoopRangeDisplay {
            in_sec,
            out_sec,
            progress,
            remaining_sec,
        })
    }

    /// `"Loop mm:ss.s–mm:ss.s"` label for the effective loop range
    /// (T1064; e.g. `"Loop 00:12.0–00:34.5"`), built from
    /// [`Self::loop_range_display`] via [`format_transport_timecode`]
    /// — so the endpoints shown are the effective (duration-clamped)
    /// ones. Returns `"Loop off"` when there is no display snapshot
    /// ([`Self::loop_range_display`] is `None`), letting a UI render
    /// the label unconditionally.
    pub fn format_loop_range(&self) -> String {
        match self.loop_range_display() {
            Some(display) => format!(
                "Loop {}–{}",
                format_transport_timecode(display.in_sec),
                format_transport_timecode(display.out_sec)
            ),
            None => "Loop off".to_string(),
        }
    }

    /// Pure toolbar label for the loop status (T1213): the same string
    /// as [`Self::format_loop_range`] - `"Loop mm:ss.s–mm:ss.s"` (e.g.
    /// `"Loop 00:12.0–00:34.5"`) while [`Self::loop_range_display`] is
    /// `Some`, and `"Loop off"` otherwise (looping disabled, or an
    /// unset/partial/invalid effective range). Factored out so the
    /// label text is unit-testable without an egui frame; see
    /// [`render_loop_status_row`], which paints it as a visible label
    /// only in the `Some` case and as the toggle's tooltip otherwise.
    pub fn loop_status_label(&self) -> String {
        self.format_loop_range()
    }

    /// Shuttle-rate status label (T1717): [`shuttle_label`] applied
    /// to the stored [`Self::rate`] — `"0x"` at rate `0.0` (or a
    /// non-finite stored rate), otherwise `"{rate}x"` with the sign
    /// for reverse rates (e.g. `"1x"`, `"2.5x"`, `"-2x"`). Purely
    /// rate-derived: `playing` is not consulted, so a rate preserved
    /// across [`Self::pause`] still shows its multiplier.
    pub fn shuttle_status_label(&self) -> String {
        shuttle_label(self.rate)
    }

    /// Toggle play/pause (the Space action): pauses when playing in
    /// either direction, otherwise plays forward at normal speed.
    pub fn toggle_playing(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Alias for [`Self::toggle_playing`] under its shortcut name.
    pub fn toggle_play_pause(&mut self) {
        self.toggle_playing();
    }

    /// Set an explicit shuttle rate, clamped to
    /// `[-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE]`. A rate of `0.0` pauses;
    /// any other rate plays at that rate. Non-finite becomes `1.0`.
    /// This is the setter the J/L press path reuses, so it deliberately
    /// does not touch the escalation tracking fields.
    pub fn set_rate(&mut self, rate: f64) {
        let rate = if rate.is_finite() {
            rate.clamp(-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE)
        } else {
            1.0
        };
        self.rate = rate;
        self.playing = rate != 0.0;
    }

    /// One J/L shuttle press at instant `now` (thin state integration
    /// over the pure [`next_shuttle_rate`]): escalates to the next
    /// tier only when the previous press was in the same direction
    /// (`last_shuttle_dir == dir`) and happened within
    /// [`ESCALATION_WINDOW_MS`] of `now`; otherwise it restarts at
    /// tier 1 in `dir`. Records `dir`/`now` as the new last press and
    /// applies the result through [`Self::set_rate`] (which clamps to
    /// the [`MAX_SHUTTLE_RATE`]-bounded range and sets `playing` — the
    /// tier rates are never `0.0`, so a press always plays). K
    /// ([`Self::stop`]) clears the tracking, so the next press
    /// restarts at tier 1 regardless of timing.
    fn apply_shuttle_press(&mut self, dir: i32, now: Instant) {
        let dir = if dir < 0 { -1 } else { 1 };
        let same_dir_recent = self.last_shuttle_dir == dir
            && match self.last_shuttle_press {
                // `now >= last` guards the subtraction: a stored
                // instant in the future (direct field writes, synthetic
                // test times) reads as not recent, never a panic.
                Some(last) if now >= last => {
                    now.duration_since(last) <= Duration::from_millis(ESCALATION_WINDOW_MS)
                }
                _ => false,
            };
        let rate = next_shuttle_rate(self.rate, dir, same_dir_recent);
        self.last_shuttle_dir = dir;
        self.last_shuttle_press = Some(now);
        self.set_rate(rate);
    }

    /// J key: shuttle in reverse at tier 1 (`-1.0`), escalating
    /// through `-2.0`, `-4.0` (capped at [`MAX_SHUTTLE_RATE`]) on
    /// repeat presses within [`ESCALATION_WINDOW_MS`] of the previous
    /// J press. An opposite-direction press, an expired window, or a
    /// K/stop reset restarts at `-1.0`. See [`next_shuttle_rate`] for
    /// the web-mirrored tiers.
    pub fn shuttle_reverse(&mut self) {
        self.apply_shuttle_press(-1, Instant::now());
    }

    /// L key: shuttle forward at tier 1 (`1.0`), escalating through
    /// `2.0`, `4.0` (capped at [`MAX_SHUTTLE_RATE`]) on repeat presses
    /// within [`ESCALATION_WINDOW_MS`] of the previous L press. An
    /// opposite-direction press, an expired window, or a K/stop reset
    /// restarts at `1.0`. See [`next_shuttle_rate`] for the
    /// web-mirrored tiers.
    pub fn shuttle_forward(&mut self) {
        self.apply_shuttle_press(1, Instant::now());
    }

    /// Apply one J/K/L press via the stateless ladder (T1282): the new
    /// rate is [`shuttle_rate_after`] on the stored [`Self::rate`]
    /// (J [`ShuttleKey::Reverse`] one rung down [`SHUTTLE_LADDER`], K
    /// [`ShuttleKey::Pause`] to `0.0`, L [`ShuttleKey::Forward`] one
    /// rung up, with that helper's sanitize/snap/clamp rules), stored
    /// back in `rate`, with `playing` derived as `rate != 0.0` — the
    /// same playback fields [`Self::set_rate`] drives, so no separate
    /// shuttle-rate field exists. The playhead, duration, fps and loop
    /// state are untouched. Returns the new rate.
    ///
    /// Tracking fields: `Pause` clears the windowed-escalation
    /// tracking ([`Self::last_shuttle_dir`] /
    /// [`Self::last_shuttle_press`], like the K/stop reset in
    /// [`Self::stop`]); `Reverse`/`Forward` record their direction and
    /// `Instant::now()`, so the windowed `shuttle_reverse` /
    /// `shuttle_forward` path sees the last pressed direction. The
    /// ladder itself ignores that tracking and timing entirely.
    ///
    /// Integrator notes: this deliberately bypasses
    /// [`Self::set_rate`], whose [`MAX_SHUTTLE_RATE`] (4.0) clamp
    /// would flatten the `±8.0` rungs; the stored ladder rate is
    /// therefore observable as-is, but the next [`Self::tick`] still
    /// clamps `rate` to `±MAX_SHUTTLE_RATE` (rewriting it) until that
    /// cap is raised. Also, `Pause` here is *not* [`Self::stop`]:
    /// `Pause` sets rate `0.0` and pauses, `stop` resets rate to
    /// `1.0`. Since T1319 [`handle_shortcuts`] routes plain K to
    /// `apply_shuttle(ShuttleKey::Pause)` (replacing the legacy
    /// [`Self::shuttle_stop`] routing); `stop`/`shuttle_stop` and the
    /// windowed `shuttle_reverse`/`shuttle_forward` remain pub legacy
    /// APIs. Negative ladder rates are stored in `rate` here (with
    /// `playing` derived) - transport state only: grabbing frames /
    /// pumping reverse playback is the integrator's work (T1268 spec).
    pub fn apply_shuttle(&mut self, key: ShuttleKey) -> f64 {
        let rate = shuttle_rate_after(self.rate, key);
        self.rate = rate;
        self.playing = rate != 0.0;
        match key {
            ShuttleKey::Reverse => {
                self.last_shuttle_dir = -1;
                self.last_shuttle_press = Some(Instant::now());
            }
            ShuttleKey::Forward => {
                self.last_shuttle_dir = 1;
                self.last_shuttle_press = Some(Instant::now());
            }
            ShuttleKey::Pause => {
                self.last_shuttle_dir = 0;
                self.last_shuttle_press = None;
            }
        }
        rate
    }

    /// Advance the playhead by `dt_sec * rate` seconds when playing.
    ///
    /// - Not playing, or a non-positive/non-finite `dt_sec`: no-op.
    /// - Loop range: while `loop_enabled` and
    ///   [`Self::effective_loop_range`] at the current duration is
    ///   `Some((range_in, range_out))`, forward playback reaching
    ///   `range_out` wraps to `range_in` (and reverse playback crossing
    ///   below `range_in` wraps to the range end), preserving overshoot
    ///   modulo the range length and still playing — even when the
    ///   duration is unknown. Forward playback before `range_in` simply
    ///   enters the range; the wrap fires on reaching `range_out`. The
    ///   range is ignored while `loop_enabled` is false, and an unset
    ///   or invalid/shrunk-away range falls back to the full-timeline
    ///   behaviour below, unchanged.
    /// - Known duration: crossing the far end either wraps
    ///   (`loop_enabled`, preserving overshoot via `rem_euclid`, still
    ///   playing) or stops exactly at the end (`playing = false`, rate
    ///   reset to `1.0`). Reverse playback stops at `0.0` the same way.
    /// - Unknown duration (`0.0`): advances unbounded above; reverse
    ///   playback stops at `0.0`.
    ///
    /// Returns the (possibly updated) playhead.
    pub fn tick(&mut self, dt_sec: f64) -> f64 {
        if !self.playing || !dt_sec.is_finite() || dt_sec <= 0.0 {
            return self.playhead_sec;
        }
        self.clamp_playhead();
        self.fps = normalize_fps(self.fps);
        let rate = if self.rate.is_finite() && self.rate != 0.0 {
            self.rate.clamp(-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE)
        } else {
            1.0
        };
        self.rate = rate;
        let next = self.playhead_sec + dt_sec * rate;

        // Marked-range wrap (master switch `loop_enabled` required):
        // forward reaching the effective out point, or reverse crossing
        // below the in point, cycles within the range with overshoot
        // preserved modulo its length. Any other tick just advances
        // (clamped, which is a no-op for these in-range landings). With
        // no valid effective range this is skipped and the
        // full-timeline branches below run exactly as before.
        if self.loop_enabled {
            if let Some((range_in, range_out)) =
                self.effective_loop_range(self.duration_sec)
            {
                let range_len = range_out - range_in;
                if (rate > 0.0 && next >= range_out) || (rate < 0.0 && next < range_in) {
                    self.playhead_sec =
                        range_in + (next - range_in).rem_euclid(range_len);
                } else {
                    self.playhead_sec = clamp_time(next, self.duration_sec);
                }
                return self.playhead_sec;
            }
        }

        if self.duration_sec <= 0.0 {
            if rate < 0.0 && next <= 0.0 {
                self.playhead_sec = 0.0;
                self.stop();
            } else {
                self.playhead_sec = next.max(0.0);
            }
            return self.playhead_sec;
        }

        if next >= self.duration_sec {
            if self.loop_enabled {
                self.playhead_sec = next.rem_euclid(self.duration_sec);
            } else {
                self.playhead_sec = self.duration_sec;
                self.stop();
            }
        } else if next <= 0.0 {
            if self.loop_enabled && rate < 0.0 {
                self.playhead_sec = next.rem_euclid(self.duration_sec);
            } else {
                self.playhead_sec = 0.0;
                if rate < 0.0 {
                    self.stop();
                }
            }
        } else {
            self.playhead_sec = next;
        }
        self.playhead_sec
    }
}

// ---------------------------------------------------------------------------
// Timeline view state
// ---------------------------------------------------------------------------

/// Zoom/scroll state for a timeline viewport, owned by the caller and
/// separate from the transport (which knows time, not pixels).
///
/// `time_to_x`/`x_to_time` convert between timeline seconds and viewport
/// pixels: `x = sec * px_per_sec - scroll_x`. The `timeline.rs` widget
/// instead uses an egui `ScrollArea` and paints at
/// `origin_x + sec * px_per_sec`; an integrator using that widget can
/// mirror its scroll offset into `scroll_x` here, or use this state with a
/// manually scrolled painter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineViewState {
    /// Zoom in pixels per second, clamped to
    /// [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`] by the methods here.
    pub px_per_sec: f32,
    /// Horizontal scroll offset in pixels (`>= 0`): content x of the
    /// viewport's left edge.
    pub scroll_x: f32,
}

impl Default for TimelineViewState {
    fn default() -> Self {
        Self {
            px_per_sec: DEFAULT_PX_PER_SEC,
            scroll_x: 0.0,
        }
    }
}

impl TimelineViewState {
    pub fn new() -> Self {
        Self::default()
    }

    /// New view state at `px_per_sec` (sanitized like
    /// [`Self::set_px_per_sec`]) scrolled to the start.
    pub fn with_px_per_sec(px_per_sec: f32) -> Self {
        Self {
            px_per_sec: sanitize_px_per_sec(px_per_sec),
            scroll_x: 0.0,
        }
    }

    /// Re-sanitize both fields in place: zoom clamped into range
    /// (invalid becomes [`DEFAULT_PX_PER_SEC`]), scroll clamped to `>= 0`
    /// (invalid becomes `0.0`). Use after direct field writes.
    pub fn clamp(&mut self) {
        self.px_per_sec = sanitize_px_per_sec(self.px_per_sec);
        self.scroll_x = sanitize_scroll_x(self.scroll_x);
    }

    /// Set the zoom (clamped; invalid becomes [`DEFAULT_PX_PER_SEC`]) and
    /// return the stored value.
    pub fn set_px_per_sec(&mut self, px_per_sec: f32) -> f32 {
        self.px_per_sec = sanitize_px_per_sec(px_per_sec);
        self.px_per_sec
    }

    /// Multiply the zoom by `factor` (clamped; a non-positive/non-finite
    /// factor only re-sanitizes) and return the stored zoom.
    pub fn zoom_by(&mut self, factor: f32) -> f32 {
        self.clamp();
        if factor.is_finite() && factor > 0.0 {
            self.px_per_sec = (self.px_per_sec * factor).clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC);
        }
        self.px_per_sec
    }

    /// Zoom in one [`ZOOM_FACTOR`] step (clamped at [`MAX_PX_PER_SEC`]).
    pub fn zoom_in(&mut self) -> f32 {
        self.zoom_by(ZOOM_FACTOR)
    }

    /// Zoom out one [`ZOOM_FACTOR`] step (clamped at [`MIN_PX_PER_SEC`]).
    pub fn zoom_out(&mut self) -> f32 {
        self.zoom_by(1.0 / ZOOM_FACTOR)
    }

    /// Zoom so a `duration_sec` timeline plus `viewport_width_px` fit the
    /// viewport width exactly, and scroll back to the start. A
    /// non-positive/non-finite duration or width only re-sanitizes.
    /// Returns the stored zoom.
    pub fn zoom_to_fit(&mut self, duration_sec: f64, viewport_width_px: f32) -> f32 {
        if duration_sec.is_finite()
            && duration_sec > 0.0
            && viewport_width_px.is_finite()
            && viewport_width_px > 0.0
        {
            self.px_per_sec = sanitize_px_per_sec(viewport_width_px / duration_sec as f32);
            self.scroll_x = 0.0;
        } else {
            self.clamp();
        }
        self.px_per_sec
    }

    /// Reset zoom to [`DEFAULT_PX_PER_SEC`] and scroll to the start.
    pub fn reset_zoom(&mut self) {
        self.px_per_sec = DEFAULT_PX_PER_SEC;
        self.scroll_x = 0.0;
    }

    /// Set the scroll offset (clamped to `>= 0`; invalid becomes `0.0`)
    /// and return the stored value.
    pub fn set_scroll_x(&mut self, scroll_x: f32) -> f32 {
        self.scroll_x = sanitize_scroll_x(scroll_x);
        self.scroll_x
    }

    /// Scroll by `dx` pixels (clamped to `>= 0`) and return the new offset.
    pub fn scroll_by(&mut self, dx: f32) -> f32 {
        if dx.is_finite() {
            self.set_scroll_x(self.scroll_x + dx)
        } else {
            self.clamp();
            self.scroll_x
        }
    }

    /// Viewport x (pixels, relative to the viewport's left edge) for
    /// timeline time `sec`: `sec * px_per_sec - scroll_x`. Negative times
    /// sanitize to `0.0` first; an invalid stored zoom falls back via
    /// [`Self::clamp`]-equivalent sanitization without mutating.
    pub fn time_to_x(&self, sec: f64) -> f32 {
        let sec = if sec.is_finite() && sec > 0.0 {
            sec
        } else {
            0.0
        };
        sec as f32 * sanitize_px_per_sec(self.px_per_sec) - sanitize_scroll_x(self.scroll_x)
    }

    /// Timeline time (seconds, `>= 0`) at viewport x `x`:
    /// `(x + scroll_x) / px_per_sec`. Inverse of [`Self::time_to_x`]
    /// (up to the `>= 0` clamp).
    pub fn x_to_time(&self, x: f32) -> f64 {
        if !x.is_finite() {
            return 0.0;
        }
        ((x + sanitize_scroll_x(self.scroll_x)) / sanitize_px_per_sec(self.px_per_sec)).max(0.0)
            as f64
    }

    /// `(start_sec, end_sec)` visible in a viewport `viewport_width_px`
    /// wide at the current zoom/scroll. An invalid width yields the empty
    /// range at the left edge.
    pub fn visible_range(&self, viewport_width_px: f32) -> (f64, f64) {
        let start = self.x_to_time(0.0);
        let width = if viewport_width_px.is_finite() && viewport_width_px > 0.0 {
            viewport_width_px
        } else {
            0.0
        };
        (start, start + width as f64 / sanitize_px_per_sec(self.px_per_sec) as f64)
    }
}

// ---------------------------------------------------------------------------
// Keyboard shortcuts
// ---------------------------------------------------------------------------

/// Lock recovering from poisoning: app state must stay usable even if a
/// thread panicked while holding it (mirrors `mcp_server::lock()`).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The timeline canvas widget's egui id (T962, A11Y-AUDIT §1.4), recorded
/// every frame by `timeline::timeline_ui_readonly` via
/// [`register_canvas_id`] right after it allocates the canvas. A plain
/// slot instead of threading the id through every caller of
/// [`handle_shortcuts`]: the canvas id is stable while the layout is, and
/// [`handle_shortcuts`] runs before the timeline panel each frame, so it
/// reads the previous frame's registration — fine, because the id does not
/// change frame-to-frame and the canvas cannot hold focus on the very
/// first frame, before any registration.
///
/// T2176: egui [`Id`]s are structural hashes (parent `Ui` id plus the
/// auto-id salt), independent of which [`Context`] instance produced
/// them, so two different widgets in two different contexts can carry
/// the *same* numeric id when they sit at the same structural position
/// — e.g. the timeline test's canvas (first allocation in the first
/// child `Ui` of a `CentralPanel`) and a slider in another test's
/// context (first allocation in `Slider`'s horizontal child `Ui` of a
/// `CentralPanel`). A purely process-wide slot therefore aliased a
/// focused slider *as* the canvas for [`handle_shortcuts`] running in
/// another context on another thread, and the arrows were consumed
/// here as well as adjusting the slider. [`register_canvas_id`] hence
/// also records the id in a driving-thread slot
/// (`THREAD_TIMELINE_CANVAS_ID`), and [`canvas_id`] prefers the calling
/// thread's registration: an egui frame is driven on one thread (the
/// app calls [`handle_shortcuts`] and renders the timeline panel in
/// the same `editor_ui` pass), so the thread-scoped value is the
/// registration belonging to the caller's own context, while the
/// process-wide slot remains as the fallback for a calling thread
/// that has never registered (previous behaviour).
static TIMELINE_CANVAS_ID: OnceLock<Mutex<Option<Id>>> = OnceLock::new();

thread_local! {
    /// Canvas id most recently registered on the calling thread
    /// (T2176, see `TIMELINE_CANVAS_ID`).
    static THREAD_TIMELINE_CANVAS_ID: RefCell<Option<Id>> = RefCell::new(None);
}

/// Record the timeline canvas widget's egui id (see `TIMELINE_CANVAS_ID`).
/// Called every frame by the timeline widget after allocating its canvas;
/// overwrites with the same value while the layout is stable. Recorded
/// for the calling thread and process-wide (T2176).
pub fn register_canvas_id(id: Id) {
    THREAD_TIMELINE_CANVAS_ID.with(|slot| *slot.borrow_mut() = Some(id));
    let slot = TIMELINE_CANVAS_ID.get_or_init(|| Mutex::new(None));
    *lock(slot) = Some(id);
}

/// The registered timeline canvas id, if any (see
/// [`register_canvas_id`]): the calling thread's registration when it
/// has one, else the most recent process-wide registration (T2176).
pub fn canvas_id() -> Option<Id> {
    let local = THREAD_TIMELINE_CANVAS_ID.with(|slot| *slot.borrow());
    if local.is_some() {
        return local;
    }
    let slot = TIMELINE_CANVAS_ID.get_or_init(|| Mutex::new(None));
    *lock(slot)
}

/// Pure focus-aware consumption predicate for [`handle_shortcuts`] (T962,
/// A11Y-AUDIT §1.4): may `key` be consumed from the input given the
/// currently focused widget `focused` and the registered timeline canvas
/// id `canvas`?
///
/// - Focus-sensitive keys (`Space`, `ArrowLeft`, `ArrowRight`, `Home`,
///   `End` — plain and Shift chords share the same `Key` here) are
///   consumed only when nothing is focused, or when the focused widget
///   *is* the timeline canvas. Any other focused widget keeps them:
///   `Space` activates a focused button and arrows adjust a focused
///   slider instead of toggling play / stepping the playhead.
/// - Every other key (`J`/`K`/`L`, `=`/`-` zoom, Alt+brackets) is
///   always consumed: egui widgets do not activate or adjust on
///   those keys by default.
///   (A focused *text* edit is handled separately, before this predicate
///   is consulted — see [`handle_shortcuts`].)
///
/// With `focused == None` (the un-focused default path) every key is
/// consumed, exactly as before T962.
pub fn should_consume_for_focus(focused: Option<Id>, canvas: Option<Id>, key: Key) -> bool {
    match key {
        Key::Space | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End => {
            focused.is_none() || focused == canvas
        }
        _ => true,
    }
}

/// Whether the focused widget `id` is a text-editing widget (T962).
///
/// egui 0.29's [`Context::wants_keyboard_input`] cannot be used for the
/// text-field guard in [`handle_shortcuts`]: there it is simply
/// `focused().is_some()` (`context.rs:2576`), i.e. *any* focused widget
/// counts, so a blanket early-return on it would also block the
/// J/K/L/zoom keys on a focused button and the transport keys on the
/// focused timeline canvas. A real [`egui::TextEdit`] (and anything
/// embedding one, e.g. `DragValue`) instead stores a persisted
/// `TextEditState` under its focus id every frame it is created
/// (`text_edit/builder.rs:768` in egui 0.29.1), so probing for that state
/// under the focused id distinguishes text focus from button/slider/
/// canvas focus. A miss (no such state) safely reads as non-text.
fn focused_is_text_edit(ctx: &Context, id: Id) -> bool {
    egui::widgets::text_edit::TextEditState::load(ctx, id).is_some()
}

/// Consume one key press from `input`, returning whether it was present.
///
/// Exact-modifier matching (T744 P0-1 / T748): the press must have
/// `shift == shift` (the caller picks the plain or the Shift chord) and
/// no `alt`/`ctrl`/`command`/`mac_cmd` at all. Previously Shift/Alt were
/// tolerated, so e.g. `Shift+Left` collapsed to a frame step and `Alt+L`
/// to shuttle-forward (T744 §4). `Alt`/`Ctrl`/`Cmd` combos never match
/// here and are left unconsumed for app-level handlers elsewhere.
/// Repeat events only count when `allow_repeat` (frame/second stepping
/// and zooming feel right held down; play/pause, shuttle and loop
/// toggles must not re-fire on OS key-repeat). This is the minimal
/// `consume_key`-style pattern with the repeat and modifier filters
/// `InputState::key_pressed` cannot express.
fn take_key_press(input: &mut InputState, key: Key, allow_repeat: bool, shift: bool) -> bool {
    let mut found = false;
    input.events.retain(|event| {
        let is_match = matches!(
            event,
            Event::Key {
                key: ev_key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if *ev_key == key
                && (allow_repeat || !*repeat)
                && exact_modifiers_match(modifiers, shift)
        );
        found |= is_match;
        !is_match
    });
    found
}

/// Consume plain J/K/L presses from `input` and return the winning
/// [`ShuttleKey`] (T1319), or `None` when no plain J/K/L press is
/// present.
///
/// One scan via [`shuttle_key_for`] (exact plain modifiers, so
/// `Shift+L` - the loop toggle - and every Alt/Ctrl/Cmd chord stay in
/// the input for their own handlers), requiring `repeat == false`
/// (OS repeats never count, as with the former per-key
/// `take_key_press` shuttle calls). Every matching press is consumed
/// even when several land in one frame; the winner mirrors the
/// former `handle_shortcuts` branch priority among the shuttle keys:
/// Pause (`K`) beats Reverse (`J`) beats Forward (`L`). The text-edit
/// gate in [`handle_shortcuts`] runs before this scan (unchanged).
fn take_shuttle_press(input: &mut InputState) -> Option<ShuttleKey> {
    let mut found: Option<ShuttleKey> = None;
    input.events.retain(|event| {
        let matched = match event {
            Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } => shuttle_key_for(*key, *modifiers),
            _ => None,
        };
        if let Some(matched) = matched {
            found = Some(match (found, matched) {
                (Some(ShuttleKey::Pause), _) | (_, ShuttleKey::Pause) => ShuttleKey::Pause,
                (Some(ShuttleKey::Reverse), _) => ShuttleKey::Reverse,
                _ => matched,
            });
            false
        } else {
            true
        }
    });
    found
}

/// Consume Alt+bracket loop-trim presses from `input` and return the
/// [`LoopNudge`] to apply (T1688), or `None` when no `Alt+[` /
/// `Alt+]` press (with or without Shift) is present.
///
/// One scan via [`loop_nudge_key`] (Alt required, Ctrl/Cmd
/// disqualify). Unlike the J/K/L shuttle scan, OS repeats *do* count:
/// a held Alt+bracket keeps nudging by [`LOOP_NUDGE_STEP_SEC`] per
/// repeat event, like the held frame-step and zoom keys. Every
/// matching press is consumed even when several land in one frame;
/// the first one in the frame wins (the `handle_shortcuts`
/// one-action-per-call rule), the rest are dropped. Plain brackets
/// never match here — exact-plain `[/]` are consumed by the app poll
/// for previous/next edit-point seeks (T2967; the widget's former
/// plain-bracket cycling was removed in T2974), while
/// `Alt+brackets` (±Shift) are modifier-distinct and remain the
/// loop-nudge chords — and the text-edit gate in
/// [`handle_shortcuts`] runs before this scan (unchanged).
fn take_loop_nudge_press(input: &mut InputState) -> Option<LoopNudge> {
    let mut found: Option<LoopNudge> = None;
    input.events.retain(|event| {
        let matched = match event {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => loop_nudge_key(*key, *modifiers),
            _ => None,
        };
        if let Some(matched) = matched {
            if found.is_none() {
                found = Some(matched);
            }
            false
        } else {
            true
        }
    });
    found
}

/// Apply the transport/timeline keyboard shortcuts for this frame.
///
/// Call once per frame, before the widgets that should not see these keys:
///
/// | Key               | Action                                   |
/// |-------------------|------------------------------------------|
/// | `Space`           | play/pause ([`TransportState::toggle_playing`]) |
/// | `J`               | shuttle reverse one ladder rung ([`TransportState::apply_shuttle`] [`ShuttleKey::Reverse`]) |
/// | `K`               | shuttle pause at rate 0 ([`TransportState::apply_shuttle`] [`ShuttleKey::Pause`]) |
/// | `L`               | shuttle forward one ladder rung ([`TransportState::apply_shuttle`] [`ShuttleKey::Forward`]) |
/// | `Shift+L`         | toggle loop ([`TransportState::toggle_loop`]) |
/// | `Alt+[`           | move loop in 0.1s earlier ([`TransportState::nudge_loop_in`]) |
/// | `Alt+Shift+[`     | move loop in 1s earlier (Shift = x10 step) |
/// | `Alt+]`           | move loop out 0.1s later ([`TransportState::nudge_loop_out`]) |
/// | `Alt+Shift+]`     | move loop out 1s later (Shift = x10 step) |
/// | `←` / `→`         | step one frame back/forward (repeats held) |
/// | `Shift+←`/`Shift+→` | seek −1s/+1s and stop (repeats held)   |
/// | `Home`/`End`      | seek to start/end and stop           |
/// | `=` / `+` (`Shift+=`) / `-` | zoom timeline in/out (repeats held) |
///
/// Exact-modifier dispatch (T748, fixing T744 §4 modifier collapse):
/// plain chords require no Shift/Alt/Ctrl/Cmd; Shift chords require
/// Shift and nothing else. Web parity:
/// `keyboard-shortcuts.ts` plain `space`/`j`/`k`/`l`/`arrowleft`/
/// `arrowright`/`home`/`end` (L152,162,172,182,192,202,252,262),
/// `shift+arrowleft`/`shift+arrowright` = ±1s (L212,222),
/// `shift+l` = toggle loop (L352). `Shift+=` is kept as the documented
/// `+` zoom alias (the help panel lists `+/=`); `Shift+-` is a no-op.
/// Plain J/K/L presses go through the stateless T1282 ladder via
/// [`TransportState::apply_shuttle`] (T1319; [`shuttle_key_for`] /
/// `take_shuttle_press`): J one rung down [`SHUTTLE_LADDER`], K to
/// `0`, L one rung up (see [`shuttle_rate_after`] for the
/// sanitize/snap rules; no [`ESCALATION_WINDOW_MS`] window and no
/// opposite-direction restart at tier 1). This replaces the legacy
/// windowed T901 routing through [`TransportState::shuttle_reverse`] /
/// [`TransportState::shuttle_forward`] / [`TransportState::shuttle_stop`]
/// (those pub APIs and [`next_shuttle_rate`] remain for direct
/// callers). `Shift+L` is unchanged: it still toggles loop and never
/// shuttles (`shuttle_key_for(Key::L, shift)` is `None`). OS
/// key-repeats never count as J/K/L presses.
///
/// Loop trim (T1688): `Alt+[` / `Alt+]` (and their Shift x10 forms,
/// below the toggle in priority) expand the marked range by moving
/// the in point earlier / the out point later via
/// [`TransportState::nudge_loop_in`] / [`TransportState::nudge_loop_out`]
/// ([`loop_nudge_key`]), clamped to `>= 0` and a [`MIN_LOOP_SEC`]
/// minimum range; held repeats keep nudging, like the zoom keys. Only
/// the expanding direction is bound to a key — shrinking is the
/// direct nudge/set-at-playhead API. Plain `[`/`]` are untouched here
/// (exact-plain only: since T2967 the app poll consumes them for
/// previous/next edit-point seeks, and the timeline widget's former
/// plain-bracket cycling was removed in T2974), and `Alt+arrows` stay
/// with that widget's clip nudge; the `Alt+bracket` (±Shift) chords are
/// modifier-distinct from the exact-plain app-poll chords, so they
/// remain the loop-trim chords here. The press is consumed (`true`)
/// even when the nudge itself is a no-op (no such endpoint marked), and the
/// endpoints move whether or not `loop_enabled` is set — both
/// mirroring the plain loop setters. Timeline drag-trimming of the
/// loop range is a follow-up, not done here.
///
/// Notes:
/// - Returns `false` without consuming anything while a *text* edit has
///   focus (see `focused_is_text_edit`; egui 0.29's
///   [`Context::wants_keyboard_input`] is any-focus, not text-only, so it
///   cannot serve as this guard).
/// - Focus-aware consumption (T962, A11Y-AUDIT §1.4): `Space`, arrows
///   (plain and Shift) and `Home`/`End` are not consumed (and do not act)
///   while a non-canvas widget holds focus
///   ([`should_consume_for_focus`]), so a focused button still activates
///   on `Space` and a focused slider still adjusts on arrows instead of
///   toggling play / stepping the playhead here. When nothing is focused,
///   or the registered timeline canvas itself is focused (see
///   [`register_canvas_id`]), those keys behave exactly as before. The
///   J/K/L letters, `=`/`-` zoom keys and Alt+bracket loop trim are
///   consumed regardless of non-text focus: no egui widget
///   activates/adjusts on them by default.
/// - Otherwise matching presses are consumed from the input.
/// - K behaviour delta (T1319): plain K now pauses at rate `0.0`
///   (`apply_shuttle(Pause)`: `rate == 0.0`, `playing == false`, and
///   the shuttle tracking fields cleared) instead of the legacy
///   `shuttle_stop` (rate reset to `1.0`). A following L/J therefore
///   steps from `0` (`0 -> 1` / `0 -> -1`). More generally the ladder
///   steps from the *stored* rate: from the default stopped rate
///   `1.0`, the first L goes to `2.0` and the first J to `0.0`
///   (paused), where the windowed path restarted at tier 1.
/// - Transport state only (T1319): negative ladder rates are stored
///   in `rate` with `playing` derived - grabbing frames / pumping
///   reverse playback is the integrator's work (T1268 spec), not
///   done here.
/// - At most one action fires per call (priority in the order above):
///   `Space` beats `K` beats `J`/`L` beat loop toggle, which beats
///   Alt+bracket loop trim, which beats stepping/±1s seeks, Home/End
///   and zoom; held arrows/zoom/Alt+bracket keys simply fire again
///   next frame.
/// - `Alt`+anything *except the brackets* (T1688), `Ctrl`/`Cmd`+
///   anything, and the unbound Shift chords (`Shift+Space`,
///   `Shift+J`, `Shift+K`) are no-ops here and are left unconsumed:
///   Alt/Ctrl/Cmd combos belong to app-level handlers elsewhere
///   (web's `Alt+J`/`Alt+L` cuts, `Alt+arrows` nudges and `Shift+K`
///   add-edit have no native transport op yet, so they must not fall
///   through to the plain shuttle/step actions). `Alt+[`/`Alt+]`
///   (with or without Shift) are the one Alt exception: loop trim,
///   above.
pub fn handle_shortcuts(
    ctx: &Context,
    transport: &mut TransportState,
    view: &mut TimelineViewState,
) -> bool {
    // Text-input guard (T962): only a focused *text* edit blocks every
    // shortcut here, so typing `j`/`k`/`l`/`=`/`-` into a field cannot
    // shuttle/zoom. This replaces the former blanket
    // `ctx.wants_keyboard_input()` early-return, which in egui 0.29 is
    // `focused().is_some()` for *any* widget (see
    // `focused_is_text_edit`): keeping it verbatim would block the
    // letters/zoom on a focused button and every key on the focused
    // timeline canvas. Non-text focus is handled per-key below via
    // `should_consume_for_focus`.
    let focused = ctx.memory(|m| m.focused());
    let registered_canvas = canvas_id();
    if let Some(focused_id) = focused {
        if Some(focused_id) != registered_canvas && focused_is_text_edit(ctx, focused_id) {
            return false;
        }
    }

    // Exact modifiers only (see `take_key_press`): plain = no
    // Shift/Alt/Ctrl/Cmd, Shift chords = Shift alone; the one Alt
    // exception is the bracket scan (`loop_nudge_key`: Alt required,
    // Ctrl/Cmd disqualify, Shift = x10). Chords queried nowhere below
    // (`Shift+Space`/`Shift+J`/`Shift+K`, other Alt+anything,
    // Ctrl/Cmd+anything) stay unconsumed and fire nothing here.
    let (
        space,
        shuttle_key,
        loop_toggle,
        loop_nudge,
        left,
        right,
        second_back,
        second_forward,
        home,
        end,
        zoom_in,
        zoom_out,
    ) = ctx.input_mut(|input| {
        let zoom_in_plain = take_key_press(input, Key::Equals, true, false);
        let zoom_in_shift = take_key_press(input, Key::Equals, true, true);
        // T1319: plain J/K/L via one shuttle scan (`shuttle_key_for`,
        // exact plain modifiers, OS repeats dropped, all matching
        // presses consumed). Runs before the Shift+L take below, which
        // it cannot match (`Shift+L` is not a shuttle key), so the
        // loop toggle chord is unaffected.
        let shuttle_key = take_shuttle_press(input);
        // T1688: Alt+bracket loop trim via one scan (`loop_nudge_key`,
        // Alt required so no other take below can match these chords;
        // repeats allowed, held-press nudging like zoom). Plain
        // brackets never match here: exact-plain `[/]` are the app
        // poll's edit-point seeks (T2967; widget cycling removed
        // in T2974), and Alt+brackets are modifier-distinct.
        let loop_nudge = take_loop_nudge_press(input);
        // Focus-sensitive keys (Space/arrows/Home/End, plain *and* Shift
        // chords) are only taken when `should_consume_for_focus` allows
        // it for the current focus — short-circuiting `&&` leaves the
        // press in the input for the focused widget when it does not.
        // J/K/L and `=`/`-` zoom are taken regardless of non-text focus.
        (
            should_consume_for_focus(focused, registered_canvas, Key::Space)
                && take_key_press(input, Key::Space, false, false),
            shuttle_key,
            take_key_press(input, Key::L, false, true),
            loop_nudge,
            should_consume_for_focus(focused, registered_canvas, Key::ArrowLeft)
                && take_key_press(input, Key::ArrowLeft, true, false),
            should_consume_for_focus(focused, registered_canvas, Key::ArrowRight)
                && take_key_press(input, Key::ArrowRight, true, false),
            should_consume_for_focus(focused, registered_canvas, Key::ArrowLeft)
                && take_key_press(input, Key::ArrowLeft, true, true),
            should_consume_for_focus(focused, registered_canvas, Key::ArrowRight)
                && take_key_press(input, Key::ArrowRight, true, true),
            should_consume_for_focus(focused, registered_canvas, Key::Home)
                && take_key_press(input, Key::Home, false, false),
            should_consume_for_focus(focused, registered_canvas, Key::End)
                && take_key_press(input, Key::End, false, false),
            zoom_in_plain | zoom_in_shift,
            take_key_press(input, Key::Minus, true, false),
        )
    });

    if space {
        transport.toggle_playing();
        true
    } else if let Some(shuttle_key) = shuttle_key {
        // T1319: plain J/K/L walk the T1282 ladder (J Reverse / K
        // Pause at 0 / L Forward) instead of the legacy windowed
        // shuttle_reverse/shuttle_forward/shuttle_stop path.
        transport.apply_shuttle(shuttle_key);
        true
    } else if loop_toggle {
        transport.toggle_loop();
        true
    } else if let Some(loop_nudge) = loop_nudge {
        // T1688: Alt+brackets expand the marked range (in earlier /
        // out later; Shift x10 already folded into the delta by
        // `loop_nudge_key`). Consumed even when the nudge is a no-op
        // (endpoint unset / already clamped), like zoom at its clamp.
        match loop_nudge {
            LoopNudge::In(delta_sec) => {
                transport.nudge_loop_in(delta_sec);
            }
            LoopNudge::Out(delta_sec) => {
                transport.nudge_loop_out(delta_sec);
            }
        }
        true
    } else if left {
        transport.step_frame(-1);
        true
    } else if right {
        transport.step_frame(1);
        true
    } else if second_back {
        // Web `playback.secondBack`: ±1s seek (its `seek` pauses);
        // `stop()` mirrors the frame-step/Home/End seek keys here.
        transport.seek_by(-1.0);
        transport.stop();
        true
    } else if second_forward {
        transport.seek_by(1.0);
        transport.stop();
        true
    } else if home {
        transport.seek_clamped(0.0);
        transport.stop();
        true
    } else if end {
        transport.seek_clamped(transport.duration_sec);
        transport.stop();
        true
    } else if zoom_in {
        view.zoom_in();
        true
    } else if zoom_out {
        view.zoom_out();
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Transport toolbar row
// ---------------------------------------------------------------------------

/// Loop controls for a transport toolbar row (T1213): the loop toggle
/// button, then - next to it - the loop status label and progress.
///
/// This file had no toolbar render function (and no loop toggle
/// button) before T1213, so the row is added here whole; call it once
/// per frame inside the caller's toolbar `Ui` (e.g. an existing
/// `ui.horizontal` row). Layout, left to right:
///
/// - Toggle button: `"Loop on"` while [`TransportState::loop_enabled`]
///   is set, `"Loop"` otherwise (the state-dependent label style of
///   the preview transport's Play/Pause button); a click calls
///   [`TransportState::toggle_loop`].
/// - Status, only while [`TransportState::loop_range_display`] is
///   `Some` (looping on with an effective range): a visible
///   [`TransportState::loop_status_label`] label
///   (`"Loop 00:12.0–00:34.5"`) plus a small progress bar
///   ([`egui::ProgressBar`], 80px wide, at the snapshot's progress),
///   then a `"Clear loop"` small button whose click calls
///   [`TransportState::clear_loop_range`] (which leaves
///   `loop_enabled` untouched, so looping falls back to
///   full-timeline). The display snapshot is re-read after the toggle
///   click, so the label/progress appear (or vanish) on the same
///   frame the toggle changes state.
/// - No status widgets while `loop_range_display` is `None`
///   (looping off, or looping on with an unset/partial/invalid
///   effective range): nothing is painted next to the toggle, and the
///   `"Loop off"` fallback label is exposed only as the toggle
///   button's tooltip ([`TransportState::loop_status_label`]).
pub fn render_loop_status_row(ui: &mut egui::Ui, transport: &mut TransportState) {
    ui.horizontal(|ui| {
        let toggle_label = if transport.loop_enabled {
            "Loop on"
        } else {
            "Loop"
        };
        let toggle = ui.button(toggle_label);
        if toggle.clicked() {
            transport.toggle_loop();
        }
        match transport.loop_range_display() {
            Some(display) => {
                let progress = display.progress;
                ui.label(transport.loop_status_label());
                ui.add(egui::ProgressBar::new(progress).desired_width(80.0));
                if ui
                    .small_button("Clear loop")
                    .on_hover_text("Clear marked loop range")
                    .clicked()
                {
                    transport.clear_loop_range();
                }
            }
            None => {
                // No visible status label; "Loop off" shows only as
                // the toggle button's tooltip in this case.
                let _ = toggle.on_hover_text(transport.loop_status_label());
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() < tol,
            "expected {expected} +/- {tol}, got {actual}"
        );
    }

    // --- tick --------------------------------------------------------------

    #[test]
    fn tick_advances_only_while_playing() {
        let mut t = TransportState::new(10.0, 30.0);
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 0.0, "paused tick is a no-op");
        t.play();
        t.tick(0.25);
        approx(t.playhead_sec, 0.25, 1e-9);
        assert!(t.playing);
        t.tick(0.0);
        t.tick(-1.0);
        t.tick(f64::NAN);
        approx(t.playhead_sec, 0.25, 1e-9,);
    }

    #[test]
    fn tick_stops_at_end_of_known_duration() {
        let mut t = TransportState::new(1.0, 30.0);
        t.play();
        t.tick(10.0);
        assert_eq!(t.playhead_sec, 1.0);
        assert!(!t.playing, "stops at the end");
        assert_eq!(t.rate, 1.0, "shuttle rate reset on stop");
        // ...and play() restarts from the beginning.
        t.play();
        assert_eq!(t.playhead_sec, 0.0);
        assert!(t.playing);
    }

    #[test]
    fn tick_loops_when_enabled() {
        let mut t = TransportState {
            loop_enabled: true,
            ..TransportState::new(10.0, 30.0)
        };
        t.seek_clamped(9.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 0.5, 1e-9);
        assert!(t.playing, "looping keeps playing");
        // Overshoot spanning several loops wraps by remainder.
        t.tick(25.0);
        approx(t.playhead_sec, 5.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn tick_unknown_duration_is_unbounded_above() {
        let mut t = TransportState::new(0.0, 30.0);
        t.play();
        t.tick(12345.0);
        assert_eq!(t.playhead_sec, 12345.0);
        assert!(t.playing, "no end to stop at");
    }

    #[test]
    fn shuttle_reverse_ticks_backwards_and_stops_at_zero() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(5.0);
        t.shuttle_reverse();
        assert_eq!(t.rate, -1.0);
        assert!(t.playing);
        t.tick(1.5);
        approx(t.playhead_sec, 3.5, 1e-9);
        t.tick(100.0);
        assert_eq!(t.playhead_sec, 0.0);
        assert!(!t.playing, "reverse playback stops at zero");
    }

    #[test]
    fn shuttle_reverse_loops_to_the_end_when_enabled() {
        let mut t = TransportState {
            loop_enabled: true,
            ..TransportState::new(10.0, 30.0)
        };
        t.seek_clamped(0.5);
        t.shuttle_reverse();
        t.tick(1.0);
        approx(t.playhead_sec, 9.5, 1e-9);
        assert!(t.playing);
    }

    // --- loop range -----------------------------------------------------------

    #[test]
    fn loop_range_setters_validation_matrix() {
        let mut t = TransportState::new(10.0, 30.0);
        assert_eq!(t.loop_in_sec, None);
        assert_eq!(t.loop_out_sec, None);
        assert_eq!(t.loop_range(), None);
        assert_eq!(t.effective_loop_range(10.0), None);

        // Non-finite / negative points are rejected, state unchanged.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(!t.set_loop_in(bad), "set_loop_in({bad}) must reject");
            assert!(!t.set_loop_out(bad), "set_loop_out({bad}) must reject");
        }
        assert_eq!(t.loop_in_sec, None);
        assert_eq!(t.loop_out_sec, None);

        // The in point alone is stored but is not yet a range.
        assert!(t.set_loop_in(2.0));
        assert_eq!(t.loop_in_sec, Some(2.0));
        assert_eq!(t.loop_range(), None);

        // The out point must be strictly past the in point.
        assert!(!t.set_loop_out(2.0), "out == in rejects");
        assert!(!t.set_loop_out(1.0), "out < in rejects");
        assert_eq!(t.loop_out_sec, None);
        assert!(t.set_loop_out(5.0));
        assert_eq!(t.loop_range(), Some((2.0, 5.0)));

        // Moving either endpoint onto/past the other rejects unchanged.
        assert!(!t.set_loop_in(5.0), "in == out rejects");
        assert!(!t.set_loop_in(7.5), "in > out rejects");
        assert_eq!(t.loop_in_sec, Some(2.0));
        assert!(t.set_loop_in(4.5));
        assert_eq!(t.loop_range(), Some((4.5, 5.0)));
        assert!(!t.set_loop_out(4.5), "out == in rejects");
        assert!(t.set_loop_out(9.0));
        assert_eq!(t.loop_range(), Some((4.5, 9.0)));

        // Zero is a valid in point.
        assert!(t.set_loop_in(0.0));
        assert_eq!(t.loop_range(), Some((0.0, 9.0)));

        // Clearing drops both endpoints but leaves the master switch.
        t.loop_enabled = true;
        t.clear_loop_range();
        assert_eq!(t.loop_in_sec, None);
        assert_eq!(t.loop_out_sec, None);
        assert_eq!(t.loop_range(), None);
        assert!(t.loop_enabled, "clear must not toggle loop_enabled");

        // Order independence, and no duration is required to mark points.
        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.set_loop_out(5.0));
        assert!(!t.set_loop_in(5.0));
        assert!(t.set_loop_in(2.0));
        assert_eq!(t.loop_range(), Some((2.0, 5.0)));
    }

    #[test]
    fn loop_range_validates_direct_field_writes() {
        let mut t = TransportState {
            loop_in_sec: Some(5.0),
            loop_out_sec: Some(5.0),
            ..TransportState::new(10.0, 30.0)
        };
        assert_eq!(t.loop_range(), None, "in == out is not a range");
        t.loop_in_sec = Some(f64::NAN);
        t.loop_out_sec = Some(6.0);
        assert_eq!(t.loop_range(), None);
        t.loop_in_sec = Some(-1.0);
        assert_eq!(t.loop_range(), None);
        t.loop_in_sec = Some(2.0);
        t.loop_out_sec = Some(f64::INFINITY);
        assert_eq!(t.loop_range(), None);
        assert_eq!(t.effective_loop_range(10.0), None);
        // A setter against an invalid stored endpoint also rejects.
        t.loop_out_sec = Some(f64::NAN);
        assert!(!t.set_loop_in(1.0));
        assert_eq!(t.loop_in_sec, Some(2.0), "rejection leaves state unchanged");
    }

    #[test]
    fn effective_loop_range_clamps_out_to_duration_and_is_pure() {
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(8.0));
        assert_eq!(t.effective_loop_range(10.0), Some((2.0, 8.0)));
        assert_eq!(t.effective_loop_range(8.0), Some((2.0, 8.0)));
        // Duration shrink clamps the out point...
        assert_eq!(t.effective_loop_range(5.0), Some((2.0, 5.0)));
        // ...until the in point is no longer inside the timeline.
        assert_eq!(t.effective_loop_range(2.0), None);
        assert_eq!(t.effective_loop_range(1.0), None);
        // Unknown duration (sanitized) yields the raw range.
        assert_eq!(t.effective_loop_range(0.0), Some((2.0, 8.0)));
        assert_eq!(t.effective_loop_range(-4.0), Some((2.0, 8.0)));
        assert_eq!(t.effective_loop_range(f64::NAN), Some((2.0, 8.0)));
        assert_eq!(t.effective_loop_range(f64::INFINITY), Some((2.0, 8.0)));
        // Pure: querying never mutates the stored range.
        assert_eq!(t.loop_range(), Some((2.0, 8.0)));
        // A partial range is never effective.
        t.loop_out_sec = None;
        assert_eq!(t.effective_loop_range(10.0), None);
    }

    #[test]
    fn tick_wraps_within_loop_range_forward() {
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));

        // Crossing the out point wraps to the in point + overshoot.
        t.seek_clamped(4.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 2.5, 1e-9);
        assert!(t.playing, "range looping keeps playing");

        // Landing exactly on the out point lands on the in point.
        t.seek_clamped(4.0);
        t.tick(1.0);
        approx(t.playhead_sec, 2.0, 1e-9);

        // Overshoot spanning several range cycles wraps by remainder.
        t.seek_clamped(4.5);
        t.tick(10.0);
        approx(t.playhead_sec, 2.5, 1e-9);
        assert!(t.playing);

        // Approaching from before the in point just enters the range.
        t.seek_clamped(0.0);
        t.tick(1.0);
        approx(t.playhead_sec, 1.0, 1e-9);
        t.tick(1.5);
        approx(t.playhead_sec, 2.5, 1e-9);

        // A playhead already past the out point wraps into the range.
        t.seek_clamped(8.0);
        t.tick(0.5);
        approx(t.playhead_sec, 2.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn tick_wraps_within_loop_range_reverse() {
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));

        // Crossing below the in point wraps to the range end - overshoot.
        t.seek_clamped(2.5);
        t.shuttle_reverse();
        t.tick(1.0);
        approx(t.playhead_sec, 4.5, 1e-9);
        assert!(t.playing, "range looping keeps playing");

        // Landing exactly on the in point stays there.
        t.seek_clamped(3.0);
        t.shuttle_stop();
        t.shuttle_reverse();
        t.tick(1.0);
        approx(t.playhead_sec, 2.0, 1e-9);

        // Overshoot spanning several range cycles wraps by remainder.
        t.seek_clamped(2.5);
        t.shuttle_stop();
        t.shuttle_reverse();
        t.tick(10.0);
        approx(t.playhead_sec, 4.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn tick_loop_range_requires_loop_enabled_and_unset_range_is_full_timeline() {
        // Range marked but looping off: the range is ignored entirely.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(4.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 5.5, 1e-9,);
        assert!(t.playing, "passes the out point when loop is off");
        t.tick(100.0);
        assert_eq!(t.playhead_sec, 10.0, "stops at the duration as before");
        assert!(!t.playing);

        // No range marked: full-timeline wrap identical to before.
        let mut t = TransportState::new(10.0, 30.0);
        t.toggle_loop();
        t.seek_clamped(9.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 0.5, 1e-9);

        // An invalid (directly written) range also falls back to full.
        t.loop_in_sec = Some(5.0);
        t.loop_out_sec = Some(5.0);
        t.seek_clamped(9.5);
        t.tick(1.0);
        approx(t.playhead_sec, 0.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn tick_loop_range_shrink_clamps_out_then_falls_back_past_end() {
        // Shrinking the duration clamps the effective out point.
        let mut t = TransportState::new(10.0, 30.0);
        t.toggle_loop();
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(8.0));
        t.seek_clamped(4.5);
        t.play();
        t.set_duration(5.0);
        assert_eq!(t.loop_range(), Some((2.0, 8.0)), "stored range untouched");
        assert_eq!(t.effective_loop_range(5.0), Some((2.0, 5.0)));
        t.tick(1.0);
        // 5.5 wraps within (2, 5), not around the full 5s timeline (0.5).
        approx(t.playhead_sec, 2.5, 1e-9);
        assert!(t.playing);

        // A range wholly past the shrunk end falls back to full-timeline.
        let mut t = TransportState::new(10.0, 30.0);
        t.toggle_loop();
        assert!(t.set_loop_in(8.0));
        assert!(t.set_loop_out(9.0));
        t.set_duration(5.0);
        assert_eq!(t.effective_loop_range(5.0), None);
        t.seek_clamped(4.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 0.5, 1e-9,);
        assert!(t.playing);
    }

    #[test]
    fn tick_loop_range_wraps_with_unknown_duration() {
        // The marked endpoints bound the wrap even with no duration.
        let mut t = TransportState::new(0.0, 30.0);
        t.toggle_loop();
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(4.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 2.5, 1e-9);
        assert!(t.playing);
        t.seek_clamped(2.5);
        t.shuttle_stop();
        t.shuttle_reverse();
        t.tick(1.0);
        approx(t.playhead_sec, 4.5, 1e-9);
        assert!(t.playing);

        // Without loop_enabled the unknown duration stays unbounded.
        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(4.5);
        t.play();
        t.tick(101.0);
        approx(t.playhead_sec, 105.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn toggle_loop_preserves_marked_range() {
        // T748 semantics: `toggle_loop` is only the master switch; the
        // marked range survives toggling in both directions.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        assert!(t.toggle_loop());
        assert_eq!(t.loop_range(), Some((2.0, 5.0)));
        assert!(!t.toggle_loop());
        assert_eq!(t.loop_range(), Some((2.0, 5.0)));
        assert_eq!(t.loop_in_sec, Some(2.0));
        assert_eq!(t.loop_out_sec, Some(5.0));
    }

    // --- loop range trim (T1688) ----------------------------------------------

    #[test]
    fn nudge_loop_in_clamps_both_ends_and_sanitizes() {
        assert_eq!(MIN_LOOP_SEC, 0.1);
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));

        // Ordinary moves in both directions.
        assert!(t.nudge_loop_in(-0.5));
        assert_eq!(t.loop_in_sec, Some(1.5));
        assert!(t.nudge_loop_in(0.25));
        assert_eq!(t.loop_in_sec, Some(1.75));
        assert_eq!(t.loop_out_sec, Some(5.0), "nudge_loop_in never moves out");

        // Lower clamp at 0.0 (further nudges are no-ops), then the
        // upper clamp at out - MIN_LOOP_SEC.
        assert!(t.nudge_loop_in(-100.0));
        assert_eq!(t.loop_in_sec, Some(0.0));
        assert!(!t.nudge_loop_in(-0.1), "already at 0.0: unchanged");
        assert_eq!(t.loop_in_sec, Some(0.0));
        assert!(t.nudge_loop_in(100.0));
        assert_eq!(t.loop_in_sec, Some(5.0 - MIN_LOOP_SEC));
        assert!(!t.nudge_loop_in(0.1), "already at out - MIN: unchanged");
        assert_eq!(t.loop_in_sec, Some(5.0 - MIN_LOOP_SEC));
        assert_eq!(t.loop_range(), Some((5.0 - MIN_LOOP_SEC, 5.0)));

        // Non-finite / zero deltas are no-ops preserving the endpoint.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0] {
            assert!(!t.nudge_loop_in(bad), "delta {bad}");
            assert_eq!(t.loop_in_sec, Some(5.0 - MIN_LOOP_SEC));
        }

        // No in point marked: nudging creates nothing.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(!t.nudge_loop_in(0.1));
        assert_eq!(t.loop_in_sec, None);
        // An out point alone does not bound an absent in point.
        assert!(t.set_loop_out(5.0));
        assert!(!t.nudge_loop_in(-0.1));
        assert_eq!(t.loop_in_sec, None);

        // In point alone: no upper bound (duration/out not consulted),
        // lower clamp at 0 still applies.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.nudge_loop_in(100.0));
        assert_eq!(t.loop_in_sec, Some(102.0), "past the duration, like set_loop_in");
        assert!(t.nudge_loop_in(-200.0));
        assert_eq!(t.loop_in_sec, Some(0.0));

        // A directly-written invalid in point reads sanitized (0.0)
        // and is overwritten by the clamped candidate.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.loop_in_sec = Some(f64::NAN);
        assert!(t.nudge_loop_in(1.0), "NaN base sanitizes to 0.0, +1.0 lands at 1.0");
        assert_eq!(t.loop_in_sec, Some(1.0));
        t.loop_in_sec = Some(f64::INFINITY);
        assert!(t.nudge_loop_in(1.0), "+inf base also sanitizes to 0.0");
        assert_eq!(t.loop_in_sec, Some(1.0));

        // Overflow to +inf with no finite bound rejects unchanged.
        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.set_loop_in(1e308));
        assert!(!t.nudge_loop_in(1e308), "candidate overflows to +inf");
        assert_eq!(t.loop_in_sec, Some(1e308));

        // A pre-existing sub-minimum range (plain setters allow it)
        // clamps exactly onto out - MIN_LOOP_SEC.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(4.95));
        assert!(t.set_loop_out(5.0));
        assert!(t.nudge_loop_in(0.01));
        assert_eq!(t.loop_in_sec, Some(5.0 - MIN_LOOP_SEC));
    }

    #[test]
    fn nudge_loop_out_clamps_both_ends_and_sanitizes() {
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));

        // Ordinary moves in both directions.
        assert!(t.nudge_loop_out(0.5));
        assert_eq!(t.loop_out_sec, Some(5.5));
        assert!(t.nudge_loop_out(-0.25));
        assert_eq!(t.loop_out_sec, Some(5.25));
        assert_eq!(t.loop_in_sec, Some(2.0), "nudge_loop_out never moves in");

        // Lower clamp at in + MIN_LOOP_SEC, then no upper clamp: the
        // out point runs past the known duration, like set_loop_out.
        assert!(t.nudge_loop_out(-100.0));
        assert_eq!(t.loop_out_sec, Some(2.0 + MIN_LOOP_SEC));
        assert!(!t.nudge_loop_out(-0.1), "already at in + MIN: unchanged");
        assert_eq!(t.loop_out_sec, Some(2.0 + MIN_LOOP_SEC));
        assert!(t.nudge_loop_out(100.0));
        assert_eq!(t.loop_out_sec, Some(2.0 + MIN_LOOP_SEC + 100.0));
        assert_eq!(
            t.loop_range(),
            Some((2.0, 2.0 + MIN_LOOP_SEC + 100.0)),
            "raw range ignores duration (effective range clamps at playback)"
        );

        // Non-finite / zero deltas are no-ops, and an unset out point
        // is never created by nudging.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0] {
            assert!(!t.nudge_loop_out(bad), "delta {bad}");
        }
        let mut t = TransportState::new(10.0, 30.0);
        assert!(!t.nudge_loop_out(0.1));
        assert_eq!(t.loop_out_sec, None);
        assert!(t.set_loop_in(2.0));
        assert!(!t.nudge_loop_out(0.1));
        assert_eq!(t.loop_out_sec, None);

        // Out point alone: lower clamp is 0.0 (no in point to keep a
        // minimum gap from), no upper bound.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_out(5.0));
        assert!(t.nudge_loop_out(-100.0));
        assert_eq!(t.loop_out_sec, Some(0.0));
        assert!(t.nudge_loop_out(100.0));
        assert_eq!(t.loop_out_sec, Some(100.0));

        // Directly-written invalid base sanitizes to 0.0; overflow
        // to +inf rejects unchanged.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.loop_out_sec = Some(f64::NAN);
        assert!(t.nudge_loop_out(1.0), "NaN base reads as 0.0; 0.0 + 1.0 clamps up to in + MIN");
        assert_eq!(t.loop_out_sec, Some(2.0 + MIN_LOOP_SEC));

        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.set_loop_out(1e308));
        assert!(!t.nudge_loop_out(1e308));
        assert_eq!(t.loop_out_sec, Some(1e308));

        // Sub-minimum pre-existing range clamps onto in + MIN_LOOP_SEC.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(2.05));
        assert!(t.nudge_loop_out(-0.01));
        assert_eq!(t.loop_out_sec, Some(2.0 + MIN_LOOP_SEC));
    }

    #[test]
    fn loop_set_at_playhead_edges() {
        // In point, no out stored: playhead as-is (partial range).
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(3.5);
        assert!(t.set_loop_in_at_playhead());
        assert_eq!(t.loop_in_sec, Some(3.5));
        assert_eq!(t.loop_range(), None, "in point alone is not a range");

        // In point against a stored out of 5.0: inside -> playhead,
        // at/past out (or within MIN) -> out - MIN_LOOP_SEC.
        assert!(t.set_loop_out(5.0));
        let cases: [(f64, f64); 5] = [
            (2.0, 2.0),
            (5.0 - MIN_LOOP_SEC, 5.0 - MIN_LOOP_SEC), // exactly MIN before out
            (4.95, 5.0 - MIN_LOOP_SEC),               // within MIN of out
            (5.0, 5.0 - MIN_LOOP_SEC),                // at out
            (9.0, 5.0 - MIN_LOOP_SEC),                // past out
        ];
        for (playhead, expected_in) in cases {
            t.seek_clamped(playhead);
            assert!(t.set_loop_in_at_playhead(), "playhead {playhead}");
            assert_eq!(t.loop_in_sec, Some(expected_in), "playhead {playhead}");
            let (inn, out) = t.loop_range().expect("range stays valid");
            assert!(out - inn >= MIN_LOOP_SEC - 1e-12, "minimum gap kept");
        }

        // Out point mirror: in stored at 2.0.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        t.seek_clamped(4.0);
        assert!(t.set_loop_out_at_playhead());
        assert_eq!(t.loop_out_sec, Some(4.0));
        let cases: [(f64, f64); 5] = [
            (6.0, 6.0),
            (2.0 + MIN_LOOP_SEC, 2.0 + MIN_LOOP_SEC), // exactly MIN past in
            (2.05, 2.0 + MIN_LOOP_SEC),               // within MIN of in
            (2.0, 2.0 + MIN_LOOP_SEC),                // at in
            (0.0, 2.0 + MIN_LOOP_SEC),                // before in
        ];
        for (playhead, expected_out) in cases {
            t.seek_clamped(playhead);
            assert!(t.set_loop_out_at_playhead(), "playhead {playhead}");
            assert_eq!(t.loop_out_sec, Some(expected_out), "playhead {playhead}");
            let (inn, out) = t.loop_range().expect("range stays valid");
            assert!(out - inn >= MIN_LOOP_SEC - 1e-12, "minimum gap kept");
        }

        // Out point with no in stored: playhead as-is, even 0.0
        // (the plain setter's partial-range semantics).
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(0.0);
        assert!(t.set_loop_out_at_playhead());
        assert_eq!(t.loop_out_sec, Some(0.0));

        // Sanitized playhead: direct field writes of NaN/negative
        // read as 0.0 (no duration clamp, like the plain setters).
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_out(5.0));
        t.playhead_sec = f64::NAN;
        assert!(t.set_loop_in_at_playhead());
        assert_eq!(t.loop_in_sec, Some(0.0));
        t.playhead_sec = -3.0;
        // Playhead sanitizes to 0.0; against in = 0.0 the out point
        // clamps to in + MIN_LOOP_SEC.
        assert!(t.set_loop_out_at_playhead());
        assert_eq!(t.loop_out_sec, Some(0.0 + MIN_LOOP_SEC));

        // Invalid other endpoint: no clamp bound, and the delegated
        // plain setter's validation decides (NaN rejects unchanged).
        let mut t = TransportState {
            loop_out_sec: Some(f64::NAN),
            ..TransportState::new(10.0, 30.0)
        };
        t.seek_clamped(3.0);
        assert!(!t.set_loop_in_at_playhead(), "set_loop_in rejects against NaN out");
        assert_eq!(t.loop_in_sec, None);
        let mut t = TransportState {
            loop_in_sec: Some(f64::NAN),
            ..TransportState::new(10.0, 30.0)
        };
        t.seek_clamped(3.0);
        assert!(!t.set_loop_out_at_playhead(), "set_loop_out rejects against NaN in");
        assert_eq!(t.loop_out_sec, None);

        // The setters never touch loop_enabled or the playhead.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(3.0);
        assert!(t.set_loop_in_at_playhead());
        assert!(t.set_loop_out_at_playhead());
        assert!(!t.loop_enabled);
        assert_eq!(t.playhead_sec, 3.0);
        assert_eq!(t.loop_range(), Some((3.0, 3.0 + MIN_LOOP_SEC)));
    }

    #[test]
    fn loop_nudge_key_table() {
        use egui::Modifiers;

        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::NONE
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let command = Modifiers {
            command: true,
            ..Modifiers::NONE
        };
        let mac_cmd = Modifiers {
            mac_cmd: true,
            ..Modifiers::NONE
        };

        assert_eq!(LOOP_NUDGE_STEP_SEC, 0.1);
        assert_eq!(LOOP_NUDGE_SHIFT_MULTIPLIER, 10.0);

        // Alt+brackets expand: in earlier, out later; Shift = x10 (1s).
        let in_step = loop_nudge_key(Key::OpenBracket, alt)
            .unwrap_or_else(|| panic!("Alt+[ must nudge"));
        assert!(matches!(in_step, LoopNudge::In(d) if (d + LOOP_NUDGE_STEP_SEC).abs() < 1e-12));
        let out_step = loop_nudge_key(Key::CloseBracket, alt).unwrap();
        assert!(matches!(out_step, LoopNudge::Out(d) if (d - LOOP_NUDGE_STEP_SEC).abs() < 1e-12));
        let in_big = loop_nudge_key(Key::OpenBracket, alt_shift).unwrap();
        assert!(matches!(in_big, LoopNudge::In(d) if (d + 1.0).abs() < 1e-9), "{in_big:?}");
        let out_big = loop_nudge_key(Key::CloseBracket, alt_shift).unwrap();
        assert!(matches!(out_big, LoopNudge::Out(d) if (d - 1.0).abs() < 1e-9), "{out_big:?}");
        assert_eq!(
            loop_nudge_key(Key::OpenBracket, alt),
            Some(LoopNudge::In(-LOOP_NUDGE_STEP_SEC))
        );
        assert_eq!(
            loop_nudge_key(Key::CloseBracket, alt_shift),
            Some(LoopNudge::Out(
                LOOP_NUDGE_STEP_SEC * LOOP_NUDGE_SHIFT_MULTIPLIER
            ))
        );

        // Plain brackets are not loop trim: exact-plain `[/]` belong
        // to the app poll's edit-point seeks (T2967; the widget's
        // former plain-bracket cycling was removed in T2974). Shift
        // alone and every Ctrl/Cmd chord are not loop trim either.
        for modifiers in [
            Modifiers::NONE,
            shift,
            ctrl,
            command,
            mac_cmd,
            Modifiers {
                alt: true,
                ctrl: true,
                ..Modifiers::NONE
            },
            Modifiers {
                alt: true,
                command: true,
                ..Modifiers::NONE
            },
            Modifiers {
                alt: true,
                shift: true,
                mac_cmd: true,
                ..Modifiers::NONE
            },
        ] {
            for key in [Key::OpenBracket, Key::CloseBracket] {
                assert_eq!(loop_nudge_key(key, modifiers), None, "{key:?} + {modifiers:?}");
            }
        }

        // Alt with any other key (incl. the timeline's Alt+arrows clip
        // nudge and T1319's letters) is not loop trim.
        for key in [
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::J,
            Key::K,
            Key::L,
            Key::Space,
            Key::Equals,
            Key::Minus,
            Key::A,
        ] {
            assert_eq!(loop_nudge_key(key, alt), None, "{key:?}");
            assert_eq!(loop_nudge_key(key, alt_shift), None, "{key:?} + Shift");
            assert_eq!(loop_nudge_key(key, Modifiers::NONE), None, "{key:?} plain");
        }
    }

    // --- loop progress helpers (T976) -----------------------------------------

    #[test]
    fn loop_progress_for_table_and_degenerate_range() {
        // (playhead, range_in, range_out, expected)
        let cases: [(f64, f64, f64, f32); 14] = [
            (0.0, 2.0, 5.0, 0.0),     // before the in point
            (1.999, 2.0, 5.0, 0.0),   // just before the in point (clamped)
            (2.0, 2.0, 5.0, 0.0),     // at the in point
            (2.75, 2.0, 5.0, 0.25),   // quarter through
            (3.5, 2.0, 5.0, 0.5),     // mid-range
            (5.0, 2.0, 5.0, 1.0),     // at the out point
            (8.0, 2.0, 5.0, 1.0),     // past the out point (clamped)
            // Degenerate `out <= in` reads complete (1.0), wherever the
            // playhead is — the documented choice on `loop_progress_for`.
            (0.0, 5.0, 5.0, 1.0),
            (5.0, 5.0, 5.0, 1.0),
            (10.0, 5.0, 5.0, 1.0),
            (3.0, 5.0, 2.0, 1.0), // reversed span
            (3.0, f64::NAN, 5.0, 1.0),
            (3.0, 2.0, f64::NAN, 1.0),
            (f64::NAN, 2.0, 5.0, 0.0), // NaN playhead: not started
        ];
        for (playhead, range_in, range_out, expected) in cases {
            let actual = loop_progress_for(playhead, range_in, range_out);
            assert!(
                (actual - expected).abs() < 1e-6,
                "loop_progress_for({playhead}, {range_in}, {range_out}): \
                 expected {expected}, got {actual}"
            );
        }
    }

    // --- seek fraction helpers (T1851) ---------------------------------------

    #[test]
    fn seek_fraction_table() {
        // (sec, duration_sec, expected)
        let cases: [(f64, f64, f64); 17] = [
            (0.0, 10.0, 0.0),             // at the start
            (2.5, 10.0, 0.25),            // quarter through
            (5.0, 10.0, 0.5),             // mid-way
            (10.0, 10.0, 1.0),            // at the end
            (11.0, 10.0, 1.0),            // past the end (clamped)
            (-1.0, 10.0, 0.0),            // before the start (clamped)
            (0.05, 0.1, 0.5),             // small duration
            (f64::NAN, 10.0, 0.0),        // NaN position: not started
            (f64::NEG_INFINITY, 10.0, 0.0),
            (f64::INFINITY, 10.0, 1.0),   // +inf reads as the duration
            (5.0, 0.0, 0.0),              // unknown duration
            (0.0, 0.0, 0.0),
            (5.0, -3.0, 0.0),             // negative duration
            (5.0, f64::NAN, 0.0),         // non-finite duration
            (5.0, f64::INFINITY, 0.0),
            (5.0, f64::NEG_INFINITY, 0.0),
            (f64::INFINITY, 0.0, 0.0),    // invalid duration wins over +inf sec
        ];
        for (sec, duration_sec, expected) in cases {
            let actual = seek_fraction(sec, duration_sec);
            approx(actual, expected, 1e-12);
            assert!(
                (0.0..=1.0).contains(&actual),
                "seek_fraction({sec}, {duration_sec}) = {actual} outside 0.0..=1.0"
            );
        }
    }

    #[test]
    fn sec_at_fraction_table() {
        // (fraction, duration_sec, expected)
        let cases: [(f64, f64, f64); 16] = [
            (0.0, 10.0, 0.0),              // at the start
            (-0.0, 10.0, 0.0),
            (0.25, 10.0, 2.5),             // quarter through
            (0.5, 10.0, 5.0),              // mid-way
            (1.0, 10.0, 10.0),             // at the end
            (-0.5, 10.0, 0.0),             // below the range (clamped)
            (1.5, 10.0, 10.0),             // above the range (clamped)
            (0.5, 0.1, 0.05),              // small duration
            (f64::NAN, 10.0, 0.0),         // non-finite fraction: start
            (f64::INFINITY, 10.0, 0.0),    // +inf is non-finite, not the end
            (f64::NEG_INFINITY, 10.0, 0.0),
            (0.5, 0.0, 0.0),               // unknown duration
            (1.0, 0.0, 0.0),
            (0.5, -1.0, 0.0),              // negative duration
            (0.5, f64::NAN, 0.0),          // non-finite duration
            (0.5, f64::INFINITY, 0.0),
        ];
        for (fraction, duration_sec, expected) in cases {
            approx(sec_at_fraction(fraction, duration_sec), expected, 1e-12);
        }
    }

    #[test]
    fn seek_fraction_round_trips_through_sec_at_fraction() {
        for sec in [0.0, 0.5, 2.5, 9.999, 10.0] {
            approx(sec_at_fraction(seek_fraction(sec, 10.0), 10.0), sec, 1e-9);
        }
        for fraction in [0.0, 0.25, 0.5, 0.75, 1.0] {
            approx(seek_fraction(sec_at_fraction(fraction, 8.0), 8.0), fraction, 1e-12);
        }
    }

    #[test]
    fn seek_bar_click_sec_table() {
        // Bar spanning x = 100.0..=300.0 (offset from the origin, so the
        // min.x subtraction is exercised), duration 20s.
        let bar = egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(200.0, 24.0));
        // (click_x, duration_sec, expected)
        let cases: [(f32, f64, Option<f64>); 16] = [
            (100.0, 20.0, Some(0.0)),    // left edge (inclusive)
            (150.0, 20.0, Some(5.0)),    // quarter across
            (200.0, 20.0, Some(10.0)),   // mid-bar
            (300.0, 20.0, Some(20.0)),   // right edge (inclusive)
            (99.9, 20.0, None),          // just outside left: rejected, not clamped
            (300.1, 20.0, None),         // just outside right
            (0.0, 20.0, None),
            (1000.0, 20.0, None),
            (f32::NAN, 20.0, None),
            (f32::INFINITY, 20.0, None),
            (f32::NEG_INFINITY, 20.0, None),
            (200.0, 0.0, Some(0.0)),     // unknown duration: in-bar click -> 0
            (200.0, f64::NAN, Some(0.0)),
            (200.0, -5.0, Some(0.0)),
            (100.0, 0.0, Some(0.0)),
            (50.0, 0.0, None),           // outside stays None even when duration invalid
        ];
        for (click_x, duration_sec, expected) in cases {
            let actual = seek_bar_click_sec(click_x, bar, duration_sec);
            match (actual, expected) {
                (Some(actual), Some(expected)) => {
                    approx(actual, expected, 1e-9);
                }
                (None, None) => {}
                _ => panic!(
                    "seek_bar_click_sec({click_x}, bar, {duration_sec}): \
                     expected {expected:?}, got {actual:?}"
                ),
            }
        }

        // Only the horizontal extent is consulted: a zero-height bar
        // with a valid width still maps an in-bar x.
        let flat_bar =
            egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(200.0, 0.0));
        assert_eq!(seek_bar_click_sec(200.0, flat_bar, 20.0), Some(10.0));
    }

    #[test]
    fn seek_bar_click_sec_degenerate_rect_is_none() {
        let zero_width =
            egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(0.0, 24.0));
        assert_eq!(seek_bar_click_sec(100.0, zero_width, 20.0), None);

        // Reversed (negative width), infinite width, and a NaN edge are
        // all degenerate for the horizontal fraction.
        let reversed = egui::Rect {
            min: egui::pos2(300.0, 20.0),
            max: egui::pos2(100.0, 44.0),
        };
        assert_eq!(seek_bar_click_sec(200.0, reversed, 20.0), None);
        let infinite_width = egui::Rect {
            min: egui::pos2(100.0, 20.0),
            max: egui::pos2(f32::INFINITY, 44.0),
        };
        assert_eq!(seek_bar_click_sec(200.0, infinite_width, 20.0), None);
        let nan_edge = egui::Rect {
            min: egui::pos2(100.0, 20.0),
            max: egui::pos2(f32::NAN, 44.0),
        };
        assert_eq!(seek_bar_click_sec(200.0, nan_edge, 20.0), None);
    }

    #[test]
    fn loop_progress_helpers_follow_enabled_and_effective_range() {
        fn enabled_range_state() -> TransportState {
            let mut t = TransportState::new(10.0, 30.0);
            assert!(t.set_loop_in(2.0));
            assert!(t.set_loop_out(5.0));
            assert!(t.toggle_loop());
            t
        }

        // Looping off: no progress, however valid the range/playhead.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(3.5);
        assert!(!t.is_loop_range_active());
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_remaining_sec(), None);

        // Looping on but only a partial range marked: still none.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(!t.is_loop_range_active());
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_remaining_sec(), None);

        // Enabled with a valid range: progress/remaining track the
        // playhead across, before and past the range endpoints.
        let mut t = enabled_range_state();
        // (playhead, expected progress, expected remaining seconds)
        let cases: [(f64, f32, f64); 5] = [
            (0.0, 0.0, 5.0), // before in: 0, remaining counts to the out point
            (2.0, 0.0, 3.0), // at in: full effective span remains
            (3.5, 0.5, 1.5), // mid-range
            (5.0, 1.0, 0.0), // at out
            (8.0, 1.0, 0.0), // past out: clamped, never negative
        ];
        for (playhead, expected_progress, expected_remaining) in cases {
            t.seek_clamped(playhead);
            assert!(t.is_loop_range_active(), "playhead {playhead}");
            let progress = t.loop_progress().expect("active range has progress");
            assert!(
                (progress - expected_progress).abs() < 1e-6,
                "playhead {playhead}: expected progress {expected_progress}, got {progress}"
            );
            let remaining = t
                .loop_remaining_sec()
                .expect("active range has remaining seconds");
            approx(remaining, expected_remaining, 1e-9);
        }

        // Toggling loop off, or clearing the range while on, drops
        // every helper back to inactive/`None`.
        assert!(!t.toggle_loop());
        assert!(!t.is_loop_range_active());
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_remaining_sec(), None);
        assert!(t.toggle_loop());
        t.clear_loop_range();
        assert!(!t.is_loop_range_active());
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_remaining_sec(), None);
    }

    #[test]
    fn loop_progress_helpers_use_duration_clamped_effective_range() {
        // The raw range is 2..8, but shrinking the duration to 5 makes
        // the effective range 2..5 — progress and remaining must use
        // the clamped out point, not the stored one.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(8.0));
        t.set_duration(5.0);
        assert_eq!(t.effective_loop_range(t.duration_sec), Some((2.0, 5.0)));
        t.seek_clamped(3.5);
        assert!(t.is_loop_range_active());
        // Effective: (3.5 - 2) / (5 - 2) = 0.5 (raw would be 0.25).
        approx(t.loop_progress().unwrap() as f64, 0.5, 1e-6);
        // Effective remaining: 5 - 3.5 = 1.5 (raw would be 4.5).
        approx(t.loop_remaining_sec().unwrap(), 1.5, 1e-9);
        t.seek_clamped(5.0);
        assert_eq!(t.loop_progress(), Some(1.0));
        assert_eq!(t.loop_remaining_sec(), Some(0.0));

        // Shrinking so the in point is no longer inside the timeline
        // removes the effective range: inactive, despite loop_enabled.
        t.set_duration(2.0);
        assert!(t.loop_enabled);
        assert!(!t.is_loop_range_active());
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_remaining_sec(), None);

        // Unknown duration (0.0): the effective range is the raw
        // range, and progress still clamps past its out point.
        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(3.5);
        assert!(t.is_loop_range_active());
        approx(t.loop_progress().unwrap() as f64, 0.5, 1e-6);
        approx(t.loop_remaining_sec().unwrap(), 1.5, 1e-9);
        t.seek_clamped(9.0);
        assert_eq!(t.loop_progress(), Some(1.0));
        assert_eq!(t.loop_remaining_sec(), Some(0.0));
    }

    // --- loop range display (T1064) -------------------------------------------

    #[test]
    fn loop_range_display_none_cases_match_loop_progress() {
        fn enabled_range_state() -> TransportState {
            let mut t = TransportState::new(10.0, 30.0);
            assert!(t.set_loop_in(2.0));
            assert!(t.set_loop_out(5.0));
            assert!(t.toggle_loop());
            t
        }

        // Default state: looping off and no range marked.
        let t = TransportState::new(10.0, 30.0);
        assert_eq!(t.loop_progress(), None);
        assert_eq!(t.loop_range_display(), None);
        assert_eq!(t.format_loop_range(), "Loop off");

        // Valid range marked but looping disabled.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        assert_eq!(t.loop_range_display(), None);
        assert_eq!(t.format_loop_range(), "Loop off");

        // Looping on but no range, or only a partial range, marked.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert_eq!(t.loop_range_display(), None);
        assert!(t.set_loop_in(2.0));
        assert_eq!(t.loop_range_display(), None);
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_out(5.0));
        assert_eq!(t.loop_range_display(), None);

        // Toggling loop off, or clearing the range while on, drops the
        // display back to `None`/`"Loop off"`.
        let mut t = enabled_range_state();
        assert!(t.loop_range_display().is_some());
        assert!(!t.toggle_loop());
        assert_eq!(t.loop_range_display(), None);
        assert_eq!(t.format_loop_range(), "Loop off");
        assert!(t.toggle_loop());
        t.clear_loop_range();
        assert_eq!(t.loop_range_display(), None);

        // A range lying wholly at/past a shrunk duration has no
        // effective range, even with looping on.
        let mut t = enabled_range_state();
        t.set_duration(2.0);
        assert!(t.loop_enabled);
        assert_eq!(t.loop_range_display(), None);
        assert_eq!(t.format_loop_range(), "Loop off");

        // Invalid direct field writes (reversed / NaN bounds) are not a
        // displayable range either.
        let mut t = TransportState {
            loop_in_sec: Some(5.0),
            loop_out_sec: Some(2.0),
            ..enabled_range_state()
        };
        assert_eq!(t.loop_range_display(), None);
        let mut t = TransportState {
            loop_in_sec: Some(f64::NAN),
            ..enabled_range_state()
        };
        assert_eq!(t.loop_range_display(), None);
    }

    #[test]
    fn loop_range_display_values_at_playhead_positions() {
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        assert!(t.toggle_loop());

        // (playhead, expected progress, expected remaining seconds);
        // the effective range is 2..5 throughout.
        let cases: [(f64, f32, f64); 5] = [
            (0.0, 0.0, 5.0), // before in: 0, remaining counts to the out point
            (2.0, 0.0, 3.0), // at in: full effective span remains
            (3.5, 0.5, 1.5), // mid-range
            (5.0, 1.0, 0.0), // at out
            (8.0, 1.0, 0.0), // past out: clamped, never negative
        ];
        for (playhead, expected_progress, expected_remaining) in cases {
            t.seek_clamped(playhead);
            let display = t
                .loop_range_display()
                .expect("enabled valid range has a display snapshot");
            assert_eq!(display.in_sec, 2.0, "playhead {playhead}");
            assert_eq!(display.out_sec, 5.0, "playhead {playhead}");
            assert!(
                (display.progress - expected_progress).abs() < 1e-6,
                "playhead {playhead}: expected progress {expected_progress}, \
                 got {}",
                display.progress
            );
            approx(display.remaining_sec, expected_remaining, 1e-9);
            // The snapshot agrees with the T976 state-level helpers.
            assert_eq!(Some(display.progress), t.loop_progress());
            assert_eq!(Some(display.remaining_sec), t.loop_remaining_sec());
        }

        // The whole snapshot at mid-range, as a UI would consume it.
        t.seek_clamped(3.5);
        assert_eq!(
            t.loop_range_display(),
            Some(LoopRangeDisplay {
                in_sec: 2.0,
                out_sec: 5.0,
                progress: 0.5,
                remaining_sec: 1.5,
            })
        );
    }

    #[test]
    fn loop_range_display_uses_duration_clamped_effective_range() {
        // Raw range 2..8 with the duration shrunk to 5: the display
        // (and therefore the formatted label) uses the effective
        // out point 5, not the stored one.
        let mut t = TransportState::new(10.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(8.0));
        t.set_duration(5.0);
        t.seek_clamped(3.5);
        let display = t.loop_range_display().expect("clamped range displays");
        assert_eq!(display.in_sec, 2.0);
        assert_eq!(display.out_sec, 5.0);
        approx(display.progress as f64, 0.5, 1e-6);
        approx(display.remaining_sec, 1.5, 1e-9);
        assert_eq!(t.format_loop_range(), "Loop 00:02.0–00:05.0");

        // Unknown duration: the display shows the raw range unchanged.
        let mut t = TransportState::new(0.0, 30.0);
        assert!(t.toggle_loop());
        assert!(t.set_loop_in(2.0));
        assert!(t.set_loop_out(5.0));
        t.seek_clamped(3.5);
        let display = t.loop_range_display().expect("unknown-duration range displays");
        assert_eq!((display.in_sec, display.out_sec), (2.0, 5.0));
        approx(display.progress as f64, 0.5, 1e-6);
        approx(display.remaining_sec, 1.5, 1e-9);
    }

    #[test]
    fn format_loop_range_and_transport_timecode_strings() {
        // `format_transport_timecode` delegates to
        // `preview::format_timecode` (`mm:ss.s`).
        let cases: [(f64, &str); 9] = [
            (0.0, "00:00.0"),
            (12.0, "00:12.0"),
            (34.5, "00:34.5"),
            (65.5, "01:05.5"),
            (600.0, "10:00.0"),
            (59.99, "01:00.0"), // rounding carries, never ":60.0"
            (-2.0, "00:00.0"),
            (f64::NAN, "00:00.0"),
            (f64::INFINITY, "00:00.0"),
        ];
        for (sec, expected) in cases {
            assert_eq!(format_transport_timecode(sec), expected, "sec {sec}");
        }

        // Active range: "Loop <in>–<out>" from the effective endpoints,
        // wherever the playhead is inside the timeline.
        let mut t = TransportState::new(60.0, 30.0);
        assert!(t.set_loop_in(12.0));
        assert!(t.set_loop_out(34.5));
        assert!(t.toggle_loop());
        t.seek_clamped(20.0);
        assert_eq!(t.format_loop_range(), "Loop 00:12.0–00:34.5");

        // No display snapshot (here: looping toggled back off) renders
        // the documented fallback label.
        assert!(!t.toggle_loop());
        assert_eq!(t.format_loop_range(), "Loop off");
    }

    #[test]
    fn transport_timecode_label_strings_t1882() {
        // "{cur} / {dur}" from format_transport_timecode (mm:ss.s),
        // sanitized via sanitize_duration / clamp_time.
        let cases: [((f64, f64), &str); 14] = [
            ((0.0, 60.0), "00:00.0 / 01:00.0"),
            ((12.0, 34.5), "00:12.0 / 00:34.5"),
            ((34.5, 34.5), "00:34.5 / 00:34.5"),
            ((65.5, 600.0), "01:05.5 / 10:00.0"),
            // Zero (unknown) duration: the duration renders 00:00.0
            // and a finite playhead is left unbounded, not clamped
            // to zero.
            ((12.0, 0.0), "00:12.0 / 00:00.0"),
            ((0.0, 0.0), "00:00.0 / 00:00.0"),
            // Invalid durations sanitize to unknown (0.0).
            ((12.0, -5.0), "00:12.0 / 00:00.0"),
            ((12.0, f64::NAN), "00:12.0 / 00:00.0"),
            ((12.0, f64::INFINITY), "00:12.0 / 00:00.0"),
            // Playhead sanitization / clamping.
            ((-2.0, 60.0), "00:00.0 / 01:00.0"),
            ((f64::NAN, 60.0), "00:00.0 / 01:00.0"),
            ((f64::NEG_INFINITY, 60.0), "00:00.0 / 01:00.0"),
            ((999.0, 60.0), "01:00.0 / 01:00.0"),
            ((f64::INFINITY, 60.0), "01:00.0 / 01:00.0"),
        ];
        for ((playhead_sec, duration_sec), expected) in cases {
            assert_eq!(
                transport_timecode_label_for(playhead_sec, duration_sec),
                expected,
                "playhead {playhead_sec}, duration {duration_sec}"
            );
        }
        // +inf with an unknown duration reads as the duration (0.0).
        assert_eq!(
            transport_timecode_label_for(f64::INFINITY, 0.0),
            "00:00.0 / 00:00.0"
        );

        // State delegate: exactly transport_timecode_label_for over
        // the stored playhead_sec / duration_sec fields.
        let mut t = TransportState::new(34.5, 30.0);
        t.seek_clamped(12.0);
        assert_eq!(transport_timecode_label(&t), "00:12.0 / 00:34.5");
        assert_eq!(
            transport_timecode_label(&t),
            transport_timecode_label_for(t.playhead_sec, t.duration_sec)
        );
        // Default / zero-duration states.
        assert_eq!(
            transport_timecode_label(&TransportState::default()),
            "00:00.0 / 00:00.0"
        );
        let mut t = TransportState::new(0.0, 30.0);
        t.seek_clamped(12.0);
        assert_eq!(transport_timecode_label(&t), "00:12.0 / 00:00.0");
        // Direct field writes of invalid values sanitize on read and
        // are not written back (the label takes &TransportState).
        t.playhead_sec = f64::NAN;
        t.duration_sec = -5.0;
        assert_eq!(transport_timecode_label(&t), "00:00.0 / 00:00.0");
        assert!(t.playhead_sec.is_nan(), "state left unmutated");
        assert_eq!(t.duration_sec, -5.0, "state left unmutated");
        t.playhead_sec = 999.0;
        t.duration_sec = 60.0;
        assert_eq!(transport_timecode_label(&t), "01:00.0 / 01:00.0");
    }

    #[test]
    fn transport_duration_label_strings_t2143() {
        // Duration-only label from format_transport_timecode (mm:ss.s),
        // sanitized via sanitize_duration; no playhead is consulted.
        let cases: [(f64, &str); 7] = [
            (0.0, "00:00.0"),
            (65.5, "01:05.5"),
            (34.5, "00:34.5"),
            // Invalid durations sanitize to unknown (0.0).
            (-5.0, "00:00.0"),
            (f64::NAN, "00:00.0"),
            (f64::INFINITY, "00:00.0"),
            (f64::NEG_INFINITY, "00:00.0"),
        ];
        for (duration_sec, expected) in cases {
            assert_eq!(
                transport_duration_label_for(duration_sec),
                expected,
                "duration {duration_sec}"
            );
        }

        // State delegate: exactly transport_duration_label_for over the
        // stored duration_sec field.
        let t = TransportState::new(65.5, 30.0);
        assert_eq!(transport_duration_label(&t), "01:05.5");
        assert_eq!(
            transport_duration_label(&t),
            transport_duration_label_for(t.duration_sec)
        );
        // Default / zero-duration states.
        assert_eq!(
            transport_duration_label(&TransportState::default()),
            "00:00.0"
        );
        assert_eq!(
            transport_duration_label(&TransportState::new(0.0, 30.0)),
            "00:00.0"
        );
        // Direct field writes of invalid values sanitize on read and
        // are not written back (the label takes &TransportState).
        let mut t = TransportState {
            duration_sec: -5.0,
            ..TransportState::new(65.5, 30.0)
        };
        assert_eq!(transport_duration_label(&t), "00:00.0");
        assert_eq!(t.duration_sec, -5.0, "state left unmutated");
        t.duration_sec = f64::NAN;
        assert_eq!(transport_duration_label(&t), "00:00.0");
        assert!(t.duration_sec.is_nan(), "state left unmutated");
        t.duration_sec = 65.5;
        assert_eq!(transport_duration_label(&t), "01:05.5");
    }

    // --- loop status label + toolbar row (T1213) ---------------------------

    #[test]
    fn loop_status_label_is_off_or_formatted_range() {
        // Default state (looping off, no range): "Loop off".
        let mut t = TransportState::new(60.0, 30.0);
        assert_eq!(t.loop_status_label(), "Loop off");

        // A marked range alone is not enough: looping must be on for
        // there to be a display snapshot.
        assert!(t.set_loop_in(12.0));
        assert!(t.set_loop_out(34.5));
        assert_eq!(t.loop_status_label(), "Loop off");

        // Looping on with an effective range: the formatted range,
        // wherever the playhead is.
        assert!(t.toggle_loop());
        t.seek_clamped(20.0);
        assert_eq!(t.loop_status_label(), "Loop 00:12.0–00:34.5");
        assert_eq!(t.loop_status_label(), t.format_loop_range());

        // Looping on but the range cleared / only partially marked
        // again: back to "Loop off" (the tooltip-only case in the row).
        t.clear_loop_range();
        assert!(t.loop_enabled);
        assert_eq!(t.loop_status_label(), "Loop off");
        assert!(t.set_loop_in(12.0));
        assert_eq!(t.loop_status_label(), "Loop off");

        // Toggling looping back off also returns to "Loop off", even
        // with a complete range marked.
        assert!(t.set_loop_out(34.5));
        assert!(!t.toggle_loop());
        assert_eq!(t.loop_status_label(), "Loop off");
    }

    #[test]
    fn render_loop_status_row_smoke_renders_without_mutating() {
        use egui::{CentralPanel, RawInput};

        // One frame of the row in a panel, as a toolbar caller would
        // render it (the `render_crop_panel` smoke pattern). With no
        // pointer input nothing is clicked, so the state must come
        // through each frame untouched - in the `Some` branch
        // (visible label + progress bar + clear button) and in the
        // `None` branch (toggle tooltip only) alike. The click paths
        // themselves are the already-tested `toggle_loop` /
        // `clear_loop_range` methods.
        let ctx = Context::default();

        // Looping off, no range marked.
        let mut t = TransportState::new(60.0, 30.0);
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                render_loop_status_row(ui, &mut t);
            });
        });
        assert!(!t.loop_enabled, "rendering must not toggle loop");
        assert_eq!(t.loop_range_display(), None);

        // Valid range marked but looping off.
        assert!(t.set_loop_in(12.0));
        assert!(t.set_loop_out(34.5));
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                render_loop_status_row(ui, &mut t);
            });
        });
        assert!(!t.loop_enabled);
        assert_eq!(t.loop_in_sec, Some(12.0));
        assert_eq!(t.loop_out_sec, Some(34.5));

        // Looping on with an effective range: the `Some` branch,
        // mid-range at 20s of 12..34.5.
        assert!(t.toggle_loop());
        t.seek_clamped(20.0);
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                render_loop_status_row(ui, &mut t);
            });
        });
        assert!(t.loop_enabled);
        assert_eq!(t.loop_in_sec, Some(12.0));
        assert_eq!(t.loop_out_sec, Some(34.5));
        assert_eq!(t.loop_status_label(), "Loop 00:12.0–00:34.5");
        let display = t.loop_range_display().expect("active range displays");
        approx(display.progress as f64, 8.0 / 22.5, 1e-6);

        // Looping on with only a partial range: the `None` branch.
        t.clear_loop_range();
        assert!(t.set_loop_in(12.0));
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                render_loop_status_row(ui, &mut t);
            });
        });
        assert!(t.loop_enabled, "rendering must not toggle loop");
        assert_eq!(t.loop_in_sec, Some(12.0));
        assert_eq!(t.loop_out_sec, None);
        assert_eq!(t.loop_range_display(), None);
        assert_eq!(t.loop_status_label(), "Loop off");
    }

    #[test]
    fn shuttle_keys_escalate_and_cap() {
        let mut t = TransportState::new(60.0, 30.0);
        t.shuttle_forward();
        assert_eq!(t.rate, 1.0, "first L from stop is 1x");
        t.shuttle_forward();
        assert_eq!(t.rate, 2.0);
        t.shuttle_forward();
        assert_eq!(t.rate, 4.0);
        t.shuttle_forward();
        assert_eq!(t.rate, MAX_SHUTTLE_RATE, "capped");
        // Switching direction restarts at 1x in the new direction.
        t.shuttle_reverse();
        assert_eq!(t.rate, -1.0);
        t.shuttle_reverse();
        assert_eq!(t.rate, -2.0);
        t.shuttle_stop();
        assert!(!t.playing);
        assert_eq!(t.rate, 1.0);
        assert_eq!(t.last_shuttle_dir, 0, "stop/K clears the tier chain");
        assert_eq!(t.last_shuttle_press, None);
        // Rate multiplies the tick.
        t.shuttle_reverse();
        t.shuttle_reverse();
        t.seek_clamped(10.0);
        t.tick(1.0);
        approx(t.playhead_sec, 8.0, 1e-9);
    }

    #[test]
    fn next_shuttle_rate_tiers_mirror_web() {
        // T901 web parity: tiers are magnitudes 1, 2, 4 capped at
        // MAX_SHUTTLE_RATE (`source-monitor-store.ts:117-121` symmetric
        // nextShuttleRate; `useKeyboardShortcuts.ts:360-361` timeline L
        // `min(4, rate * 2)`). There is no web -5/-10/8x tier.
        assert_eq!(SHUTTLE_RATE_TIERS, [1.0, 2.0, 4.0]);
        assert_eq!(*SHUTTLE_RATE_TIERS.last().unwrap(), MAX_SHUTTLE_RATE);

        // Not recent (first press / opposite / expired / reset): tier 1
        // in `dir`, whatever the current rate was.
        assert_eq!(next_shuttle_rate(0.0, -1, false), -1.0);
        assert_eq!(next_shuttle_rate(1.0, -1, false), -1.0);
        assert_eq!(next_shuttle_rate(-4.0, 1, false), 1.0);
        assert_eq!(next_shuttle_rate(4.0, 1, false), 1.0);

        // Recent same-direction: 1 -> 2 -> 4 -> 4 in both directions.
        assert_eq!(next_shuttle_rate(-1.0, -1, true), -2.0);
        assert_eq!(next_shuttle_rate(-2.0, -1, true), -4.0);
        assert_eq!(next_shuttle_rate(-4.0, -1, true), -4.0, "capped");
        assert_eq!(next_shuttle_rate(1.0, 1, true), 2.0);
        assert_eq!(next_shuttle_rate(2.0, 1, true), 4.0);
        assert_eq!(next_shuttle_rate(4.0, 1, true), 4.0, "capped");

        // Between tiers steps to the next tier above the magnitude; a
        // zero/non-finite current reads as magnitude 0 (tier 1).
        assert_eq!(next_shuttle_rate(0.5, -1, true), -1.0);
        assert_eq!(next_shuttle_rate(3.0, 1, true), 4.0);
        assert_eq!(next_shuttle_rate(0.0, 1, true), 1.0);
        assert_eq!(next_shuttle_rate(f64::NAN, -1, true), -1.0);
        assert_eq!(next_shuttle_rate(f64::INFINITY, 1, true), 1.0);

        // No direction: the documented reset rate.
        assert_eq!(next_shuttle_rate(-4.0, 0, true), 1.0);
    }

    // --- J/K/L shuttle ladder (T1282) ------------------------------------------

    #[test]
    fn shuttle_ladder_walks_forward_and_clamps_at_top() {
        assert_eq!(SHUTTLE_LADDER, [-8.0, -4.0, -2.0, -1.0, 0.0, 1.0, 2.0, 4.0, 8.0]);
        assert_eq!(*SHUTTLE_LADDER.last().unwrap(), MAX_LADDER_SHUTTLE_RATE);

        // Repeated L from 0: 1 -> 2 -> 4 -> 8 -> 8 (top rung clamps).
        let mut rate = 0.0;
        for expected in [1.0, 2.0, 4.0, 8.0, 8.0] {
            rate = shuttle_rate_after(rate, ShuttleKey::Forward);
            assert_eq!(rate, expected, "repeated L");
        }

        // Repeated L walks the whole ladder through zero: L from -4 is
        // -2 (a gradual walk), not the windowed path's restart at +1.
        let mut rate = -8.0;
        for expected in [-4.0, -2.0, -1.0, 0.0, 1.0, 2.0, 4.0, 8.0, 8.0] {
            rate = shuttle_rate_after(rate, ShuttleKey::Forward);
            assert_eq!(rate, expected, "L walking up from -8");
        }
    }

    #[test]
    fn shuttle_ladder_walks_reverse_and_clamps_at_bottom() {
        // Repeated J from 0 mirrors L through zero to the bottom clamp.
        let mut rate = 0.0;
        for expected in [-1.0, -2.0, -4.0, -8.0, -8.0] {
            rate = shuttle_rate_after(rate, ShuttleKey::Reverse);
            assert_eq!(rate, expected, "repeated J");
        }

        // Repeated J walks the whole ladder down from the top.
        let mut rate = 8.0;
        for expected in [4.0, 2.0, 1.0, 0.0, -1.0, -2.0, -4.0, -8.0, -8.0] {
            rate = shuttle_rate_after(rate, ShuttleKey::Reverse);
            assert_eq!(rate, expected, "J walking down from 8");
        }
    }

    #[test]
    fn shuttle_pause_from_any_current_is_zero() {
        for current in [
            -8.0, -4.0, -2.0, -1.0, 0.0, 1.0, 2.0, 4.0, 8.0, // on-ladder
            2.5, -0.5, 100.0, -100.0, // off-ladder / past the ends
            f64::NAN, f64::INFINITY, f64::NEG_INFINITY, // non-finite
        ] {
            assert_eq!(
                shuttle_rate_after(current, ShuttleKey::Pause),
                0.0,
                "K from {current}"
            );
        }
    }

    #[test]
    fn shuttle_rate_after_snaps_off_ladder_in_travel_direction() {
        // Forward = smallest rung strictly above the current,
        // Reverse = largest rung strictly below it (2.5: L -> 4, J -> 2).
        let cases: [(f64, f64, f64); 10] = [
            (2.5, 4.0, 2.0),
            (-2.5, -2.0, -4.0),
            (0.5, 1.0, 0.0),
            (-0.5, 0.0, -1.0),
            (1.5, 2.0, 1.0),
            (-1.5, -1.0, -2.0),
            (3.0, 4.0, 2.0),
            (4.5, 8.0, 4.0),
            (7.9, 8.0, 4.0),
            (-7.9, -4.0, -8.0),
        ];
        for (current, forward, reverse) in cases {
            assert_eq!(
                shuttle_rate_after(current, ShuttleKey::Forward),
                forward,
                "L from {current}"
            );
            assert_eq!(
                shuttle_rate_after(current, ShuttleKey::Reverse),
                reverse,
                "J from {current}"
            );
        }
    }

    #[test]
    fn shuttle_rate_after_sanitizes_before_snapping() {
        // Finite past-the-ends currents clamp to [-8, 8] first...
        assert_eq!(shuttle_rate_after(100.0, ShuttleKey::Forward), 8.0);
        assert_eq!(shuttle_rate_after(100.0, ShuttleKey::Reverse), 4.0);
        assert_eq!(shuttle_rate_after(-100.0, ShuttleKey::Forward), -4.0);
        assert_eq!(shuttle_rate_after(-100.0, ShuttleKey::Reverse), -8.0);
        // ...but non-finite currents become 0.0 first (not a clamp to
        // an end): L -> 1, J -> -1, from NaN and both infinities.
        for current in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                shuttle_rate_after(current, ShuttleKey::Forward),
                1.0,
                "L from non-finite {current}"
            );
            assert_eq!(
                shuttle_rate_after(current, ShuttleKey::Reverse),
                -1.0,
                "J from non-finite {current}"
            );
        }
    }

    #[test]
    fn apply_shuttle_sets_rate_playing_and_returns_rate() {
        let mut t = TransportState::new(60.0, 30.0);
        t.seek_clamped(10.0);
        // Stored default rate is 1.0 (stopped): L steps the ladder to 2.
        assert_eq!(t.apply_shuttle(ShuttleKey::Forward), 2.0);
        assert_eq!(t.rate, 2.0);
        assert!(t.playing, "non-zero ladder rate plays");
        assert_eq!(t.last_shuttle_dir, 1);
        assert!(t.last_shuttle_press.is_some());
        assert_eq!(t.playhead_sec, 10.0, "shuttle never moves the playhead");

        // L, L reaches the top rung (stored as-is, above the T901
        // set_rate/tick cap of MAX_SHUTTLE_RATE) and clamps there.
        assert_eq!(t.apply_shuttle(ShuttleKey::Forward), 4.0);
        assert_eq!(t.apply_shuttle(ShuttleKey::Forward), 8.0);
        assert_eq!(t.rate, 8.0);
        assert_eq!(t.apply_shuttle(ShuttleKey::Forward), 8.0, "top rung clamps");

        // J walks back down through zero; landing on 0 pauses.
        for expected in [4.0, 2.0, 1.0, 0.0] {
            assert_eq!(t.apply_shuttle(ShuttleKey::Reverse), expected);
            assert_eq!(t.rate, expected);
            assert_eq!(t.playing, expected != 0.0, "playing derives from rate");
        }
        assert_eq!(t.last_shuttle_dir, -1);
        // One more J crosses zero into reverse playback.
        assert_eq!(t.apply_shuttle(ShuttleKey::Reverse), -1.0);
        assert!(t.playing);

        // K from a reverse rate pauses at exactly 0 and clears the
        // windowed-escalation tracking (unlike stop(), rate is not
        // reset to 1.0 here).
        assert_eq!(t.apply_shuttle(ShuttleKey::Pause), 0.0);
        assert_eq!(t.rate, 0.0);
        assert!(!t.playing);
        assert_eq!(t.last_shuttle_dir, 0);
        assert_eq!(t.last_shuttle_press, None);

        // Off-ladder stored rates snap in the direction of travel.
        t.rate = 2.5;
        t.playing = false;
        assert_eq!(t.apply_shuttle(ShuttleKey::Forward), 4.0);
        assert!(t.playing);
        t.rate = 2.5;
        assert_eq!(t.apply_shuttle(ShuttleKey::Reverse), 2.0);
        assert!(t.playing);
    }

    #[test]
    fn shuttle_press_window_escalates_expires_and_resets() {
        // Synthetic instants through the thin state integration, so the
        // window boundary is exact (real-time presses would be
        // flaky here). Timestamps are monotonic offsets from one base.
        let mut t = TransportState::new(60.0, 30.0);
        let base = Instant::now();
        // Plain `+ Duration` (offsets are <= ~11 s, never near overflow).
        let at = |ms: u64| base + Duration::from_millis(ms);

        // J,J,J,J within the window: -1 -> -2 -> -4 -> -4 (cap).
        t.apply_shuttle_press(-1, at(0));
        assert_eq!(t.rate, -1.0);
        assert_eq!(t.last_shuttle_dir, -1);
        assert_eq!(t.last_shuttle_press, Some(at(0)));
        assert!(t.playing);
        t.apply_shuttle_press(-1, at(100));
        assert_eq!(t.rate, -2.0);
        t.apply_shuttle_press(-1, at(200));
        assert_eq!(t.rate, -4.0);
        t.apply_shuttle_press(-1, at(300));
        assert_eq!(t.rate, -4.0, "capped at the top tier");

        // 501 ms after the last press the window has expired: tier 1.
        t.apply_shuttle_press(-1, at(300 + ESCALATION_WINDOW_MS + 1));
        assert_eq!(t.rate, -1.0, "expired window restarts at tier 1");
        // ...and a press right after that escalates again.
        t.apply_shuttle_press(-1, at(300 + ESCALATION_WINDOW_MS + 101));
        assert_eq!(t.rate, -2.0);

        // Opposite direction resets to tier 1, then escalates itself.
        t.apply_shuttle_press(1, at(300 + ESCALATION_WINDOW_MS + 201));
        assert_eq!(t.rate, 1.0, "opposite direction restarts at tier 1");
        assert_eq!(t.last_shuttle_dir, 1);
        t.apply_shuttle_press(1, at(300 + ESCALATION_WINDOW_MS + 301));
        assert_eq!(t.rate, 2.0);

        // K (stop) breaks the chain even inside the window: the next
        // press is tier 1, not a continuation of the pre-stop tier.
        t.stop();
        assert_eq!(t.last_shuttle_dir, 0);
        assert_eq!(t.last_shuttle_press, None);
        t.apply_shuttle_press(1, at(300 + ESCALATION_WINDOW_MS + 401));
        assert_eq!(t.rate, 1.0, "post-K press restarts at tier 1");

        // The window boundary itself is inclusive (<= WINDOW): exactly
        // 500 ms after the previous press still escalates, 501 ms does
        // not.
        let mut t = TransportState::new(60.0, 30.0);
        t.apply_shuttle_press(-1, at(10_000));
        assert_eq!(t.rate, -1.0);
        t.apply_shuttle_press(-1, at(10_000 + ESCALATION_WINDOW_MS));
        assert_eq!(t.rate, -2.0, "exactly at the window edge escalates");
        t.apply_shuttle_press(-1, at(10_000 + 2 * ESCALATION_WINDOW_MS + 1));
        assert_eq!(t.rate, -1.0, "one ms past the edge restarts");
    }

    #[test]
    fn handle_shortcuts_jkl_walk_ladder_and_k_pauses_at_zero() {
        // T1319: plain J/K/L now route via apply_shuttle's ladder
        // (not the T901 windowed tiers / shuttle_stop) - the
        // expectations below are the ladder walk from the default
        // stored rate 1.0.
        use egui::{Event, Modifiers, RawInput};

        fn tap(
            ctx: &Context,
            transport: &mut TransportState,
            view: &mut TimelineViewState,
            key: Key,
        ) -> bool {
            // Release-then-press (see the Space/L test above): egui
            // would otherwise rewrite a re-press of a still-down
            // synthetic key to an OS repeat, which J/K/L ignore.
            // (T1319: the ladder is stateless, so tap timing no
            // longer matters - there is no escalation window.)
            let ev = |pressed: bool| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            let _ = ctx.run(
                RawInput {
                    events: vec![ev(false), ev(true)],
                    ..Default::default()
                },
                |_| {},
            );
            handle_shortcuts(ctx, transport, view)
        }

        let ctx = Context::default();
        let mut transport = TransportState::new(60.0, 30.0);
        let mut view = TimelineViewState::new();

        // J from the default stored rate 1.0 steps one rung down to
        // 0 (paused), then walks -1 -> -2 -> -4 -> -8 and clamps.
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, 0.0, "T1319: J 1.0 -> 0 (paused at zero)");
        assert!(!transport.playing);
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -1.0);
        assert!(transport.playing);
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -2.0);
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -4.0);
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -8.0, "bottom ladder rung");
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -MAX_LADDER_SHUTTLE_RATE, "clamped at bottom rung");
        assert!(transport.playing);

        // L walks back up gradually through zero (no opposite-
        // direction restart at tier 1 as the windowed path did).
        assert!(tap(&ctx, &mut transport, &mut view, Key::L));
        assert_eq!(transport.rate, -4.0, "L from -8 walks to -4, not +1");
        assert!(tap(&ctx, &mut transport, &mut view, Key::L));
        assert_eq!(transport.rate, -2.0);

        // K pauses at exactly 0 (T1319 delta: legacy shuttle_stop
        // reset rate to 1.0) and clears the tracking fields.
        assert!(tap(&ctx, &mut transport, &mut view, Key::K));
        assert!(!transport.playing);
        assert_eq!(transport.rate, 0.0, "T1319: K pause-at-0, not reset to 1.0");
        assert_eq!(transport.last_shuttle_dir, 0);
        assert_eq!(transport.last_shuttle_press, None);
        // From paused-at-0, J steps to -1 (the ladder has no memory
        // of the pre-K -2 rate to resume or restart from).
        assert!(tap(&ctx, &mut transport, &mut view, Key::J));
        assert_eq!(transport.rate, -1.0, "post-K J steps 0 -> -1");
        assert!(transport.playing);
    }

    #[test]
    fn shuttle_key_for_plain_jkl_only_t1319() {
        use egui::Modifiers;

        // Plain J/K/L dispatch to the ladder keys.
        assert_eq!(shuttle_key_for(Key::J, Modifiers::NONE), Some(ShuttleKey::Reverse));
        assert_eq!(shuttle_key_for(Key::K, Modifiers::NONE), Some(ShuttleKey::Pause));
        assert_eq!(shuttle_key_for(Key::L, Modifiers::NONE), Some(ShuttleKey::Forward));

        // Shift disqualifies all three: Shift+L is handle_shortcuts'
        // loop toggle (unchanged by T1319), Shift+J/Shift+K are no-ops.
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        for key in [Key::J, Key::K, Key::L] {
            assert_eq!(shuttle_key_for(key, shift), None, "Shift+{key:?}");
        }

        // Any Alt/Ctrl/Cmd/MacCmd disqualifies, alone or with Shift.
        let disqualified = [
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            Modifiers {
                command: true,
                ..Modifiers::NONE
            },
            Modifiers {
                mac_cmd: true,
                ..Modifiers::NONE
            },
            Modifiers {
                shift: true,
                alt: true,
                ..Modifiers::NONE
            },
            Modifiers {
                shift: true,
                ctrl: true,
                ..Modifiers::NONE
            },
        ];
        for modifiers in disqualified {
            for key in [Key::J, Key::K, Key::L] {
                assert_eq!(shuttle_key_for(key, modifiers), None, "{key:?} + modifiers");
            }
        }

        // Non-shuttle keys never dispatch, plain or Shift.
        for key in [
            Key::Space,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Home,
            Key::End,
            Key::Equals,
            Key::Minus,
            Key::A,
        ] {
            assert_eq!(shuttle_key_for(key, Modifiers::NONE), None, "{key:?}");
            assert_eq!(shuttle_key_for(key, shift), None, "Shift+{key:?}");
        }
    }

    #[test]
    fn shuttle_label_table_t1717() {
        // Documented simple choice (T1717): sanitized 0 -> "0x", any
        // other finite rate -> "{rate}x" (Display trims trailing
        // zeros), sign kept for reverse; non-finite -> "0x".
        let cases: [(f64, &str); 13] = [
            (0.0, "0x"),
            (-0.0, "0x"),
            (1.0, "1x"),
            (2.0, "2x"),
            (4.0, "4x"),
            (-2.0, "-2x"),
            (-8.0, "-8x"),
            (2.5, "2.5x"),
            (0.25, "0.25x"),
            (f64::NAN, "0x"),
            (f64::INFINITY, "0x"),
            (f64::NEG_INFINITY, "0x"),
            (-1.0, "-1x"),
        ];
        for (rate, expected) in cases {
            assert_eq!(shuttle_label(rate), expected, "rate {rate}");
        }

        // State delegate: purely shuttle_label(self.rate), whatever
        // `playing` is (default rate 1.0, and a direct field write of
        // a non-finite rate an integrator might make).
        let mut t = TransportState::new(60.0, 30.0);
        assert_eq!(t.shuttle_status_label(), "1x");
        for rate in [0.0, 2.0, -8.0, 2.5, f64::NAN, f64::INFINITY] {
            t.rate = rate;
            assert_eq!(t.shuttle_status_label(), shuttle_label(rate), "rate {rate}");
        }
        t.rate = -2.0;
        t.pause();
        assert_eq!(t.shuttle_status_label(), "-2x", "pause preserves the rate label");
    }

    #[test]
    fn set_rate_clamps_and_drives_playing() {
        let mut t = TransportState::new(60.0, 30.0);
        t.set_rate(99.0);
        assert_eq!(t.rate, MAX_SHUTTLE_RATE);
        assert!(t.playing);
        t.set_rate(-99.0);
        assert_eq!(t.rate, -MAX_SHUTTLE_RATE);
        t.set_rate(0.0);
        assert!(!t.playing);
        t.set_rate(f64::NAN);
        assert_eq!(t.rate, 1.0);
        assert!(t.playing);
    }

    // --- seeking -------------------------------------------------------------

    #[test]
    fn seek_clamped_clamps_both_ends() {
        let mut t = TransportState::new(10.0, 30.0);
        assert_eq!(t.seek_clamped(-5.0), 0.0);
        assert_eq!(t.seek_clamped(999.0), 10.0);
        assert_eq!(t.seek_clamped(4.25), 4.25);
        assert_eq!(t.seek_clamped(f64::NAN), 0.0);
        assert_eq!(t.seek_clamped(f64::NEG_INFINITY), 0.0);
        assert_eq!(t.seek_clamped(f64::INFINITY), 10.0);
    }

    #[test]
    fn seek_clamped_unknown_duration_has_no_upper_bound() {
        let mut t = TransportState::new(0.0, 30.0);
        assert_eq!(t.seek_clamped(12345.0), 12345.0);
        assert_eq!(t.seek_clamped(-3.0), 0.0);
        assert_eq!(t.seek_clamped(f64::INFINITY), 0.0);
    }

    #[test]
    fn seek_by_clamps_and_ignores_nonfinite_deltas() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(9.0);
        assert_eq!(t.seek_by(5.0), 10.0);
        assert_eq!(t.seek_by(-50.0), 0.0);
        t.seek_clamped(5.0);
        assert_eq!(t.seek_by(f64::NAN), 5.0);
        assert_eq!(t.seek_by(f64::INFINITY), 5.0);
    }

    #[test]
    fn set_duration_reclamps_playhead() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(9.0);
        t.set_duration(4.0);
        assert_eq!(t.playhead_sec, 4.0);
        t.set_duration(-1.0);
        assert_eq!(t.duration_sec, 0.0, "invalid duration means unknown");
        assert_eq!(t.playhead_sec, 4.0, "no upper clamp when unknown");
    }

    // --- frame stepping -------------------------------------------------------

    #[test]
    fn step_frame_at_2997_moves_one_rational_frame() {
        // 29.97 as the UI spells it: one frame is 1/29.97 s, within float
        // tolerance of the exact NTSC interval 1001/30000 s.
        let mut t = TransportState::new(200.0, 29.97);
        let one = t.step_frame(1);
        approx(one, 1.0 / 29.97, 1e-9);
        approx(one, 1001.0 / 30000.0, 1e-7);
        // 2997 of those frames make (to float tolerance) exactly 100 s.
        let mut t = TransportState::new(200.0, 29.97);
        for _ in 0..2997 {
            t.step_frame(1);
        }
        approx(t.playhead_sec, 100.0, 1e-6);
        assert!(
            (2996..=2997).contains(&t.current_frame()),
            "frame index within float tolerance of 2997, got {}",
            t.current_frame()
        );
    }

    #[test]
    fn step_frame_with_exact_ntsc_rate() {
        let mut t = TransportState::new(200.0, 30000.0 / 1001.0);
        approx(t.step_frame(1), 1001.0 / 30000.0, 1e-12);
        approx(t.step_frame(-1), 0.0, 1e-12);
    }

    #[test]
    fn step_frame_from_fractional_position_lands_on_next_boundary() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(1.01); // frame 30.3
        approx(t.step_frame(1), 31.0 / 30.0, 1e-9);
        t.seek_clamped(1.01);
        approx(t.step_frame(-1), 1.0, 1e-9);
        // From exactly on a boundary it moves a full frame.
        t.seek_clamped(1.0); // frame 30 exactly
        approx(t.step_frame(1), 31.0 / 30.0, 1e-9);
        approx(t.step_frame(-1), 1.0, 1e-9);
    }

    #[test]
    fn step_frame_pauses_and_clamps_at_ends() {
        let mut t = TransportState::new(2.0, 25.0);
        t.play();
        t.seek_clamped(1.99);
        t.step_frame(1);
        assert_eq!(t.playhead_sec, 2.0, "clamped at duration");
        assert!(!t.playing, "stepping pauses");
        for _ in 0..100 {
            t.step_frame(-1);
        }
        assert_eq!(t.playhead_sec, 0.0, "clamped at zero");
    }

    #[test]
    fn invalid_fps_falls_back_to_default_when_stepping() {
        let mut t = TransportState {
            fps: 0.0, // direct field write bypasses normalization
            ..TransportState::new(10.0, 30.0)
        };
        assert_eq!(t.frame_rate(), DEFAULT_FPS);
        approx(t.step_frame(1), 1.0 / DEFAULT_FPS, 1e-9);
        assert_eq!(t.fps, 0.0, "stepping does not rewrite the stored fps");
    }

    // --- play/pause -------------------------------------------------------------

    #[test]
    fn toggle_playing_round_trips_and_play_restarts_at_end() {
        let mut t = TransportState::new(10.0, 30.0);
        t.toggle_playing();
        assert!(t.playing);
        t.toggle_playing();
        assert!(!t.playing);
        t.seek_clamped(10.0);
        t.play();
        assert_eq!(t.playhead_sec, 0.0, "play at the end restarts");
        assert!(t.playing);
    }

    // --- timeline view -----------------------------------------------------------

    #[test]
    fn zoom_in_out_steps_and_clamps() {
        let mut v = TimelineViewState::new();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.zoom_in(), DEFAULT_PX_PER_SEC * ZOOM_FACTOR);
        assert_eq!(v.zoom_out(), DEFAULT_PX_PER_SEC);
        for _ in 0..100 {
            v.zoom_in();
        }
        assert_eq!(v.px_per_sec, MAX_PX_PER_SEC);
        for _ in 0..200 {
            v.zoom_out();
        }
        assert_eq!(v.px_per_sec, MIN_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(1e9), MAX_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(0.0), DEFAULT_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(f32::NAN), DEFAULT_PX_PER_SEC);
    }

    #[test]
    fn view_clamp_sanitizes_direct_field_writes() {
        let mut v = TimelineViewState {
            px_per_sec: 999_999.0,
            scroll_x: -50.0,
        };
        v.clamp();
        assert_eq!(v.px_per_sec, MAX_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
        v.px_per_sec = f32::INFINITY;
        v.scroll_x = f32::NAN;
        v.clamp();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
        assert_eq!(v.scroll_by(120.5), 120.5);
        assert_eq!(v.scroll_by(-1000.0), 0.0, "scroll never goes negative");
    }

    #[test]
    fn view_time_pixel_conversions_round_trip() {
        let mut v = TimelineViewState {
            px_per_sec: 100.0,
            scroll_x: 50.0,
        };
        assert_eq!(v.time_to_x(1.5), 100.0);
        assert_eq!(v.x_to_time(100.0), 1.5);
        assert_eq!(v.x_to_time(-1000.0), 0.0, "times clamp at zero");
        let (start, end) = v.visible_range(800.0);
        assert_eq!(start, 0.5);
        assert_eq!(end, 8.5);
        v.set_scroll_x(-10.0);
        assert_eq!(v.scroll_x, 0.0);
    }

    #[test]
    fn zoom_to_fit_uses_full_width_and_resets_scroll() {
        let mut v = TimelineViewState {
            px_per_sec: 10.0,
            scroll_x: 500.0,
        };
        assert_eq!(v.zoom_to_fit(10.0, 1000.0), 100.0);
        assert_eq!(v.scroll_x, 0.0);
        assert_eq!(v.zoom_to_fit(100_000.0, 1000.0), MIN_PX_PER_SEC, "clamped");
        let before = v.px_per_sec;
        assert_eq!(v.zoom_to_fit(0.0, 1000.0), before, "bad input is a no-op");
        v.reset_zoom();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
    }

    // --- shortcuts ----------------------------------------------------------------

    #[test]
    fn handle_shortcuts_space_arrows_home_end_and_zoom() {
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: Key, repeat: bool) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers: Modifiers::NONE,
            }
        }

        // A fresh tap of `key`: prepend its release, because egui
        // tracks `keys_down` across frames and would rewrite a re-press
        // of a still-down synthetic key to `repeat = true`, which the
        // shuttle keys (correctly) ignore.
        fn tap(
            ctx: &Context,
            transport: &mut TransportState,
            view: &mut TimelineViewState,
            key: Key,
        ) -> bool {
            let _ = ctx.run(
                RawInput {
                    events: vec![
                        Event::Key {
                            key,
                            physical_key: None,
                            pressed: false,
                            repeat: false,
                            modifiers: Modifiers::NONE,
                        },
                        key_event(key, false),
                    ],
                    ..Default::default()
                },
                |_| {},
            );
            handle_shortcuts(ctx, transport, view)
        }

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();

        // Space toggles play, then — crucially — an OS key-repeat of
        // Space does not toggle it back.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Space, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(transport.playing);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Space, true)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(!handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(transport.playing, "repeat Space must not re-toggle");

        // T1319: L walks the ladder from the stored rate Space's
        // play() left (1.0): 1.0 -> 2.0 -> 4.0 (no window/tier
        // restart); K below then pauses at 0.0.
        assert!(tap(&ctx, &mut transport, &mut view, Key::L));
        assert_eq!(transport.rate, 2.0, "T1319: L steps stored 1.0 up to 2.0");
        assert_eq!(transport.last_shuttle_dir, 1);
        assert!(tap(&ctx, &mut transport, &mut view, Key::L));
        assert_eq!(transport.rate, 4.0);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::K, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(!transport.playing);
        assert_eq!(transport.rate, 0.0, "T1319: K pauses at 0, not reset to 1.0");
        assert_eq!(transport.last_shuttle_dir, 0, "K/Pause clears the tracking");
        assert_eq!(transport.last_shuttle_press, None);

        // Arrow steps a frame (and repeats are allowed through).
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::ArrowRight, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        approx(transport.playhead_sec, 1.0 / 30.0, 1e-9);

        // End jumps to the duration, Home back to zero.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::End, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(transport.playhead_sec, 10.0);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Home, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(transport.playhead_sec, 0.0);

        // `=` zooms the timeline view in.
        let zoom_before = view.px_per_sec;
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Equals, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);

        // An unrelated key is not handled.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::A, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(!handle_shortcuts(&ctx, &mut transport, &mut view));
    }

    #[test]
    fn handle_shortcuts_exact_modifiers_shift_alt_ctrl() {
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            }
        }

        fn press(
            ctx: &Context,
            transport: &mut TransportState,
            view: &mut TimelineViewState,
            event: Event,
        ) -> bool {
            // A non-repeat press is a fresh tap, so prepend its release:
            // egui tracks `keys_down` across frames and rewrites a press
            // of an already-down key to `repeat = true`, which would turn
            // a re-tap of a never-released synthetic key into a held-key
            // repeat. Repeat presses go as-is (the key is still down).
            let mut events = Vec::new();
            if let Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } = &event
            {
                events.push(Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: *modifiers,
                });
            }
            events.push(event);
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |_| {},
            );
            handle_shortcuts(ctx, transport, view)
        }

        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let command = Modifiers {
            command: true,
            ..Modifiers::NONE
        };

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();
        transport.seek_clamped(5.0);

        // Plain unchanged: ArrowRight still steps exactly one frame.
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, Modifiers::NONE)
        ));
        approx(transport.playhead_sec, 5.0 + 1.0 / 30.0, 1e-9);

        // Shift+arrows seek ±1s (not a frame step), stop playback like
        // the other seek keys, allow repeat while held, clamp at ends.
        transport.seek_clamped(5.0);
        transport.play();
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, shift)
        ));
        approx(transport.playhead_sec, 6.0, 1e-9);
        assert!(!transport.playing, "±1s seek stops playback");
        assert_eq!(transport.rate, 1.0);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, true, shift)
        ));
        approx(transport.playhead_sec, 7.0, 1e-9);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowLeft, false, shift)
        ));
        approx(transport.playhead_sec, 6.0, 1e-9);
        transport.seek_clamped(0.5);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowLeft, false, shift)
        ));
        assert_eq!(transport.playhead_sec, 0.0, "clamped at zero");

        // Shift+L toggles loop instead of shuttling forward; repeats
        // of the toggle chord do not re-fire.
        assert!(!transport.loop_enabled);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, shift)
        ));
        assert!(transport.loop_enabled);
        assert!(!transport.playing, "loop toggle must not shuttle");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, true, shift)
        ));
        assert!(transport.loop_enabled, "repeat Shift+L must not re-toggle");
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, shift)
        ));
        assert!(!transport.loop_enabled);

        // Shift+Space / Shift+J / Shift+K are no-ops here (web has no
        // shift+space or shift+j default; shift+k is add-edit, for
        // which transport has no op) and must not hit the plain keys.
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, shift)
        ));
        assert!(!transport.playing);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::J, false, shift)
        ));
        assert!(!transport.playing);
        assert_eq!(transport.rate, 1.0);
        transport.shuttle_reverse();
        transport.shuttle_reverse();
        assert_eq!(transport.rate, -2.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::K, false, shift)
        ));
        assert!(transport.playing, "Shift+K must not shuttle-stop");
        assert_eq!(transport.rate, -2.0);
        transport.shuttle_stop();

        // Alt+anything is a no-op, never falling through to the plain
        // actions (web Alt+J/L are J/L-cuts, Alt+arrows nudges — no
        // native ops exist for them yet).
        transport.seek_clamped(5.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::J, false, alt)
        ));
        assert!(!transport.playing, "Alt+J must not shuttle reverse");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, alt)
        ));
        assert!(!transport.playing, "Alt+L must not shuttle forward");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, alt)
        ));
        approx(transport.playhead_sec, 5.0, 1e-9);

        // Ctrl/Cmd+anything is left to app-level handlers elsewhere.
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, ctrl)
        ));
        assert!(!transport.playing, "Ctrl+Space must not toggle play");
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, command)
        ));
        assert!(!transport.playing, "Cmd+Space must not toggle play");
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, ctrl)
        ));
        approx(transport.playhead_sec, 5.0, 1e-9);

        // Documented zoom alias: Shift+= (the `+` key) zooms in;
        // Shift+- and Alt+= do not.
        let zoom_before = view.px_per_sec;
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Equals, false, shift)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Minus, false, shift)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Equals, false, alt)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
    }

    #[test]
    fn handle_shortcuts_alt_brackets_nudge_loop_range() {
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            }
        }

        fn press(
            ctx: &Context,
            transport: &mut TransportState,
            view: &mut TimelineViewState,
            event: Event,
        ) -> bool {
            // Fresh non-repeat taps get a preceding release (egui
            // rewrites a re-press of a still-down synthetic key to a
            // repeat; see the exact-modifiers test). Repeat presses
            // go as-is.
            let mut events = Vec::new();
            if let Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } = &event
            {
                events.push(Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: *modifiers,
                });
            }
            events.push(event);
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |_| {},
            );
            handle_shortcuts(ctx, transport, view)
        }

        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::NONE
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();
        assert!(transport.set_loop_in(2.0));
        assert!(transport.set_loop_out(5.0));
        transport.seek_clamped(3.0);
        // Loop trim works on the stored endpoints whether or not
        // looping is enabled (like the plain setters); toggle it on
        // only at the end to re-check Shift+L below.

        // Plain brackets are not transport's: exact-plain `[/]` are
        // consumed by the app poll for edit-point seeks (T2967; the
        // widget's former plain-bracket cycling was removed in
        // T2974), so transport neither handles nor consumes them.
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::OpenBracket, false, Modifiers::NONE)
        ));
        assert_eq!(transport.loop_in_sec, Some(2.0));

        // Alt+[ moves the in point 0.1s earlier; nothing else moves.
        let rate_before = transport.rate;
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::OpenBracket, false, alt)
        ));
        approx(transport.loop_in_sec.unwrap(), 1.9, 1e-9);
        assert_eq!(transport.loop_out_sec, Some(5.0));
        assert_eq!(transport.playhead_sec, 3.0);
        assert_eq!(transport.rate, rate_before, "Alt+[ must not shuttle");
        assert!(!transport.playing);

        // Alt+] moves the out point 0.1s later, and a held repeat
        // nudges again (repeats allowed, like zoom).
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::CloseBracket, false, alt)
        ));
        approx(transport.loop_out_sec.unwrap(), 5.1, 1e-9);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::CloseBracket, true, alt)
        ));
        approx(transport.loop_out_sec.unwrap(), 5.2, 1e-9);

        // Shift multiplies the step by 10 (1s).
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::OpenBracket, false, alt_shift)
        ));
        approx(transport.loop_in_sec.unwrap(), 0.9, 1e-9);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::CloseBracket, false, alt_shift)
        ));
        approx(transport.loop_out_sec.unwrap(), 6.2, 1e-9);

        // Ctrl+[ is not loop trim (Alt required, Ctrl disqualifies)
        // and is left unconsumed.
        let ctrl_alt = Modifiers {
            alt: true,
            ctrl: true,
            ..Modifiers::NONE
        };
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::OpenBracket, false, ctrl_alt)
        ));
        approx(transport.loop_in_sec.unwrap(), 0.9, 1e-9);

        // T1319 region preserved: Shift+L still toggles loop (and
        // never shuttles), Alt+J still does nothing here.
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, shift)
        ));
        assert!(transport.loop_enabled, "Shift+L toggles loop after Alt nudges");
        assert!(!transport.playing);
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::J, false, alt)
        ));
        assert!(!transport.playing, "Alt+J must not shuttle");

        // The chord is consumed even with no endpoint to move.
        let mut bare = TransportState::new(10.0, 30.0);
        assert!(press(
            &ctx,
            &mut bare,
            &mut view,
            key_event(Key::OpenBracket, false, alt)
        ));
        assert_eq!(bare.loop_in_sec, None);
    }

    // --- focus-aware consumption (T962, A11Y-AUDIT §1.4) ---------------------

    #[test]
    fn should_consume_for_focus_table() {
        let canvas = Id::new("transport-test-canvas");
        let other = Id::new("transport-test-other-widget");
        let sensitive = [
            Key::Space,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Home,
            Key::End,
        ];
        // Nothing focused: the pre-T962 default path — consume everything,
        // whether or not a canvas id has been registered.
        for key in sensitive {
            assert!(should_consume_for_focus(None, Some(canvas), key), "{key:?}");
            assert!(should_consume_for_focus(None, None, key), "{key:?}");
        }
        // The timeline canvas itself focused: consume (transport keeps
        // Space/arrows/Home/End in the timeline context; Shift+arrows
        // share the ArrowLeft/ArrowRight `Key`s covered here).
        for key in sensitive {
            assert!(
                should_consume_for_focus(Some(canvas), Some(canvas), key),
                "{key:?}"
            );
        }
        // Any other widget focused: do not consume the sensitive keys, so
        // Space activates a focused button and arrows adjust a focused
        // slider. This holds with or without a registered canvas.
        for key in sensitive {
            assert!(
                !should_consume_for_focus(Some(other), Some(canvas), key),
                "{key:?}"
            );
            assert!(
                !should_consume_for_focus(Some(other), None, key),
                "{key:?}"
            );
        }
        // Letters and zoom are consumed regardless of (non-text) focus:
        // no egui widget activates/adjusts on them by default.
        for key in [Key::J, Key::K, Key::L, Key::Equals, Key::Minus] {
            for focused in [None, Some(canvas), Some(other)] {
                assert!(
                    should_consume_for_focus(focused, Some(canvas), key),
                    "{key:?} focused={focused:?}"
                );
            }
        }
    }

    /// Focused-widget harness (T962): widget focus is established with
    /// `request_focus()` in one `ctx.run` frame and the key press lands
    /// in the next frame, with `handle_shortcuts` called *before* the
    /// panel — the production order. The canvas-id registry is
    /// process-global, and `timeline::timeline_ui_readonly` (plus app
    /// frames rendering the timeline) re-registers its canvas id every
    /// frame it renders, in parallel test threads of the same binary,
    /// so an earlier frame's registration cannot be asserted later:
    /// the canvas stage below re-registers its id immediately before
    /// `handle_shortcuts` reads it. T2176: the registry is now
    /// driving-thread scoped first (see `THREAD_TIMELINE_CANVAS_ID`),
    /// and the non-canvas stages likewise re-register a sentinel
    /// canvas id — distinct from the focused widget, as this app's
    /// canvas would be in its own context — immediately before
    /// `handle_shortcuts`, so a parallel timeline test's structurally
    /// identical canvas id cannot alias the focused slider.
    #[test]
    fn handle_shortcuts_yields_to_focused_widgets_but_not_canvas() {
        use egui::{CentralPanel, Event, Modifiers, RawInput, Sense, Slider, Vec2};

        fn key_events(key: Key) -> Vec<Event> {
            // Release-then-press, as in the tests above: egui would
            // otherwise rewrite a re-press of a still-down synthetic key
            // to an OS repeat, which Space/J/K/L ignore.
            vec![
                Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
            ]
        }

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();
        let mut handled = false;
        let mut focused_at_handle: Option<Id> = None;
        // This context's stand-in canvas registration for the
        // non-canvas stages (T2176, see the harness doc above):
        // distinct from every focused widget below.
        let canvas_sentinel = Id::new("transport-test-canvas-sentinel");

        // -- Focused button: Space activates it, transport stays out. --
        let mut button_id: Option<Id> = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut clicked = false;
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::Space),
                ..Default::default()
            },
            |ctx| {
                focused_at_handle = ctx.memory(|m| m.focused());
                // T2176: this context's canvas registration, adjacent
                // to the read (as in the canvas stage below).
                register_canvas_id(canvas_sentinel);
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    clicked = ui.button("Activate").clicked();
                });
            },
        );
        assert_eq!(
            focused_at_handle, button_id,
            "harness: button must hold focus in the action frame"
        );
        assert!(!handled, "Space must not be consumed with a button focused");
        assert!(clicked, "focused button must receive the Space activation");
        assert!(
            !transport.playing,
            "transport must not toggle play on focused-button Space"
        );

        // -- Focused button: letters and zoom still reach transport. --
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::L),
                ..Default::default()
            },
            |ctx| {
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.button("Activate");
                });
            },
        );
        assert!(handled, "L must still shuttle with a button focused");
        assert!(transport.playing);
        // T1319: ladder from default stored 1.0 -> 2.0 (was tier-1 1.0).
        assert_eq!(transport.rate, 2.0, "T1319: first L steps 1.0 -> 2.0");
        let zoom_before = view.px_per_sec;
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::Equals),
                ..Default::default()
            },
            |ctx| {
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.button("Activate");
                });
            },
        );
        assert!(handled, "= must still zoom with a button focused");
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);

        // -- Focused slider: arrows adjust it, not the playhead. --
        transport.shuttle_stop();
        let mut slider_value = 5.0_f64;
        let mut slider_id: Option<Id> = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(Slider::new(&mut slider_value, 0.0..=10.0).step_by(1.0));
                slider_id = Some(response.id);
                response.request_focus();
            });
        });
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::ArrowRight),
                ..Default::default()
            },
            |ctx| {
                focused_at_handle = ctx.memory(|m| m.focused());
                // T2176: this context's canvas registration, adjacent
                // to the read. Without it the process-wide fallback
                // can hold a parallel timeline test's canvas id,
                // which structurally equals this slider's id (both
                // are the first allocation in the first child `Ui`
                // of a `CentralPanel` in their own context), aliasing
                // the slider as the canvas.
                register_canvas_id(canvas_sentinel);
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.add(Slider::new(&mut slider_value, 0.0..=10.0).step_by(1.0));
                });
            },
        );
        assert_eq!(
            focused_at_handle, slider_id,
            "harness: slider must hold focus in the action frame"
        );
        assert!(!handled, "arrows must not be consumed with a slider focused");
        assert_eq!(transport.playhead_sec, 0.0, "playhead must not step");
        assert_eq!(slider_value, 6.0, "one ArrowRight step_by(1.0) applies");

        // -- Focused text edit: even letters stay with the field. --
        let mut text = String::from("hi");
        let mut text_id: Option<Id> = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::L),
                ..Default::default()
            },
            |ctx| {
                focused_at_handle = ctx.memory(|m| m.focused());
                // T2176: this context's canvas registration, adjacent
                // to the read (as in the canvas stage below).
                register_canvas_id(canvas_sentinel);
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.add(egui::TextEdit::singleline(&mut text));
                });
            },
        );
        assert_eq!(
            focused_at_handle, text_id,
            "harness: text edit must hold focus in the action frame"
        );
        assert!(!handled, "no shortcut may fire while a text edit is focused");
        assert!(!transport.playing, "L must not shuttle while typing");
        assert_eq!(text, "hi");

        // -- Focused timeline canvas: Space toggles play again. --
        let mut canvas_widget_id: Option<Id> = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let (_rect, response) =
                    ui.allocate_exact_size(Vec2::new(120.0, 24.0), Sense::click_and_drag());
                canvas_widget_id = Some(response.id);
                response.request_focus();
                // Mirrors `timeline::timeline_ui_readonly` (T962).
                register_canvas_id(response.id);
            });
        });
        // No assertion on the registry's value between frames: it is
        // process-global and timeline tests rendering
        // `timeline_ui_readonly` in parallel re-register their own
        // canvas id every frame they render (timeline.rs), so a value
        // asserted here would race those threads. The action frame
        // instead re-registers this canvas id immediately before
        // `handle_shortcuts` reads it (below) — the previous frame's
        // production registration, restored at the point of use.
        let mut canvas_widget_id_action: Option<Id> = None;
        let _ = ctx.run(
            RawInput {
                events: key_events(Key::Space),
                ..Default::default()
            },
            |ctx| {
                focused_at_handle = ctx.memory(|m| m.focused());
                // Re-establish the registration `handle_shortcuts`
                // reads first, adjacent to the call, in case a
                // parallel timeline test overwrote the global
                // registry since the request frame above.
                register_canvas_id(
                    canvas_widget_id.expect("harness: canvas id captured in request frame"),
                );
                handled = handle_shortcuts(ctx, &mut transport, &mut view);
                CentralPanel::default().show(ctx, |ui| {
                    let (_rect, response) =
                        ui.allocate_exact_size(Vec2::new(120.0, 24.0), Sense::click_and_drag());
                    canvas_widget_id_action = Some(response.id);
                });
            },
        );
        assert_eq!(
            focused_at_handle, canvas_widget_id,
            "harness: canvas must hold focus in the action frame"
        );
        assert_eq!(
            canvas_widget_id_action, canvas_widget_id,
            "harness: canvas id must be stable across frames"
        );
        assert!(handled, "Space must toggle play with the canvas focused");
        assert!(transport.playing);
    }
}
