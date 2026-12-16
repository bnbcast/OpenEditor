//! Pure timeline clip operations (T649): the MIGRATION M2
//! `nudge` and rate-`stretch` core ops, as standalone helpers over
//! a `&mut [TimelineClip]` slice.
//!
//! `timeline.rs` already carries drag/trim/split and the
//! roll/slide/slip edit-point ops; the two whole-clip ops the web
//! planner exposes (`timeline-tool-nudge.ts` nudges and
//! `prepareMultiRateStretch`-style rate stretching, MIGRATION
//! §3.4.8/§3.4.9) were missing, so they live here as small pure
//! functions a keyboard handler, speed panel or drag tool can call
//! without a `Context`:
//!
//! - [`nudge_clip`] / [`nudge_selected`] — shift one clip's
//!   `start_sec` by a delta, clamped to `>= 0.0`.
//! - [`rate_stretch_clip`] / [`rate_stretch_selected`] — change one
//!   clip's playback rate while preserving its source length, so
//!   the timeline duration scales `old_duration * old_rate /
//!   new_rate` (see [`stretched_duration`]).
//!
//! Semantics shared by all four ops:
//!
//! - **Single clip, no ripple/collision.** Only the addressed
//!   clip changes; neighbours are never pushed and overlaps are
//!   allowed (the caller owns ripple, snapping and collision
//!   policy, as with `timeline::slide_clip`). Rate stretch
//!   anchors `start_sec` and may extend past the timeline end.
//!   Multi-selection / linked-audio stretching is the caller's
//!   loop over [`rate_stretch_clip`], not built in here.
//! - **Sanitizing.** Non-finite or negative stored times count as
//!   `0.0` (mirroring `timeline.rs`'s private
//!   `sanitize_non_negative`), rates go through
//!   `crate::speed::clamp_rate` (`0.1..=4.0`, non-finite -> `1.0`)
//!   via the clip's own sanitized rate and
//!   [`crate::timeline::sanitize_speed_rate`], and results that
//!   would overflow `f32` are capped at `f32::MAX` instead of
//!   becoming infinite. Only `nudge_clip` rejects a non-finite
//!   *argument* (its delta); a non-finite rate argument to a
//!   stretch is clamped to `1.0×` by `clamp_rate`, not rejected.
//! - **Return value.** `true` when the op was applied to a clip
//!   (for a nudge, a zero delta counts — see [`nudge_clip`]);
//!   `false` when there was nothing to act on (bad index, or
//!   `selected: None` for the `*_selected` variants), leaving the
//!   slice untouched.

use crate::timeline::TimelineClip;

/// New timeline duration after changing a clip's playback rate
/// from `old_rate` to `new_rate`, preserving the source length:
///
/// `duration_sec * clamped(old_rate) / clamped(new_rate)`
///
/// (the source length is `duration_sec * old_rate`; dividing it
/// by the new rate gives the new timeline occupancy — the same
/// source/rate math as `crate::speed::effective_duration`).
/// E.g. `stretched_duration(10.0, 1.0, 2.0) == 5.0` (doubling the
/// rate halves the duration) and a clip occupying 5s at `2.0×`
/// (10s of source) stretched to `0.5×` occupies 20s — four times
/// its previous duration.
///
/// Pure: both rates are clamped on the fly via
/// `crate::speed::clamp_rate` (`0.1..=4.0`, non-finite -> `1.0×`),
/// so an unsanitised `old_rate` of `100.0` behaves as `4.0×`. A
/// non-finite or negative `duration_sec` yields `0.0`; a result
/// too large for `f32` is capped at `f32::MAX` (never infinite).
pub fn stretched_duration(duration_sec: f32, old_rate: f64, new_rate: f64) -> f32 {
    let duration = sanitize_non_negative(duration_sec) as f64;
    if duration == 0.0 {
        return 0.0;
    }
    let stretched =
        duration * crate::speed::clamp_rate(old_rate) / crate::speed::clamp_rate(new_rate);
    clamp_non_negative_to_f32(stretched)
}

/// Nudge the clip at `clip_index` along the timeline by
/// `delta_sec` seconds (negative nudges left): its `start_sec`
/// becomes `start_sec + delta_sec`, clamped to `>= 0.0`.
///
/// Returns `true` when the op was applied, `false` — leaving the
/// slice untouched — when `clip_index` is out of range or
/// `delta_sec` is non-finite (`NaN`/±∞). A zero delta on a valid
/// index is defined as a **true no-op**: it returns `true` and
/// leaves the clip completely untouched (even a stored
/// unsanitised `start_sec` is preserved verbatim).
///
/// For a non-zero delta the stored start is sanitized first
/// (non-finite/negative counts as `0.0`, as in `timeline.rs`), the
/// sum is computed in `f64`, clamped to `>= 0.0`, and capped at
/// `f32::MAX` rather than overflowing to infinity. Only
/// `start_sec` changes: duration, track, rate and every other
/// field are untouched, and there is no snapping, collision
/// handling or upper bound (no timeline duration is consulted).
pub fn nudge_clip(clips: &mut [TimelineClip], clip_index: usize, delta_sec: f32) -> bool {
    if !delta_sec.is_finite() {
        return false;
    }
    let Some(clip) = clips.get_mut(clip_index) else {
        return false;
    };
    if delta_sec == 0.0 {
        return true;
    }
    let nudged = sanitize_non_negative(clip.start_sec) as f64 + delta_sec as f64;
    clip.start_sec = clamp_non_negative_to_f32(nudged);
    true
}

/// [`nudge_clip`] on the selected clip: `selected` is the
/// positional selection used by `timeline.rs` (an index into
/// `clips`), taken as a plain `Option<usize>` so callers can pass
/// `state.selected` without this module depending on
/// `TimelineState`.
///
/// `None` (no selection) is a no-op returning `false` — unlike a
/// zero delta on a valid index, which [`nudge_clip`] reports as
/// `true`. `Some(index)` delegates to [`nudge_clip`] unchanged,
/// so a bad index or non-finite delta also returns `false`.
pub fn nudge_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    delta_sec: f32,
) -> bool {
    let Some(clip_index) = selected else {
        return false;
    };
    nudge_clip(clips, clip_index, delta_sec)
}

/// Change the playback rate of the clip at `clip_index` to
/// `new_rate`, preserving its source length: the clip's
/// `duration_sec` becomes
/// `old_duration * old_sanitized_rate / clamped_new_rate`
/// (see [`stretched_duration`]), and `speed_rate` is stored via
/// [`crate::timeline::sanitize_speed_rate`] (itself
/// `crate::speed::clamp_rate` through an `f32` round trip).
///
/// `new_rate` is clamped via `crate::speed::clamp_rate` into
/// `0.1..=4.0`; a non-finite `new_rate` is **not** rejected — it
/// falls back to `1.0×`, so stretching to `NaN` re-times the clip
/// to normal speed (and to its full source length). The old rate
/// is likewise read sanitized ([`TimelineClip::sanitized_speed_rate`]),
/// so a rate written straight into the pub field (`100.0`, `NaN`)
/// behaves as its clamped value. A non-finite/negative stored
/// duration counts as `0.0` and stays `0.0`.
///
/// Returns `true` when the clip exists (the rate is always
/// applicable after clamping), `false` — leaving the slice
/// untouched — only on a bad `clip_index`. `start_sec` is the
/// anchor and does not move; only `duration_sec` and
/// `speed_rate` change. No ripple or collision handling: the
/// resized clip may overlap its neighbours or run past the
/// timeline end (see the module docs).
pub fn rate_stretch_clip(clips: &mut [TimelineClip], clip_index: usize, new_rate: f64) -> bool {
    let Some(clip) = clips.get_mut(clip_index) else {
        return false;
    };
    let clamped_new_rate = crate::speed::clamp_rate(new_rate);
    let old_rate = clip.sanitized_speed_rate() as f64;
    let old_duration_sec = sanitize_non_negative(clip.duration_sec);
    clip.duration_sec = stretched_duration(old_duration_sec, old_rate, clamped_new_rate);
    clip.speed_rate = crate::timeline::sanitize_speed_rate(clamped_new_rate as f32);
    true
}

/// [`rate_stretch_clip`] on the selected clip: `selected` is the
/// positional selection used by `timeline.rs`, taken as a plain
/// `Option<usize>` (see [`nudge_selected`]).
///
/// `None` (no selection) is a no-op returning `false`, whatever
/// `new_rate` is. `Some(index)` delegates to
/// [`rate_stretch_clip`] unchanged, so a bad index returns
/// `false` and a non-finite rate stretches to `1.0×`.
pub fn rate_stretch_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    new_rate: f64,
) -> bool {
    let Some(clip_index) = selected else {
        return false;
    };
    rate_stretch_clip(clips, clip_index, new_rate)
}

/// `value` if finite and `> 0`, else `0.0`. Mirrors the private
/// helper of the same name in `timeline.rs` (that one is not
/// `pub`, so it is restated here rather than imported).
fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Clamp an `f64` time into `f32` seconds: non-finite or
/// non-positive becomes `0.0`, anything above `f32::MAX` is
/// capped there (never infinite), the rest casts down.
fn clamp_non_negative_to_f32(value: f64) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        0.0
    } else if value > f32::MAX as f64 {
        f32::MAX
    } else {
        value as f32
    }
}

// ---------------------------------------------------------------------------
// T670: roll / slip / slide edit-point ops (pure, on `&mut [TimelineClip]`)
// ---------------------------------------------------------------------------
//
// Web planner semantics these mirror (all verified against source):
//
// - **Roll** — `prepareTrimToolEdit` in
//   `packages/core/src/editing/timeline-trim-tools.ts`: the cut between
//   two adjacent same-track clips moves by `delta` (`:252-258` requires
//   a neighbour on the relevant side, `:283-287` applies `moveEdge` to
//   both sides, so the left clip's right edge and the right clip's left
//   edge move together and everything outside the pair stays put).
// - **Slide** — same file, `:259-264` (needs a neighbour on *both*
//   sides) and `:288-291` (previous clip's right edge `+= delta`,
//   following clip's left edge `+= delta`, subject `startTime += delta`
//   with its duration/source window unchanged; outer ends fixed).
// - **Slip** — `prepareBaseToolEdit` in
//   `packages/core/src/editing/timeline-tool-edit.ts`: `:405-415` bounds
//   the delta by `[-(inPoint - trimFloor) / rate,
//   (limit - outPoint) / rate]` and rejects image/motion clips,
//   `:454-456`/`:497-505` shift `inPoint` and `outPoint` by
//   `delta * speed` while `startTime`/`duration` do not move.
//
// Native delegation: the geometry already exists as pub helpers in
// `timeline.rs` and is *called*, not reimplemented —
// [`roll_clip`] -> `crate::timeline::roll_edit`,
// [`slide_clip`] -> `crate::timeline::slide_clip`, and [`slip_clip`]
// -> `crate::timeline::slip_clip` (which returns a
// `crate::timeline::SlipState` offset; note the offset is stored in the
// caller's `SlipState`, see below). This module adds the bool-returning
// / `*_selected` surface matching the T649 ops above.
//
// Deliberate departures from those helpers, for consistency with
// `nudge_clip`: a non-finite `delta_sec` argument returns `false` and
// leaves everything untouched (whereas `timeline::roll_edit` /
// `timeline::slide_clip` would apply `0.0` on a valid pair and
// `timeline::slip_clip` would return the current offset unclamped).
// All other clamping (trim-duration floors, adjacency within the
// timeline helpers' tolerance, slip headrooms) is the delegate's.
//
// Unrepresentable on `TimelineClip` (field list in `timeline.rs`): it
// has no source in/out points and no source-offset field, no fps, no
// media kind / source limit / trim floor, and no reversed/generated
// flag, so *frame-snapping, source-handle and rate-aware clamping,
// image/motion rejection, and either-side roll addressing* (the web
// roll accepts `edge: "right"` on the left clip *or* `edge: "left"`
// on the right clip; here, as in `timeline::roll_edit`, roll is
// addressed by the left clip only) cannot be mirrored — they stay the
// caller's concern, exactly as the `timeline.rs` helper docs state.
// Linked clips, captions, transitions and sync-locked/locked tracks
// are likewise not modelled on the view clip and are not moved here.

use crate::timeline::SlipState;

/// Roll the shared edit point after the clip at `left_index` by
/// `delta_sec` (positive moves the cut later): delegates to
/// `crate::timeline::roll_edit`, so the left clip's `duration_sec`
/// grows by the applied delta while the following same-track clip's
/// `start_sec` moves by it and its duration shrinks by it — the pair's
/// outer ends (left start, right end) and total span are preserved
/// (mirrors the web roll in `timeline-trim-tools.ts`, see the T670
/// section docs above).
///
/// Returns `true` when a rollable pair was found and the delegate
/// applied (possibly clamped) delta was stored — including a zero
/// delta and a delta clamped all the way to `0.0`. Returns `false`,
/// leaving the slice untouched, when `delta_sec` is non-finite, when
/// `left_index` is out of range, or when there is no following
/// same-track clip touching the left clip's end within the delegate's
/// adjacency tolerance (lone clip, gap/overlap at the cut, or only a
/// cross-track neighbour). The applied delta is clamped by the
/// delegate so neither clip shrinks below its trim floor
/// (`MIN_CLIP_DURATION_SEC`, or its own duration when already
/// shorter). Only the two clips of the pair change; every other clip
/// (preceding, following-past-the-pair, other tracks) is untouched,
/// and slice order does not matter (the right clip is found
/// temporally by the delegate). `selected` addressing by the *right*
/// clip is not offered (see the section docs).
pub fn roll_clip(clips: &mut [TimelineClip], left_index: usize, delta_sec: f32) -> bool {
    if !delta_sec.is_finite() {
        return false;
    }
    crate::timeline::roll_edit(clips, left_index, delta_sec).is_some()
}

/// [`roll_clip`] on the selected clip: `selected` is the index of the
/// *left* clip of the pair (see [`roll_clip`]), as a plain
/// `Option<usize>` like [`nudge_selected`]. `None` is a no-op
/// returning `false`; `Some(index)` delegates to [`roll_clip`]
/// unchanged, so a bad index, missing pair or non-finite delta also
/// returns `false`.
pub fn roll_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    delta_sec: f32,
) -> bool {
    let Some(left_index) = selected else {
        return false;
    };
    roll_clip(clips, left_index, delta_sec)
}

/// Slip the clip at `clip_index` by `delta_sec`: the source window
/// moves by that many seconds while the clip's timeline position and
/// duration do not — mirrored from the web slip in
/// `timeline-tool-edit.ts` (see the T670 section docs).
///
/// A [`TimelineClip`] has **no source in/out points and no
/// source-offset field**, so there is no field on the clip to write:
/// this op therefore never mutates any clip in `clips` (its
/// `&mut [TimelineClip]` signature matches the other T670 ops and
/// exists to validate `clip_index`). Instead it delegates the offset
/// computation to `crate::timeline::slip_clip` and stores the new
/// offset into the caller-owned `slip` (`*slip` is replaced by the
/// delegated [`SlipState`]); the caller applies that offset to its
/// project clip's base source points (`inPoint + offset`,
/// `outPoint + offset`) at its own boundary, as documented on
/// `crate::timeline::SlipState`. `headroom_before_sec` /
/// `headroom_after_sec` are the room the base source window has to
/// move in each direction (pass `f32::INFINITY` for an unbounded
/// side); the delegate assumes speed `1`, so rate-divide headrooms
/// (and the delta) by the clip's playback rate first when mirroring
/// the web planner. Frame-snapping and image/motion rejection are
/// not representable (see the section docs).
///
/// Returns `true` when the clip exists and the new offset was stored;
/// `false` — leaving both the slice *and* `*slip` untouched — when
/// `clip_index` is out of range or `delta_sec` is non-finite. A zero
/// delta still returns `true` and still re-clamps the stored offset
/// into the headrooms (delegate behaviour, unlike [`nudge_clip`]'s
/// verbatim no-op): a `slip` lying outside
/// `[-headroom_before_sec, headroom_after_sec]` is pulled inside.
pub fn slip_clip(
    clips: &mut [TimelineClip],
    clip_index: usize,
    slip: &mut SlipState,
    delta_sec: f32,
    headroom_before_sec: f32,
    headroom_after_sec: f32,
) -> bool {
    if !delta_sec.is_finite() || clips.get(clip_index).is_none() {
        return false;
    }
    *slip = crate::timeline::slip_clip(*slip, delta_sec, headroom_before_sec, headroom_after_sec);
    true
}

/// [`slip_clip`] on the selected clip: `selected` is a plain
/// `Option<usize>` like [`nudge_selected`]. `None` is a no-op
/// returning `false` (`*slip` untouched); `Some(index)` delegates to
/// [`slip_clip`] unchanged, so a bad index or non-finite delta also
/// returns `false`.
pub fn slip_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    slip: &mut SlipState,
    delta_sec: f32,
    headroom_before_sec: f32,
    headroom_after_sec: f32,
) -> bool {
    let Some(clip_index) = selected else {
        return false;
    };
    slip_clip(
        clips,
        clip_index,
        slip,
        delta_sec,
        headroom_before_sec,
        headroom_after_sec,
    )
}

/// Convenience bounded form of [`slip_clip`]: slip the clip at
/// `clip_index` by `delta_sec` *timeline* seconds (positive moves
/// the source window later), deriving the headrooms from the clip
/// and `source_duration_sec` instead of taking them as arguments.
/// The clip slice is only read (and never mutated, as with
/// [`slip_clip`]); only `*slip` is replaced.
///
/// Derivation. A [`TimelineClip`] has **no source in/out points and
/// no source-offset field** (its fields are track/start/duration/
/// label/colour/peaks/thumb/keyframes/group/speed rate), and
/// [`SlipState`] carries only its offset from the base window, so
/// the one source position available here is that offset. This op
/// therefore interprets it as the current in-point against a base
/// window anchored at the source head: base in-point `0.0`, trim
/// floor `0.0`, source limit `source_duration_sec`, base out-point
/// equal to the clip's source span (`sanitize_non_negative(
/// duration_sec) * rate`, with the rate read via
/// [`crate::timeline::sanitize_speed_rate`]). The web slip bounds
/// `[-(inPoint - trimFloor) / rate, (limit - outPoint) / rate]` on
/// the timeline delta are then exactly the requirement that the
/// slipped window stays inside the source, and — because the
/// delegate adds the (rate-converted) delta to the current offset
/// before clamping it — the current offset cancels out of the
/// resulting headrooms, leaving absolute offset headrooms
/// `headroom_before_sec = 0.0` (the base in-point cannot decrease)
/// and `headroom_after_sec = source_duration_sec - source_span`
/// (capped at `f32::MAX`). The stored offset stays in *source*
/// seconds (the timeline delta is multiplied by the rate before
/// delegating, mirroring the web `delta * speed` shift), so
/// [`SlipState::source_in_sec`] / `source_out_sec` remain coherent
/// at any rate. A caller whose base in-point is not `0.0` cannot
/// use this anchoring and should pass explicit headrooms to
/// [`slip_clip`] instead (see the T670 section docs).
///
/// Delegation: [`slip_clip`] requires `&mut [TimelineClip]` (it
/// never mutates any clip) while this variant takes `&`, so this
/// applies the same finite-delta/index validation and delegates
/// the offset computation to `crate::timeline::slip_clip` — the
/// delegate [`slip_clip`] itself forwards to — with the computed
/// headrooms.
///
/// Returns `true` when the clip exists and the new offset was
/// stored — including a zero delta and a delta clamped all the way
/// to a bound (either re-clamps a stored offset lying outside the
/// source range, delegate behaviour). Returns `false`, leaving
/// `*slip` untouched, when `clip_index` is out of range,
/// `delta_sec` is non-finite, `source_duration_sec` is invalid
/// (non-finite or `<= 0.0`), or the clip's source span exceeds
/// `source_duration_sec` (the window cannot fit the source at
/// all). Frame-snapping and image/motion rejection are not
/// representable (see the T670 section docs).
pub fn slip_clip_bounded(
    clips: &[TimelineClip],
    clip_index: usize,
    slip: &mut SlipState,
    delta_sec: f32,
    source_duration_sec: f64,
) -> bool {
    if !delta_sec.is_finite()
        || !source_duration_sec.is_finite()
        || source_duration_sec <= 0.0
    {
        return false;
    }
    let Some(clip) = clips.get(clip_index) else {
        return false;
    };
    let rate = crate::timeline::sanitize_speed_rate(clip.speed_rate) as f64;
    let source_span_sec = sanitize_non_negative(clip.duration_sec) as f64 * rate;
    if source_span_sec > source_duration_sec {
        return false;
    }
    // Absolute offset headrooms under the base-at-source-head
    // anchoring documented above: the in-point may not decrease
    // below 0, and the out-point may not pass the source limit.
    let headroom_before_sec = 0.0f32;
    let headroom_after_sec = clamp_non_negative_to_f32(source_duration_sec - source_span_sec);
    // Timeline delta -> source delta (`delta * speed`, as the web
    // planner shifts), capped in magnitude so the cast to the
    // delegate's `f32` delta cannot overflow to infinity (which
    // the delegate would treat as "unchanged, unclamped").
    let source_delta_sec = delta_sec as f64 * rate;
    let source_delta_sec = if source_delta_sec > f32::MAX as f64 {
        f32::MAX
    } else if source_delta_sec < -(f32::MAX as f64) {
        -f32::MAX
    } else {
        source_delta_sec as f32
    };
    *slip = crate::timeline::slip_clip(
        *slip,
        source_delta_sec,
        headroom_before_sec,
        headroom_after_sec,
    );
    true
}

/// Slide the clip at `clip_index` by `delta_sec` (positive moves it
/// later), web-style: delegates to `crate::timeline::slide_clip`, so
/// the subject's `start_sec` moves by the applied delta with its
/// duration unchanged, the previous same-track clip grows/shrinks at
/// its right edge by the same delta, and the following same-track
/// clip starts later/earlier by it while its duration shrinks/grows
/// by it — the outer ends of the three clips do not move (mirrors
/// `prepareTrimToolEdit` mode `"slide"` in
/// `timeline-trim-tools.ts`; see the T670 section docs).
///
/// Returns `true` when both neighbours were found adjacent and the
/// delegate applied (possibly clamped) delta was stored — including
/// a zero delta and a delta clamped to `0.0`. Returns `false`,
/// leaving the slice untouched, when `delta_sec` is non-finite, when
/// `clip_index` is out of range, or when there is no adjacent
/// same-track clip on *either* side within the delegate's tolerance
/// (first/last clip on the track, a gap on either side, or a
/// cross-track neighbour). Clamping is by the neighbours' trim
/// floors only (delegate); the subject's own duration never
/// constrains the slide. Clips beyond the two neighbours and all
/// other-track clips are untouched, and slice order does not matter.
///
/// Naming note: this is the web/`timeline.rs` slide. The T670 brief
/// also described a "move the clip and shift following clips,
/// durations preserved" operation under the name slide; that is a
/// different edit (a ripple-style group move, not the planners'
/// slide) and lives here as [`slide_with_followers`] under a distinct
/// name so the two semantics are never confused.
pub fn slide_clip(clips: &mut [TimelineClip], clip_index: usize, delta_sec: f32) -> bool {
    if !delta_sec.is_finite() {
        return false;
    }
    crate::timeline::slide_clip(clips, clip_index, delta_sec).is_some()
}

/// [`slide_clip`] on the selected clip: `selected` is the index of
/// the sliding subject clip, as a plain `Option<usize>` like
/// [`nudge_selected`]. `None` is a no-op returning `false`;
/// `Some(index)` delegates to [`slide_clip`] unchanged, so a bad
/// index, a missing neighbour or a non-finite delta also returns
/// `false`.
pub fn slide_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    delta_sec: f32,
) -> bool {
    let Some(clip_index) = selected else {
        return false;
    };
    slide_clip(clips, clip_index, delta_sec)
}

/// Move the clip at `clip_index` by `delta_sec` *and* shift every
/// following same-track clip by the same applied delta, preserving
/// every duration and every relative gap: the behaviour the T670
/// brief described under the name "slide". This is **not** the web
/// planners' slide — that resizes both neighbours and keeps the
/// outer ends fixed, and is [`slide_clip`] above — so it is named
/// [`slide_with_followers`] here to keep the two edits distinct.
/// In editor terms this op is a ripple-style group move anchored on
/// the addressed clip.
///
/// "Following" is temporal, not slice order: a same-track clip whose
/// sanitized start is at or after the subject's sanitized end
/// (gaps included). Preceding same-track clips (including any
/// overlapping the subject) and all other-track clips are untouched.
/// Only `start_sec` fields change; durations are never rewritten
/// (preserved verbatim, even if unsanitised).
///
/// The applied delta is `delta_sec` clamped so the subject's new
/// start is `>= 0.0`; followers shift by the *applied* delta, not
/// the requested one, so gaps are preserved under clamping too and
/// no start goes negative (a follower starts at or after the
/// subject's end, which is at or after `|applied|` when sliding
/// left). Returns `true` when the op was applied — including when
/// the applied delta clamped to `0.0` (subject already at `0.0`,
/// sliding left) or the delta is zero, both defined as verbatim
/// no-ops like [`nudge_clip`] (no stored field is rewritten, even an
/// unsanitised one). Returns `false`, leaving the slice untouched,
/// when `delta_sec` is non-finite or `clip_index` is out of range.
/// Stored starts are sanitized (non-finite/negative counts as
/// `0.0`) for the computation, sums are done in `f64` and capped at
/// `f32::MAX` via the module helper. No snapping, adjacency
/// requirement, or collision handling: the subject may land on a
/// preceding clip (the caller owns that policy, as with
/// [`nudge_clip`]).
pub fn slide_with_followers(
    clips: &mut [TimelineClip],
    clip_index: usize,
    delta_sec: f32,
) -> bool {
    if !delta_sec.is_finite() {
        return false;
    }
    let Some(subject) = clips.get(clip_index) else {
        return false;
    };
    let track = subject.track;
    let subject_start_sec = sanitize_non_negative(subject.start_sec) as f64;
    let subject_end_sec =
        subject_start_sec + sanitize_non_negative(subject.duration_sec) as f64;
    let applied_delta_sec = (delta_sec as f64).max(-subject_start_sec);
    if applied_delta_sec == 0.0 {
        return true;
    }
    for (index, clip) in clips.iter_mut().enumerate() {
        if clip.track != track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec) as f64;
        let is_subject = index == clip_index;
        let is_following = !is_subject && start_sec >= subject_end_sec;
        if is_subject || is_following {
            clip.start_sec = clamp_non_negative_to_f32(start_sec + applied_delta_sec);
        }
    }
    true
}

/// [`slide_with_followers`] on the selected clip: `selected` is the
/// index of the anchored clip, as a plain `Option<usize>` like
/// [`nudge_selected`]. `None` is a no-op returning `false`;
/// `Some(index)` delegates to [`slide_with_followers`] unchanged, so
/// a bad index or non-finite delta also returns `false`.
pub fn slide_with_followers_selected(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    delta_sec: f32,
) -> bool {
    let Some(clip_index) = selected else {
        return false;
    };
    slide_with_followers(clips, clip_index, delta_sec)
}

// ---------------------------------------------------------------------------
// T794: ripple-delete wrappers + collision-clamped move
// ---------------------------------------------------------------------------
//
// Verified pub signatures in `timeline.rs` (read directly, not assumed):
//
// - `pub fn ripple_delete_at(clips: &mut Vec<TimelineClip>, track: usize,
//   idx: usize) -> bool` — removes `clips[idx]` when its track matches,
//   shifts following same-track clips left by its duration.
// - `pub fn ripple_delete_selected(state: &mut TimelineState,
//   clips: &mut Vec<TimelineClip>) -> bool` — delegates to
//   `ripple_delete_at`, clears `state.selected`, adjusts an active drag.
//
// Because the selected delegate needs `&mut TimelineState`, the primary
// wrapper [`ripple_delete_selected_ops`] takes that state (matching the
// delegate exactly) rather than a bare `Option<usize>`: only the state
// form can clear the caller's selection/drag. A bare-`Option` convenience
// form is also provided as [`ripple_delete_selected_opt_ops`] for callers
// holding only an index (it cannot touch any `TimelineState`, so the
// caller owns clearing/repairing its own selection).

use crate::timeline::TimelineState;

/// Ripple-delete the clip at slice index `index`: delegates to
/// `crate::timeline::ripple_delete_at` (verified signature:
/// `(clips: &mut Vec<TimelineClip>, track: usize, idx: usize) -> bool`),
/// deriving `track` from the addressed clip itself — so, unlike the
/// delegate's raw form, a track mismatch is impossible here.
///
/// The addressed clip is removed and every following same-track clip
/// (temporal, not slice order: starting at or after the removed clip's
/// end) shifts left by exactly the removed duration, clamped to
/// `>= 0.0` by the delegate; preceding clips and other-track clips are
/// untouched. Returns `true` when a clip was removed, `false` — leaving
/// `clips` untouched — when `index` is out of range (including an empty
/// vec). No selection/drag state is involved; see
/// [`ripple_delete_selected_ops`] for the state-aware form.
pub fn ripple_delete_at_index_ops(clips: &mut Vec<TimelineClip>, index: usize) -> bool {
    let Some(clip) = clips.get(index) else {
        return false;
    };
    let track = clip.track;
    crate::timeline::ripple_delete_at(clips, track, index)
}

/// Ripple-delete the selected clip, state-aware: delegates directly to
/// `crate::timeline::ripple_delete_selected` (verified signature:
/// `(state: &mut TimelineState, clips: &mut Vec<TimelineClip>) -> bool`),
/// so removal, follower shifting by the removed duration, clearing
/// `state.selected`, stale-selection clearing and active-drag
/// adjustment are exactly the delegate's (see that function).
///
/// This wrapper deliberately takes the `&mut TimelineState` rather
/// than the `Option<usize>` used by the other `*_selected` ops in this
/// module, because the delegate needs the state to clear the selection
/// (and repair a drag) after removal; a bare index cannot. Returns
/// `true` when a clip was removed; `false` with no selection, or with
/// a stale selection (which the delegate clears), removing nothing.
pub fn ripple_delete_selected_ops(
    state: &mut TimelineState,
    clips: &mut Vec<TimelineClip>,
) -> bool {
    crate::timeline::ripple_delete_selected(state, clips)
}

/// [`ripple_delete_at_index_ops`] on a bare selection index, for
/// callers holding only an `Option<usize>` (e.g. a copied-out
/// `state.selected`) rather than the `TimelineState` itself: `None`
/// is a no-op returning `false`; `Some(index)` delegates to
/// [`ripple_delete_at_index_ops`] unchanged, so a bad index also
/// returns `false` with `clips` untouched.
///
/// Unlike [`ripple_delete_selected_ops`] this cannot clear the
/// caller's selection or repair an active drag (no state is passed),
/// so the caller must update its own `TimelineState` after a `true`
/// result. Prefer [`ripple_delete_selected_ops`] when the state is
/// available.
pub fn ripple_delete_selected_opt_ops(
    clips: &mut Vec<TimelineClip>,
    selected: Option<usize>,
) -> bool {
    let Some(index) = selected else {
        return false;
    };
    ripple_delete_at_index_ops(clips, index)
}

/// Resolve a collision-clamped target start for the clip at `index`,
/// **purely** (no clip is mutated): the earliest/latest start the clip
/// can occupy on its own track without overlapping its temporal
/// neighbours, with `target_start` clamped into that interval.
///
/// Neighbours are defined by sorting the same-track clips by
/// sanitized start (ties broken by sanitized end, then slice index):
/// clips sorting before the subject form its *prefix*, clips sorting
/// after it its *suffix*, regardless of slice order. Other-track
/// clips never constrain the move. Stored starts/durations are
/// sanitized as in [`nudge_clip`] (non-finite/negative counts as
/// `0.0`) and all math is done in `f64`. The subject's own duration
/// is its sanitized `duration_sec`.
///
/// Clamp interval `[lower, upper]` for the resolved start:
///
/// - `lower` is the maximum end over the whole prefix (`0.0` for an
///   empty prefix — the timeline start), guaranteeing no
///   earlier-starting clip overlaps the resolved position. The
///   immediate prev clip's end is the usual maximum, but on an
///   already-overlapping timeline (reachable via the permissive
///   same-track drag/nudge paths) an earlier long clip may extend
///   past it, and the resolved start must clear that clip too.
/// - `upper` is `next.start - duration`, where *next* is the first
///   clip of the suffix — its start is the suffix minimum by the
///   sort, so this guarantees `start + duration <= next.start` and
///   hence no later-starting clip overlaps either; with no next
///   there is no upper bound (`+inf`).
///
/// A finite target is clamped into `[lower, upper]` (so in a middle
/// gap a too-far target lands on the nearest gap edge). If the
/// interval is **empty** (`upper < lower`, i.e. the gap between the
/// neighbours — or timeline start to next — is smaller than the
/// subject's duration) there is no overlap-free position, and the
/// subject's **original** (sanitized) start is returned unchanged,
/// whatever the target. A single-point interval
/// (`upper == lower`, duration exactly fills the gap) is not empty:
/// every target resolves to that point.
///
/// Sanitizing / failure cases, mirroring [`nudge_clip`]: a non-finite
/// `target_start` resolves to the original (sanitized) start; a
/// negative finite target is clamped up to `lower` (`>= 0.0`). A bad
/// `index` has no original to fall back on and resolves to `0.0`
/// (documented sentinel; [`apply_move_clamped`] reports it as `false`
/// instead of writing that sentinel). Results are capped at
/// `f32::MAX` via the module helper rather than overflowing.
pub fn move_clip_clamped(clips: &[TimelineClip], index: usize, target_start: f32) -> f32 {
    let Some(subject) = clips.get(index) else {
        return 0.0;
    };
    let original_start_sec = sanitize_non_negative(subject.start_sec) as f64;
    if !target_start.is_finite() {
        return clamp_non_negative_to_f32(original_start_sec);
    }
    let track = subject.track;
    let duration_sec = sanitize_non_negative(subject.duration_sec) as f64;

    let mut ordered: Vec<(f64, f64, usize)> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.track == track)
        .map(|(i, clip)| {
            let start_sec = sanitize_non_negative(clip.start_sec) as f64;
            let end_sec = start_sec + sanitize_non_negative(clip.duration_sec) as f64;
            (start_sec, end_sec, i)
        })
        .collect();
    ordered.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(core::cmp::Ordering::Equal))
            .then_with(|| a.2.cmp(&b.2))
    });
    // The subject is same-track with itself, so it is always present.
    let Some(position) = ordered.iter().position(|entry| entry.2 == index) else {
        return clamp_non_negative_to_f32(original_start_sec);
    };
    // Prefix max end, not just the immediate prev clip's end: sorted
    // by start, an earlier clip may extend past prev.end on an
    // already-overlapping timeline, and the resolved start must
    // clear it too (a zero-length prefix folds to the timeline start).
    let lower = ordered[..position]
        .iter()
        .map(|entry| entry.1)
        .fold(0.0_f64, |acc, end_sec| acc.max(end_sec));
    let upper = match ordered.get(position + 1) {
        Some(next) => next.0 - duration_sec,
        None => f64::INFINITY,
    };
    if upper < lower {
        return clamp_non_negative_to_f32(original_start_sec);
    }
    clamp_non_negative_to_f32((target_start as f64).clamp(lower, upper))
}

/// [`move_clip_clamped`]'s mutating counterpart: resolve the clamped
/// start for the clip at `index` and store it as that clip's
/// `start_sec`. Only the addressed clip changes (its duration, track
/// and every other field, plus all other clips, are untouched); the
/// slice parameter is `&mut [TimelineClip]` like the other ops in
/// this module, so a `&mut Vec<TimelineClip>` derefs to it.
///
/// Returns `true` when the move was applied to an existing clip with
/// a finite target — including when the resolved start equals the
/// original (target already there, clamped onto the current
/// position, or the empty-interval case where [`move_clip_clamped`]
/// falls back to the original start and the stored start is rewritten
/// with its sanitized value). Returns `false`, leaving the slice
/// untouched, when `index` is out of range or `target_start` is
/// non-finite (`NaN`/±∞), mirroring [`nudge_clip`]'s rejection of a
/// non-finite argument.
pub fn apply_move_clamped(clips: &mut [TimelineClip], index: usize, target_start: f32) -> bool {
    if !target_start.is_finite() || clips.get(index).is_none() {
        return false;
    }
    let resolved = move_clip_clamped(clips, index, target_start);
    clips[index].start_sec = resolved;
    true
}

// ---------------------------------------------------------------------------
// T880: linked-group move (`move_group_by` / `group_ids` /
// `move_selected_group`)
// ---------------------------------------------------------------------------
//
// Verified field (read directly in `timeline.rs`, not assumed):
// `TimelineClip.group_id: Option<String>` — `None` (the
// `TimelineClip::new` default, also what `with_group_id("")` stores)
// means ungrouped, and an empty `Some("")` is only reachable by direct
// assignment and likewise means ungrouped (the same reading as
// `timeline::linked_indices`: `group_id.as_deref().filter(|id|
// !id.is_empty())`). Clips sharing a non-empty id form a linked group
// across tracks (the usual audio/video pair), so moves here ignore
// track entirely and only ever rewrite `start_sec`.
//
// Rigid vs per-clip clamping — the choice made here: the applied
// delta is computed **once for the whole group**, clamped by the
// group's minimum sanitized start (`applied = max(delta,
// -min_start_of_group)`), exactly as [`slide_with_followers`] clamps
// once by its subject. The rejected alternative — clamping each clip
// individually so its own start stays `>= 0.0`, as [`nudge_clip`]
// does for a single clip — would distort the group at the timeline
// start: a clip already at `0.0` would stay put while its partners
// moved left, shrinking the gaps between them. Rigid clamping
// preserves every relative offset (no distortion): a group whose
// earliest member is at `0.0` asked to move left simply does not
// move at all, and a group whose earliest member is at `1.0` asked
// to move left by `5.0` moves left by `1.0` as a unit.

/// Move every clip whose [`TimelineClip::group_id`] equals
/// `group_id` (a non-empty linked-group id) by `delta_sec` seconds
/// (negative moves left): each member's `start_sec` becomes
/// `start_sec + applied`, where `applied` is `delta_sec` clamped
/// **once for the whole group** by the group's minimum sanitized
/// start — `applied = max(delta_sec, -min_start_of_group)` — so the
/// group moves rigidly and no member's start goes below `0.0` (see
/// the T880 section docs for why this is deliberately *not* the
/// per-clip clamp [`nudge_clip`] applies to a single clip: that
/// would distort the group at the timeline start).
///
/// Returns the moved count: the number of clips in the group the op
/// was applied to. Mirroring [`nudge_clip`]'s `true` for a zero
/// delta and [`slide_with_followers`]' `true` for a delta clamped
/// to `0.0`, a zero `delta_sec` — or a leftward delta clamped all
/// the way to an applied `0.0` because the group's earliest member
/// is already at `0.0` — still returns the full group size even
/// though no start changes in that case (in fact nothing is
/// rewritten, so an unsanitised stored start survives verbatim).
/// Returns `0`, leaving the slice untouched, when `group_id` is
/// empty (empty-id clips are ungrouped, never a group — see
/// [`group_ids`]), when no clip carries that id, or when
/// `delta_sec` is non-finite (`NaN`/±∞), mirroring [`nudge_clip`]'s
/// rejection of a non-finite argument.
///
/// Sanitizing and arithmetic mirror [`nudge_clip`]: stored starts
/// are sanitized first (non-finite/negative counts as `0.0`, which
/// also makes such a member the group's minimum at `0.0`), sums are
/// computed in `f64` and capped at `f32::MAX` via the module helper.
/// Only `start_sec` of group members changes: durations, tracks,
/// rates, group ids and every non-member clip (other groups and
/// ungrouped clips, on any track) are untouched. No ripple,
/// snapping, collision handling or upper bound — members may land
/// on other clips (the caller owns that policy, as with
/// [`nudge_clip`]).
pub fn move_group_by(clips: &mut [TimelineClip], group_id: &str, delta_sec: f32) -> usize {
    if group_id.is_empty() || !delta_sec.is_finite() {
        return 0;
    }
    let mut min_start_sec = f64::INFINITY;
    let mut moved_count: usize = 0;
    for clip in clips.iter() {
        if clip.group_id.as_deref() == Some(group_id) {
            moved_count += 1;
            let start_sec = sanitize_non_negative(clip.start_sec) as f64;
            if start_sec < min_start_sec {
                min_start_sec = start_sec;
            }
        }
    }
    if moved_count == 0 {
        return 0;
    }
    // One applied delta for the whole group, clamped by the
    // earliest member so the group moves rigidly (see the docs).
    let applied_delta_sec = (delta_sec as f64).max(-min_start_sec);
    if applied_delta_sec == 0.0 {
        return moved_count;
    }
    for clip in clips.iter_mut() {
        if clip.group_id.as_deref() == Some(group_id) {
            let start_sec = sanitize_non_negative(clip.start_sec) as f64;
            clip.start_sec = clamp_non_negative_to_f32(start_sec + applied_delta_sec);
        }
    }
    moved_count
}

/// The sorted, de-duplicated non-empty group ids present in
/// `clips`: every distinct `Some(non-empty)`
/// [`TimelineClip::group_id`] carried by at least one clip, in
/// ascending `String` order. A singleton id (one clip) is included —
/// it is still a group id present in the timeline; use
/// [`move_group_by`] or `crate::timeline::linked_indices` to find
/// its members.
///
/// Ungrouped clips contribute nothing: neither `group_id: None` nor
/// an empty `Some("")` (only reachable by direct assignment) is
/// listed, so two ungrouped clips never appear as a shared `""`
/// group. Pure: `clips` is only read. An empty slice, or a slice
/// with no grouped clip, yields an empty vec.
pub fn group_ids(clips: &[TimelineClip]) -> Vec<String> {
    let mut ids: Vec<String> = clips
        .iter()
        .filter_map(|clip| clip.group_id.as_deref().filter(|id| !id.is_empty()))
        .map(|id| id.to_owned())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// [`move_group_by`] for the group of the selected clip: `selected`
/// is the positional selection used by `timeline.rs` (an index into
/// `clips`), taken as a plain `Option<usize>` like
/// [`nudge_selected`]. The selected clip's non-empty
/// [`TimelineClip::group_id`] is found and the whole group moves
/// rigidly via [`move_group_by`], clamped once by the group's
/// minimum start (see there), returning the group size.
///
/// An **ungrouped** selected clip (`group_id: None`, or an empty id
/// set by direct assignment) has no group to expand, so it moves
/// **single**, exactly like [`nudge_clip`] on that index, and the
/// count is `1` — ungrouped clips never link to each other, so no
/// other clip moves, however many other ungrouped clips exist.
/// Symmetrically, `None` (no selection) or a stale/out-of-range
/// `selected` addresses no clip at all and is a no-op returning
/// `0`; a non-finite `delta_sec` also returns `0` untouched (via
/// either delegate). See [`move_group_by`] for the zero-delta /
/// clamped-to-zero counting rule, which the single-clip path
/// inherits from [`nudge_clip`]'s applied-`true`.
pub fn move_selected_group(
    clips: &mut [TimelineClip],
    selected: Option<usize>,
    delta_sec: f32,
) -> usize {
    let Some(clip_index) = selected else {
        return 0;
    };
    let Some(selected_clip) = clips.get(clip_index) else {
        return 0;
    };
    // Clone the id so the immutable borrow of `clips` ends before
    // the `&mut` delegation below.
    let group_id = selected_clip
        .group_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| id.to_owned());
    match group_id {
        Some(group_id) => move_group_by(clips, &group_id, delta_sec),
        None => {
            if nudge_clip(clips, clip_index, delta_sec) {
                1
            } else {
                0
            }
        }
    }
}

/// Slice indices, in slice order, of every clip in the linked group
/// `group_id`: the exact membership test [`move_group_by`] uses
/// (`clip.group_id.as_deref() == Some(group_id)`), so the indices
/// returned here are precisely the clips [`move_group_by`] would move
/// (and [`move_selected_group`] moves via it). Tracks are ignored —
/// a group spans tracks (see the T880 section docs).
///
/// An empty `group_id` yields an empty vec: empty-id clips are
/// ungrouped, never a group (see [`move_group_by`] / [`group_ids`]),
/// so `Some("")` clips are not matched either. An unknown id, or an
/// empty `clips` slice, likewise yields an empty vec. Pure: `clips`
/// is only read.
pub fn group_clip_indices(clips: &[TimelineClip], group_id: &str) -> Vec<usize> {
    if group_id.is_empty() {
        return Vec::new();
    }
    clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.group_id.as_deref() == Some(group_id))
        .map(|(index, _)| index)
        .collect()
}

/// Overall `[start, end)` bounds, in `f64` seconds, of the linked
/// group `group_id`: the minimum member start and the maximum member
/// end, each member's span taken from [`edit_clip_span_sec`] (stored
/// starts/durations sanitized, non-finite/negative counting as
/// `0.0`, so a degenerate member contributes a zero-length span at
/// its sanitized start rather than poisoning the bounds).
///
/// Returns `None` when `group_id` is empty (empty-id clips are
/// ungrouped, never a group — see [`group_clip_indices`]) or when no
/// clip carries that id. Pure: `clips` is only read.
pub fn group_bounds_sec(clips: &[TimelineClip], group_id: &str) -> Option<(f64, f64)> {
    let mut bounds: Option<(f64, f64)> = None;
    for index in group_clip_indices(clips, group_id) {
        let (start_sec, end_sec) = edit_clip_span_sec(&clips[index]);
        bounds = Some(match bounds {
            None => (start_sec, end_sec),
            Some((min_start_sec, max_end_sec)) => {
                (min_start_sec.min(start_sec), max_end_sec.max(end_sec))
            }
        });
    }
    bounds
}

/// The distinct track indices occupied by members of the linked
/// group `group_id` (see [`group_clip_indices`] for membership),
/// sorted ascending with duplicates removed.
///
/// An empty `group_id` yields an empty vec (empty-id clips are
/// ungrouped, never a group), as does an unknown id or an empty
/// `clips` slice. Pure: `clips` is only read.
pub fn group_tracks(clips: &[TimelineClip], group_id: &str) -> Vec<usize> {
    let mut tracks: Vec<usize> = group_clip_indices(clips, group_id)
        .iter()
        .map(|&index| clips[index].track)
        .collect();
    tracks.sort_unstable();
    tracks.dedup();
    tracks
}

// ---------------------------------------------------------------------------
// T1657 (MIGRATION 3.4.15 partial): undo/redo history panel rendering
// ---------------------------------------------------------------------------
//
// Web reference (`HistoryPanel.tsx`, read-only): the panel lists the
// project's actions oldest-to-newest with the current action
// highlighted (its rows are *not* clickable there — only the header
// undo/redo buttons act — and there are no timestamps on the native
// side to show). This native panel follows that list+highlight shape
// but, per the T1657 brief, rows are clickable to jump: clicking a
// row reports its `HistoryEntry::index` through `on_jump`, which the
// caller feeds to `CommandStack::jump_to_history_index`. Mounting the
// panel (and the versions side of 3.4.15) is a follow-up wave; this
// fn only renders rows into a caller-provided `Ui` (no heading/window
// chrome — the caller owns that, as with the other `render_*_panel`
// helpers' call sites embedding them in panels/windows).
//
// Note: this module previously held only pure clip ops (no egui
// rendering), so the row style follows the crate's other panels
// (`speed::render_speed_panel`, `effects::render_effects_panel`):
// `selectable_label` rows, deferred/out-param reporting instead of
// acting inline.

use crate::undo::HistoryEntry;

/// Whether the entry at slice `position` in `entries` is in the
/// redoable future relative to the current entry: strictly after the
/// (first) `is_current` entry, or every entry when none is current —
/// which, for entries from `CommandStack::history_entries`, means the
/// cursor sits before the first entry (`undo_len == 0`). Pure helper
/// behind [`render_history_panel`]'s dimming, unit-tested directly.
fn history_entry_is_redo(entries: &[HistoryEntry], position: usize) -> bool {
    match entries.iter().position(|entry| entry.is_current) {
        Some(current) => position > current,
        None => true,
    }
}

/// Render the undo/redo history list into `ui` (T1657): one
/// `selectable_label` row per entry in `entries` order, which the
/// caller obtains from `CommandStack::history_entries` (applied
/// oldest-to-newest, then redoable in re-apply order; at most one
/// `is_current`).
///
/// - Empty `entries`: a single plain `"No undo history"` label (the
///   web panel's empty text is "No actions yet"; this brief's text is
///   used verbatim) and `*on_jump` is left untouched.
/// - Current entry: a selected, **strong** (bold) label, disabled via
///   `add_enabled(false, …)` so it cannot be clicked — clicking it
///   would be a jump no-op anyway (`CommandStack::jump_to_history_index`
///   to the current entry).
/// - Redoable-future entries (after the current one, or all of them
///   when none is current — see `history_entry_is_redo`): **weak**
///   (dimmed) labels, but still clickable.
/// - Every other (applied, non-current) entry: a plain label.
///
/// A click on any non-current row sets `*on_jump = Some(entry.index)`
/// (overwriting any previous value; at most one row can be clicked
/// per frame). This fn never touches the stack or the clips itself —
/// the caller applies the jump, e.g.
/// `if let Some(index) = on_jump { stack.jump_to_history_index(index); }`.
/// Entry `label`s are shown verbatim (no i18n lookup, matching the
/// other native panels).
pub fn render_history_panel(
    ui: &mut egui::Ui,
    entries: &[HistoryEntry],
    on_jump: &mut Option<usize>,
) {
    if entries.is_empty() {
        ui.label("No undo history");
        return;
    }
    for (position, entry) in entries.iter().enumerate() {
        let text = if entry.is_current {
            egui::RichText::new(&entry.label).strong()
        } else if history_entry_is_redo(entries, position) {
            egui::RichText::new(&entry.label).weak()
        } else {
            egui::RichText::new(&entry.label)
        };
        let response = if entry.is_current {
            ui.add_enabled(false, egui::SelectableLabel::new(true, text))
        } else {
            ui.selectable_label(false, text)
        };
        if !entry.is_current && response.clicked() {
            *on_jump = Some(entry.index);
        }
    }
}

// ---------------------------------------------------------------------------
// T1692 (MIGRATION 3.4.14 PARTIAL): insert / overwrite edits
// ---------------------------------------------------------------------------
//
// Web reference (`planInsert` / `planOverwrite` in
// `packages/core/src/editing/premiere-edits.ts`, read directly): insert
// splits the destination tracks at `at` and shifts everything after it
// later by the placed length; overwrite splits at both edges of
// `[at, at + duration)`, removes what lies inside, and places the
// source there. The native adaptation follows the brief's definitions
// on the flat `Vec<TimelineClip>` this module operates on (there is no
// per-track `Vec` type: a clip's `track` field is its track, and a
// `Vec` — not the `&mut [TimelineClip]` of the kernels above — is
// required because an edit may add or remove clips, as with
// `ripple_delete_at_index_ops`):
//
// - The track is `source_clip.track` and its sanitized `duration_sec`
//   is the placed length; the source's own `start_sec` is ignored and
//   replaced by `at_time_sec`. Every other source field (label, colour,
//   peaks, thumb, keyframes, group id, speed rate) is carried verbatim.
// - **Insert, ripple:** same-track clips starting at or after `at`
//   shift later by the source duration (the inverse of
//   `crate::timeline::ripple_delete_at`); a same-track clip strictly
//   straddling `at` is split there (left piece stays, right piece
//   shifts with the followers), as the web split-at-then-shift does.
// - **Insert, non-ripple:** no shifting; the edit is rejected
//   (`false`, vec untouched) when `[at, at + duration)` overlaps a
//   same-track clip by a positive length (touching edges is fine).
// - **Overwrite:** replaces `[at, at + duration)` on the source track:
//   same-track clips fully inside are removed, a clip crossing the
//   left edge keeps its left remnant `[start, at)`, a clip crossing
//   the right edge keeps its right remnant `[at + duration, end)`, and
//   a clip straddling the whole range keeps both remnants; the source
//   is then placed at `at`. Returns the inserted duration in seconds
//   (`0.0` means the edit was rejected, vec untouched).
//
// Linked groups follow the existing structural ops, which are
// track-local: `timeline::delete_selected` / `ripple_delete_at` act on
// the single addressed clip (shifting only same-track followers) and
// `timeline::split_at_playhead` splits only the clip it cuts, never
// its `group_id` partners — in `timeline.rs` linked selection only
// expands the *selection* (drags/trims and the delete/duplicate keys
// still act on the single primary clip), and this module's group-aware
// move is the separate [`move_group_by`]. Insert/overwrite therefore
// touch only `source_clip.track`: a linked partner on another track is
// neither shifted (ripple) nor replaced (overwrite), even when the
// source carries the same group id (the inserted clip keeps that id
// verbatim, like a split/duplicate piece, so a caller wanting the pair
// edited loops one call per track).
//
// Why the geometry is implemented here rather than delegating to
// `timeline::split_at_playhead` / `timeline::trim_left_start_sec` /
// `timeline::trim_right_end_sec`: the split helper cuts the *first*
// clip strictly containing the time on *any* track, and the trim
// helpers are drag clamps (bounded by the inner same-track neighbours
// and the `MIN_CLIP_DURATION_SEC` floor, which wins in a sub-minimum
// neighbour gap) — both wrong for a range replacement on one named
// track. The remnant construction instead mirrors
// `split_at_playhead` piece-for-piece (left piece keeps its label and
// pre-cut keyframes; right piece gets the derived `"(2)"` label, the
// original peaks/thumb/group, and keyframes at/after the cut rebased
// to its own start) applied to every same-track clip the edit
// overlaps. No minimum-duration floor is applied to remnants (as in
// `split_at_playhead`, unlike the drag trims): a remnant is kept iff
// its length is positive. Captions, markers, transitions and
// sync-locked tracks are not modelled on `TimelineClip` and are not
// touched, matching the other ops here.
//
// Sanitizing mirrors the ops above: a non-finite `at_time_sec`, or a
// source duration that sanitizes to `0.0` (zero, negative or
// non-finite stored), rejects the edit untouched; a negative finite
// `at_time_sec` clamps to `0.0`; stored starts/durations of existing
// clips are sanitized (non-finite/negative counts as `0.0`) for the
// geometry, unaffected clips are carried verbatim, and all math is
// in `f64` capped at `f32::MAX` on store. Overlap always means a
// positive-length intersection, so touching edges never count and a
// zero-duration clip inside an overwrite range is left in place (but
// shifted by a ripple insert when it starts at/after `at`, as
// `ripple_delete_at` shifts followers located by start alone).
//
// Survivor order: existing clips keep their relative slice order; the
// placed source takes the slice position of the first same-track clip
// the edit affects (between that clip's left and right remnants when
// it is split), or is appended at the end when no same-track clip is
// affected (non-ripple inserts always append). Slice order is not
// temporal order (as throughout this module); all matching above is
// by sanitized start/end, never by index.

/// Sanitized `[start, end)` span of `clip` in `f64` seconds (see the
/// T1692 section docs).
fn edit_clip_span_sec(clip: &TimelineClip) -> (f64, f64) {
    let start_sec = sanitize_non_negative(clip.start_sec) as f64;
    (
        start_sec,
        start_sec + sanitize_non_negative(clip.duration_sec) as f64,
    )
}

/// The source clip being placed, with its start replaced by the edit
/// time and its duration by the already-sanitized placed duration;
/// every other field — including its own clip gain `volume` (T2737) —
/// is carried verbatim (see the section docs). (Remnants of the clips
/// it splits go through [`left_remnant_to`] / [`right_remnant_at`],
/// which copy the *parent* clip's `volume` onto both pieces.)
fn placed_insert_source(
    mut source_clip: TimelineClip,
    at_sec: f64,
    duration_sec: f32,
) -> TimelineClip {
    source_clip.start_sec = clamp_non_negative_to_f32(at_sec);
    source_clip.duration_sec = duration_sec;
    source_clip
}

/// Label for a right-hand remnant piece, mirroring
/// `timeline::split_at_playhead`: `"Intro"` becomes `"Intro (2)"`, an
/// empty label stays empty.
fn right_piece_label(label: &str) -> String {
    if label.is_empty() {
        String::new()
    } else {
        format!("{label} (2)")
    }
}

/// Left remnant of `clip` cut at `end_sec`: keeps the (sanitized)
/// start, label and every other field, with the duration shortened to
/// `end_sec - start` and only the keyframes before that clip-local cut
/// (mirrors the left piece of `timeline::split_at_playhead`).
fn left_remnant_to(clip: &TimelineClip, end_sec: f64) -> TimelineClip {
    let start_sec = sanitize_non_negative(clip.start_sec) as f64;
    let mut piece = clip.clone();
    piece.start_sec = clamp_non_negative_to_f32(start_sec);
    piece.duration_sec = clamp_non_negative_to_f32(end_sec - start_sec);
    // The clip gain is a whole-clip scalar (T2737, mirroring T2708's
    // `timeline.rs` split): both pieces keep the parent's `volume`
    // verbatim — stated explicitly, not left to the clone above.
    piece.volume = clip.volume;
    piece.keyframe_secs = keyframes_before_cut(&clip.keyframe_secs, end_sec - start_sec);
    piece
}

/// Right remnant of `clip` after a cut `cut_local_sec` (clip-local
/// seconds from its sanitized start): the piece placed at
/// `start_sec` with the given duration, the derived `"(2)"` label,
/// and keyframes at/after the cut rebased to the cut (mirrors the
/// right piece of `timeline::split_at_playhead`).
fn right_remnant_at(
    clip: &TimelineClip,
    start_sec: f64,
    duration_sec: f64,
    cut_local_sec: f64,
) -> TimelineClip {
    let mut piece = clip.clone();
    piece.start_sec = clamp_non_negative_to_f32(start_sec);
    piece.duration_sec = clamp_non_negative_to_f32(duration_sec);
    piece.label = right_piece_label(&clip.label);
    // Whole-clip scalar gain (T2737): the right piece keeps the
    // parent's `volume` verbatim, exactly like the left piece — as
    // the web split keeps `clip.volume` on both fragments (see the
    // T2737 notes on `split_clips_at_times`'s tests).
    piece.volume = clip.volume;
    piece.keyframe_secs = keyframes_from_cut(&clip.keyframe_secs, cut_local_sec);
    piece
}

/// Keyframe times (clip-local seconds) strictly before `cut_local_sec`,
/// in stored order; non-finite and negative times are dropped, as in
/// `timeline::split_at_playhead`'s private helper of the same shape.
fn keyframes_before_cut(keyframe_secs: &[f32], cut_local_sec: f64) -> Vec<f32> {
    keyframe_secs
        .iter()
        .copied()
        .filter(|sec| sec.is_finite() && *sec >= 0.0 && (*sec as f64) < cut_local_sec)
        .collect()
}

/// Keyframe times (clip-local seconds) at or after `cut_local_sec`,
/// rebased by subtracting the cut; non-finite and negative times are
/// dropped, as in `timeline::split_at_playhead`'s private helper.
fn keyframes_from_cut(keyframe_secs: &[f32], cut_local_sec: f64) -> Vec<f32> {
    keyframe_secs
        .iter()
        .copied()
        .filter(|sec| sec.is_finite() && *sec >= 0.0 && (*sec as f64) >= cut_local_sec)
        .map(|sec| clamp_non_negative_to_f32(sec as f64 - cut_local_sec))
        .collect()
}

/// Insert `source_clip` on its own track at `at_time_sec` (its stored
/// `start_sec` is ignored; see the T1692 section docs for the full
/// semantics, linked-group limitation and sanitizing).
///
/// With `ripple`, every same-track clip starting at or after
/// `at_time_sec` shifts later by the source's sanitized duration and
/// a same-track clip strictly straddling `at_time_sec` is split there
/// (left piece stays put, right piece shifts with the followers), so
/// nothing on the track overlaps the inserted clip afterwards. Without
/// `ripple` nothing moves and the insert is rejected when
/// `[at_time_sec, at_time_sec + duration)` overlaps a same-track clip
/// by a positive length (touching an edge is not an overlap).
///
/// Returns `true` when the source was placed. Returns `false`, leaving
/// `clips` completely untouched, when `at_time_sec` is non-finite
/// (`NaN`/±∞), when the source duration sanitizes to `0.0` (zero,
/// negative or non-finite stored), or — non-ripple only — on overlap.
pub fn insert_clip_at(
    clips: &mut Vec<TimelineClip>,
    source_clip: TimelineClip,
    at_time_sec: f32,
    ripple: bool,
) -> bool {
    if !at_time_sec.is_finite() {
        return false;
    }
    let duration_sec = sanitize_non_negative(source_clip.duration_sec);
    if duration_sec <= 0.0 {
        return false;
    }
    let at_sec = sanitize_non_negative(at_time_sec) as f64;
    let duration_f64 = duration_sec as f64;
    let track = source_clip.track;
    if !ripple {
        let end_sec = at_sec + duration_f64;
        for clip in clips.iter() {
            if clip.track != track {
                continue;
            }
            let (start_sec, clip_end_sec) = edit_clip_span_sec(clip);
            if start_sec.max(at_sec) < clip_end_sec.min(end_sec) {
                return false;
            }
        }
        clips.push(placed_insert_source(source_clip, at_sec, duration_sec));
        return true;
    }
    let mut placed = Some(placed_insert_source(source_clip, at_sec, duration_sec));
    let mut rebuilt: Vec<TimelineClip> = Vec::with_capacity(clips.len() + 1);
    for clip in clips.iter() {
        if clip.track != track {
            rebuilt.push(clip.clone());
            continue;
        }
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        if start_sec < at_sec && at_sec < end_sec {
            // Straddling clip: split at the insert point, left piece
            // stays, right piece shifts with the followers.
            rebuilt.push(left_remnant_to(clip, at_sec));
            if let Some(source) = placed.take() {
                rebuilt.push(source);
            }
            rebuilt.push(right_remnant_at(
                clip,
                at_sec + duration_f64,
                end_sec - at_sec,
                at_sec - start_sec,
            ));
        } else if start_sec >= at_sec {
            if let Some(source) = placed.take() {
                rebuilt.push(source);
            }
            let mut shifted = clip.clone();
            shifted.start_sec = clamp_non_negative_to_f32(start_sec + duration_f64);
            rebuilt.push(shifted);
        } else {
            rebuilt.push(clip.clone());
        }
    }
    if let Some(source) = placed.take() {
        rebuilt.push(source);
    }
    *clips = rebuilt;
    true
}

/// Overwrite the range `[at_time_sec, at_time_sec + duration)` on
/// `source_clip`'s track with `source_clip` (its stored `start_sec` is
/// ignored; see the T1692 section docs for the full semantics,
/// linked-group limitation and sanitizing): same-track clips fully
/// inside the range are removed, a clip crossing the left edge keeps
/// its left remnant ending at `at_time_sec`, a clip crossing the right
/// edge keeps its right remnant starting at
/// `at_time_sec + duration`, and a clip straddling the whole range
/// keeps both remnants. Clips on other tracks (including linked
/// partners) and same-track clips merely touching the range edges are
/// untouched; nothing shifts.
///
/// Returns the inserted duration in seconds — the source's sanitized
/// `duration_sec`, which is also the width of the replaced range.
/// Returns `0.0`, leaving `clips` completely untouched, when
/// `at_time_sec` is non-finite or the source duration sanitizes to
/// `0.0` (zero, negative or non-finite stored).
pub fn overwrite_clip_at(
    clips: &mut Vec<TimelineClip>,
    source_clip: TimelineClip,
    at_time_sec: f32,
) -> f32 {
    if !at_time_sec.is_finite() {
        return 0.0;
    }
    let duration_sec = sanitize_non_negative(source_clip.duration_sec);
    if duration_sec <= 0.0 {
        return 0.0;
    }
    let at_sec = sanitize_non_negative(at_time_sec) as f64;
    let range_end_sec = at_sec + duration_sec as f64;
    let track = source_clip.track;
    let mut placed = Some(placed_insert_source(source_clip, at_sec, duration_sec));
    let mut rebuilt: Vec<TimelineClip> = Vec::with_capacity(clips.len() + 1);
    for clip in clips.iter() {
        if clip.track != track {
            rebuilt.push(clip.clone());
            continue;
        }
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        if start_sec.max(at_sec) >= end_sec.min(range_end_sec) {
            // No positive-length overlap (disjoint, merely touching an
            // edge, or zero-duration): carried verbatim.
            rebuilt.push(clip.clone());
            continue;
        }
        if start_sec < at_sec {
            rebuilt.push(left_remnant_to(clip, at_sec));
        }
        if let Some(source) = placed.take() {
            rebuilt.push(source);
        }
        if end_sec > range_end_sec {
            rebuilt.push(right_remnant_at(
                clip,
                range_end_sec,
                end_sec - range_end_sec,
                range_end_sec - start_sec,
            ));
        }
    }
    if let Some(source) = placed.take() {
        rebuilt.push(source);
    }
    *clips = rebuilt;
    duration_sec
}

// ---------------------------------------------------------------------------
// T1805: ripple trim at an absolute end / start (on `Vec<TimelineClip>`)
// ---------------------------------------------------------------------------
//
// Mirrors `crate::timeline::ripple_trim_clip` (read in `timeline.rs`):
// trimming changes the addressed clip's `duration_sec` by a delta and
// shifts every following same-track clip by that delta — shortening
// pulls followers left, lengthening pushes them right — so no gap or
// overlap opens at the trimmed clip's end. "Following" is temporal,
// not slice position: same-track clips whose sanitized start is at or
// after the trimmed clip's old sanitized end shift (an adjacent
// follower starting exactly at the old end moves with it), while
// preceding clips, same-track clips overlapping the trimmed span
// (starting before the old end), and clips on other tracks are
// untouched. Shifted starts clamp to `>= 0.0`; clips shift in place,
// so every other field carries along verbatim. A same-duration trim
// applies (`true`) and shifts nothing. There was previously no ripple
// trim in this module (only the T794 ripple-delete wrappers above);
// `timeline.rs`'s version operates on `&mut [TimelineClip]` and takes
// a new *duration*, so these `Vec` forms adapt it to absolute edges:
// [`ripple_trim_end_at`] converts `new_end_sec` to a duration against
// the clip's sanitized start, [`ripple_trim_start_at`] converts
// `new_start_sec` against the clip's sanitized old end (below).
//
// Minimum-duration floor: `timeline.rs`'s `ripple_trim_clip` itself
// only rejects a non-positive duration, but the existing trim ops
// floor every trim at `trim_min_duration_sec` in `timeline.rs` —
// `MIN_CLIP_DURATION_SEC` (`0.1`s, `crate::timeline::MIN_CLIP_DURATION_SEC`),
// or the clip's own sanitized duration when already shorter, so a
// trim never shrinks a sub-minimum clip further. These ops reuse that
// floor ([`ripple_trim_min_duration_sec`]) and *reject* (`false`, vec
// untouched) a trim whose new duration would fall below it, rather
// than clamping the edge to the floor.
//
// Start-edge semantics (the documented choice for this op): a ripple
// trim of the head edge mirrors the web planner's ripple-in
// (`prepareBaseToolEdit` in `timeline-tool-edit.ts`: for
// `edge == "left"` the preview keeps `startTime` and applies
// `duration -= delta`, and `plan` shifts entries starting at or after
// the old end by that duration delta; see also the "ripple in" case
// in `trim-monitor.test.ts`, where the incoming clip keeps its start
// while its duration shrinks and the next clip shifts left). So
// `ripple_trim_start_at` derives the head delta
// `new_start_sec - old_start` from the desired absolute head edge,
// stores `old_end - new_start_sec` as the new duration, leaves the
// clip's stored `start_sec` anchored verbatim (the timeline head
// stays pinned at the preceding cut), and ripples followers by the
// resulting duration delta (`old_start - new_start_sec`). Trimming
// the head later therefore shortens the clip from its tail and pulls
// followers left; extending the head earlier lengthens it and pushes
// followers right. The duration-preserving alternative (move the
// stored start, keep the duration, shift this clip and its followers)
// is not a trim — it adds/removes no timeline length and is exactly
// the suffix move [`slide_with_followers`] already provides under its
// own name — so it is deliberately not this op's semantics.
//
// Sanitizing mirrors the ops above: a non-finite edge argument
// (`NaN`/±∞) rejects untouched; a negative finite edge sanitizes to
// `0.0` for the geometry; stored starts/durations are sanitized
// (non-finite/negative counts as `0.0`) for the computation, all math
// is in `f64` capped at `f32::MAX` on store, and untouched clips are
// carried verbatim. Linked groups follow the other structural ops:
// track-local only, so a `group_id` partner on another track is never
// shifted. No snapping or collision handling is added on top of the
// ripple (the shift itself preserves the follower layout).

/// Duration floor for a T1805 ripple trim whose clip currently lasts
/// `old_duration_sec` (already sanitized, in `f64`): mirrors
/// `timeline.rs`'s private `trim_min_duration_sec` —
/// `MIN_CLIP_DURATION_SEC` (`0.1`s), or the clip's own duration when
/// already shorter.
fn ripple_trim_min_duration_sec(old_duration_sec: f64) -> f64 {
    (crate::timeline::MIN_CLIP_DURATION_SEC as f64).min(old_duration_sec)
}

/// Shift every same-track follower of the clip at `clip_index` by
/// `delta_sec` (see the T1805 section docs): followers are the
/// same-track clips whose sanitized start is at or after
/// `old_end_sec`. The addressed clip itself never shifts here.
fn ripple_trim_shift_followers(
    clips: &mut [TimelineClip],
    clip_index: usize,
    track: usize,
    old_end_sec: f64,
    delta_sec: f64,
) {
    if delta_sec == 0.0 {
        return;
    }
    for (index, clip) in clips.iter_mut().enumerate() {
        if index == clip_index || clip.track != track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec) as f64;
        if start_sec >= old_end_sec {
            clip.start_sec = clamp_non_negative_to_f32(start_sec + delta_sec);
        }
    }
}

/// Ripple-trim the end of `clips[clip_index]` to `new_end_sec`:
/// the clip's duration becomes `new_end_sec - start_sec` and every
/// following same-track clip shifts by the duration delta (see the
/// T1805 section docs, which also define the floor and sanitizing).
///
/// Returns `true` when the trim applied — including a trim to the
/// clip's current end, which rewrites the (sanitized) duration and
/// shifts nothing. Returns `false`, leaving `clips` completely
/// untouched, on an out-of-range `clip_index`, a non-finite
/// `new_end_sec`, or a new duration that is `<= 0.0` or below the
/// minimum-duration floor (`ripple_trim_min_duration_sec`).
pub fn ripple_trim_end_at(
    clips: &mut Vec<TimelineClip>,
    clip_index: usize,
    new_end_sec: f32,
) -> bool {
    if !new_end_sec.is_finite() {
        return false;
    }
    let (track, start_sec, old_duration_sec, old_end_sec) = {
        let Some(clip) = clips.get(clip_index) else {
            return false;
        };
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        (clip.track, start_sec, end_sec - start_sec, end_sec)
    };
    let new_duration_sec = sanitize_non_negative(new_end_sec) as f64 - start_sec;
    if new_duration_sec <= 0.0
        || new_duration_sec < ripple_trim_min_duration_sec(old_duration_sec)
    {
        return false;
    }
    let delta_sec = new_duration_sec - old_duration_sec;
    clips[clip_index].duration_sec = clamp_non_negative_to_f32(new_duration_sec);
    ripple_trim_shift_followers(clips, clip_index, track, old_end_sec, delta_sec);
    true
}

/// Ripple-trim the head of `clips[clip_index]` towards
/// `new_start_sec`: the new duration is `old_end - new_start_sec`,
/// the clip's stored `start_sec` stays anchored, and every following
/// same-track clip shifts by the duration delta
/// `old_start - new_start_sec` (see the T1805 section docs for why
/// the start is anchored rather than moved, and for the floor and
/// sanitizing rules).
///
/// Returns `true` when the trim applied — including a trim to the
/// clip's current start, which shifts nothing. Returns `false`,
/// leaving `clips` completely untouched, on an out-of-range
/// `clip_index`, a non-finite `new_start_sec`, or a new duration
/// that is `<= 0.0` or below the minimum-duration floor
/// (`ripple_trim_min_duration_sec`).
pub fn ripple_trim_start_at(
    clips: &mut Vec<TimelineClip>,
    clip_index: usize,
    new_start_sec: f32,
) -> bool {
    if !new_start_sec.is_finite() {
        return false;
    }
    let (track, old_duration_sec, old_end_sec) = {
        let Some(clip) = clips.get(clip_index) else {
            return false;
        };
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        (clip.track, end_sec - start_sec, end_sec)
    };
    let new_duration_sec = old_end_sec - sanitize_non_negative(new_start_sec) as f64;
    if new_duration_sec <= 0.0
        || new_duration_sec < ripple_trim_min_duration_sec(old_duration_sec)
    {
        return false;
    }
    let delta_sec = new_duration_sec - old_duration_sec;
    // Anchored head (see the section docs): only the duration is
    // rewritten; `start_sec` is carried verbatim.
    clips[clip_index].duration_sec = clamp_non_negative_to_f32(new_duration_sec);
    ripple_trim_shift_followers(clips, clip_index, track, old_end_sec, delta_sec);
    true
}

// ---------------------------------------------------------------------------
// T1942: reusable suffix shift by time / after an anchor clip
// ---------------------------------------------------------------------------
//
// `crate::timeline::ripple_delete_at` already shifts same-track
// followers left internally when it removes a clip (see the T794
// wrappers above), but there was no pub "shift everything from
// time T" helper in this module (no `shift_from` / `shift_clips`
// existed before this section), so a caller closing or opening a
// gap at an arbitrary time, or after an arbitrary clip, had to
// open-code the follower loop itself. The two ops below are that
// reusable loop:
//
// - [`shift_clips_from_time`] — start-based, the general form:
//   every clip whose sanitized start is at or after `from_sec`
//   (optionally restricted to one track) shifts.
// - [`shift_clips_after_index`] — anchor-based: same-track clips
//   whose sanitized start is strictly after the anchor clip's
//   sanitized end shift; the anchor itself never moves.
//
// Shared rules (mirroring [`nudge_clip`] / [`move_group_by`]):
// a non-finite `from_sec` or `delta_sec` argument returns `0`
// with the vec completely untouched (stored unsanitised starts
// preserved verbatim); a zero delta returns the matched count
// and likewise rewrites nothing. For a non-zero delta each
// matched clip's sanitized start (`sanitize_non_negative`:
// non-finite/negative counts as `0.0`) is shifted in `f64` and
// clamped per clip to `>= 0.0` via `clamp_non_negative_to_f32`
// (capped at `f32::MAX`, never infinite) — per clip, not the
// rigid once-for-the-group clamp of [`move_group_by`] /
// [`slide_with_followers`], so a large leftward delta can
// collapse gaps at `0.0` (see [`shift_clips_from_time`]). Only
// `start_sec` of matched clips changes: durations, tracks and
// every other field are carried verbatim, matching is by
// sanitized start (slice order is irrelevant and never
// reordered), the vec length never changes, and there is no
// splitting, snapping or collision handling — a shifted clip
// may land on a neighbour (the caller owns that policy, as
// with [`nudge_clip`]).

/// Shift every clip whose sanitized `start_sec` is at or after
/// `from_sec` by `delta_sec` seconds (negative shifts left),
/// optionally restricted to `track`: each matched clip's start
/// becomes `clamp(start + delta_sec, >= 0.0)` (see the T1942
/// section docs for the shared rules). E.g. clips starting at
/// `0.0`, `4.0` and `6.0` with `from_sec = 4.0`,
/// `delta_sec = 2.0` end at `0.0`, `6.0` and `8.0` (the clip
/// starting exactly at `from_sec` is included).
///
/// Details:
///
/// - Matching is start-based only: a clip starting before
///   `from_sec` never moves, however far its span extends past
///   `from_sec` (no split/resize); a clip starting at or after
///   `from_sec` moves even if it is zero-duration.
/// - `track: None` matches every track; `Some(track)` matches
///   only clips with that `track` field.
/// - A negative finite `from_sec` sanitizes to `0.0` (via
///   `sanitize_non_negative`, as the T1692 edits sanitize `at`),
///   so clips at `0.0` match. A stored non-finite/negative
///   start sanitizes to `0.0` for matching too, so such a clip
///   matches `from_sec <= 0.0` but not a positive `from_sec`.
/// - The clamp is **per clip**: a matched clip already at `0.0`
///   shifted left stays at `0.0` while a matched clip at `3.0`
///   shifted by `-2.5` lands at `0.5` (gaps near `0.0` can
///   collapse; use [`slide_with_followers`] when gaps must be
///   preserved rigidly).
///
/// Returns the matched ("moved") count: the number of clips
/// the shift was applied to. Mirroring [`move_group_by`], a
/// zero delta returns the full matched count while rewriting
/// nothing, and for a non-zero delta a matched clip counts
/// even when clamping keeps it at `0.0`. Returns `0`, leaving
/// the vec untouched, when `from_sec` or `delta_sec` is
/// non-finite (`NaN`/±∞), or when nothing matches.
pub fn shift_clips_from_time(
    clips: &mut Vec<TimelineClip>,
    from_sec: f32,
    delta_sec: f32,
    track: Option<usize>,
) -> usize {
    if !from_sec.is_finite() || !delta_sec.is_finite() {
        return 0;
    }
    let from_sec = sanitize_non_negative(from_sec) as f64;
    let mut moved_count: usize = 0;
    for clip in clips.iter_mut() {
        if matches!(track, Some(track) if clip.track != track) {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec) as f64;
        if start_sec < from_sec {
            continue;
        }
        moved_count += 1;
        if delta_sec != 0.0 {
            clip.start_sec = clamp_non_negative_to_f32(start_sec + delta_sec as f64);
        }
    }
    moved_count
}

/// Shift every same-track clip whose sanitized start is
/// strictly after the sanitized end of `clips[index]` (the
/// anchor) by `delta_sec` seconds (negative shifts left),
/// each clamped per clip to `>= 0.0` (see the T1942 section
/// docs for the shared rules and the per-clip-clamp note).
/// The anchor itself never moves and is never rewritten (even
/// an unsanitised stored start/duration is preserved
/// verbatim); to move the anchor too, nudge it separately or
/// use [`slide_with_followers`].
///
/// Semantics, chosen deliberately:
///
/// - **Strictly after the anchor end:** a follower must
///   satisfy `start > anchor.start + anchor.duration` with
///   both bounds sanitized (`edit_clip_span_sec`: non-finite/
///   negative counts as `0.0`, so a `NaN` anchor ends at
///   `0.0`). A same-track clip starting exactly at the anchor
///   end (touching it) does **not** move — unlike
///   [`slide_with_followers`] / ripple delete, whose followers
///   are `>=` the end — and clips overlapping the anchor span
///   (start at or before the end) likewise stay. Callers
///   wanting the inclusive form can call
///   [`shift_clips_from_time`] from the anchor's end.
/// - Matching is temporal, not slice order: a follower stored
///   before the anchor in the vec still moves; other-track
///   clips never move, however late they start.
///
/// Returns the follower count the shift was applied to
/// (zero-delta and clamped-at-`0.0` counting as in
/// [`shift_clips_from_time`]). Returns `0`, leaving the vec
/// untouched, when `index` is out of range (including an
/// empty vec) or `delta_sec` is non-finite (`NaN`/±∞).
pub fn shift_clips_after_index(
    clips: &mut Vec<TimelineClip>,
    index: usize,
    delta_sec: f32,
) -> usize {
    if !delta_sec.is_finite() {
        return 0;
    }
    let Some(anchor) = clips.get(index) else {
        return 0;
    };
    let track = anchor.track;
    let (_, anchor_end_sec) = edit_clip_span_sec(anchor);
    let mut moved_count: usize = 0;
    for (clip_index, clip) in clips.iter_mut().enumerate() {
        if clip_index == index || clip.track != track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec) as f64;
        if start_sec <= anchor_end_sec {
            continue;
        }
        moved_count += 1;
        if delta_sec != 0.0 {
            clip.start_sec = clamp_non_negative_to_f32(start_sec + delta_sec as f64);
        }
    }
    moved_count
}

// ---------------------------------------------------------------------------
// T1995: append a clip at the end of its track
// ---------------------------------------------------------------------------

/// Append `clip` at the end of its own track and return the placed
/// start time: `clip.start_sec` becomes the maximum sanitized end
/// (`start + duration`, via [`edit_clip_span_sec`]: non-finite or
/// negative stored values count as `0.0`) over the existing clips
/// with the same `track`, or `0.0` when there are none (including
/// an empty vec), cast back to `f32` via
/// [`clamp_non_negative_to_f32`]. The incoming clip's stored
/// `start_sec` is ignored; every other field (track, duration and
/// all the rest) is carried verbatim, existing clips are untouched
/// (never rewritten, not even to sanitize them), and the clip is
/// pushed onto the end of the vec, leaving slice order otherwise
/// unchanged.
///
/// The maximum end, not the last same-track clip in slice order,
/// anchors the append (slice order is not temporal order in this
/// module), so the placed clip starts gap-free at the furthest
/// same-track end however the clips are stored. Always applies:
/// there is no rejection case.
pub fn append_clip_at_track_end(clips: &mut Vec<TimelineClip>, mut clip: TimelineClip) -> f32 {
    let track = clip.track;
    let mut max_end_sec = 0.0f64;
    for existing in clips.iter() {
        if existing.track != track {
            continue;
        }
        let (_, end_sec) = edit_clip_span_sec(existing);
        if end_sec > max_end_sec {
            max_end_sec = end_sec;
        }
    }
    let start_sec = clamp_non_negative_to_f32(max_end_sec);
    clip.start_sec = start_sec;
    clips.push(clip);
    start_sec
}

// ---------------------------------------------------------------------------
// T2033: clips overlapping a half-open range on one track
// ---------------------------------------------------------------------------
//
// The insert/overwrite edits above test overlap internally, but
// there was no reusable read-only query for "which clips on this
// track intersect this range", so a caller (delete-range,
// ripple-region, selection-by-range) had to open-code the loop.
// The two helpers below are that loop as a pure query; they
// borrow `clips` immutably and never rewrite stored values.

/// Indices into `clips` (in slice order, not temporal order)
/// of every clip on `track` whose sanitized span positively
/// overlaps the half-open range `[start_sec, end_sec)`:
/// `max(clip_start, start_sec) < min(clip_end, end_sec)`,
/// with the clip span from [`edit_clip_span_sec`] (a
/// non-finite or negative stored start/duration counts as
/// `0.0`, so such a clip can still match from its sanitized
/// span, and a zero-duration clip never matches).
///
/// "Positively" is half-open: merely touching an edge is not
/// an overlap, so a clip ending exactly at `start_sec` or
/// starting exactly at `end_sec` is excluded. E.g. for
/// `[2.0, 6.0)` clips spanning `1..3`, `3..4` and `5..8`
/// match, while `0..2` and `6..8` do not.
///
/// Invalid bounds are **not** clamped or swapped: the result
/// is empty when either bound is non-finite (`NaN`/±∞) or
/// negative, when the bounds are swapped (`end_sec <
/// start_sec`), or when the range is empty (`end_sec ==
/// start_sec`).
pub fn clips_overlapping_range(
    clips: &[TimelineClip],
    track: usize,
    start_sec: f64,
    end_sec: f64,
) -> Vec<usize> {
    if !start_sec.is_finite()
        || !end_sec.is_finite()
        || start_sec < 0.0
        || end_sec < 0.0
        || end_sec <= start_sec
    {
        return Vec::new();
    }
    let mut indices = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        if clip.track != track {
            continue;
        }
        let (clip_start_sec, clip_end_sec) = edit_clip_span_sec(clip);
        if clip_start_sec.max(start_sec) < clip_end_sec.min(end_sec) {
            indices.push(index);
        }
    }
    indices
}

/// Whether any clip on `track` positively overlaps the
/// half-open range `[start_sec, end_sec)` (touching an edge
/// does not count; invalid or swapped bounds match nothing —
/// see [`clips_overlapping_range`]). Delegates to
/// [`clips_overlapping_range`] and reports whether its result
/// is non-empty.
pub fn any_clip_overlapping(
    clips: &[TimelineClip],
    track: usize,
    start_sec: f64,
    end_sec: f64,
) -> bool {
    !clips_overlapping_range(clips, track, start_sec, end_sec).is_empty()
}

// ---------------------------------------------------------------------------
// T2171: clips touching a time at either edge (pure query)
// ---------------------------------------------------------------------------
//
// [`clips_overlapping_range`] above deliberately excludes clips that
// merely touch a range edge, so a caller looking for the clips whose
// head or tail meets a given time (a cut point where neighbours join)
// had to open-code that loop. [`clips_touching_at_time`] is the
// complementary edge query.

/// Tolerance, in seconds, for [`clips_touching_at_time`]: a sanitized
/// clip edge counts as touching `time_sec` when it is within this
/// distance of it (inclusive — see that function's docs).
pub const TOUCHING_AT_TIME_EPS_SEC: f64 = 1e-4;

/// Indices into `clips` (in slice order, not temporal order, and
/// across **all** tracks — this query takes no track) of every clip
/// whose sanitized start **or** sanitized end touches `time_sec`:
/// the edge from [`edit_clip_span_sec`] is within
/// [`TOUCHING_AT_TIME_EPS_SEC`] (`1e-4`s) of `time_sec`, inclusive
/// (`abs(edge - time_sec) <= TOUCHING_AT_TIME_EPS_SEC`). Stored
/// spans sanitize via that helper, so a non-finite or negative
/// stored start/duration counts as `0.0` for the matching.
///
/// Interior containment does not count: a clip strictly containing
/// `time_sec` with both edges further than the tolerance away is
/// excluded, as is a clip whose nearer edge is outside the
/// tolerance. A clip whose start and end both match (e.g. a
/// zero-duration clip, or a time within tolerance of both edges of
/// a very short clip) is still reported only once.
///
/// A non-finite `time_sec` (`NaN`/±∞) matches nothing and returns
/// an empty vec. A finite `time_sec` is used as given — it is not
/// clamped — so a negative time can only match a sanitized edge at
/// `0.0` that lies within the tolerance.
pub fn clips_touching_at_time(clips: &[TimelineClip], time_sec: f64) -> Vec<usize> {
    if !time_sec.is_finite() {
        return Vec::new();
    }
    let mut indices = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        if (start_sec - time_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC
            || (end_sec - time_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC
        {
            indices.push(index);
        }
    }
    indices
}

// ---------------------------------------------------------------------------
// T2071: duplicate clips at an offset (on `Vec<TimelineClip>`)
// ---------------------------------------------------------------------------
//
// `crate::timeline::duplicate_selected` is the stateful form: it needs
// `&mut TimelineState`, acts on the single selected clip, inserts the
// copy right after the original at the original's own end, and selects
// the copy. There was no stateless equivalent in this module, so the
// op below is the pure `Vec` form: any number of addressed clips, a
// caller-chosen offset applied to every copy, copies **appended** at
// the end of the vec (existing clips keep their slice positions), and
// the new indices returned for the caller to select/record. As with
// the other ops here there is no ripple, snapping or collision
// handling — a copy may land on any neighbour (the caller owns that
// policy, as with `duplicate_selected`).

/// Duplicate the clips at `indices` onto the end of `clips`, each copy
/// shifted later by `offset_sec` seconds (negative shifts earlier),
/// and return the new slice indices of the copies.
///
/// Semantics (see also the T2071 section docs above):
///
/// - **Selection.** `indices` are read in input order: each in-range
///   index produces one copy, in that order (so an index listed twice
///   copies twice, and the returned indices follow the input order,
///   not sorted order). Out-of-range indices are skipped — they
///   produce no copy, no returned index, and consume no `id_mint`
///   call. Originals are never modified (not even to sanitize an
///   unsanitised stored start).
/// - **Copy content.** Each copy is a verbatim clone of its original
///   apart from `start_sec` and `group_id` (below): track, duration,
///   label, colour, peaks, thumb, keyframes, speed rate and clip gain
///   (`volume`, T2737) carry over unchanged (clip-local keyframe times
///   need no rebasing, as the copy has the same duration — cf.
///   `duplicate_selected`).
/// - **Start.** The copy's `start_sec` is its original's sanitized
///   start (`sanitize_non_negative`: non-finite/negative counts as
///   `0.0`) plus `offset_sec`, computed in `f64`, clamped to
///   `>= 0.0` and capped at `f32::MAX` via
///   `clamp_non_negative_to_f32` — the same helpers [`nudge_clip`]
///   uses. The formula applies uniformly, including a zero offset
///   (the copy then starts at the sanitized original start).
/// - **Id.** A [`TimelineClip`] has **no `id` field** (its fields are
///   track/start/duration/label/colour/peaks/thumb/keyframes/group/
///   speed rate), so the minted id is stored in `group_id`, its only
///   `String` identifier field: each copy's `group_id` becomes
///   `Some(id_mint(position))`, or `None` when the minted string is
///   empty (mirroring [`TimelineClip::with_group_id`]). `position` is
///   the 0-based position of the copy **in copied order** (the first
///   copy actually made is `0`, the next `1`, …), so the mint
///   arguments are `0, 1, 2, …` with no gaps from skipped
///   out-of-range indices, in input order. Uniqueness of the minted
///   ids is the caller's responsibility; a minted id is stored
///   verbatim even if it duplicates an existing `group_id`. Note the
///   consequence: because the minted id replaces `group_id`, copies
///   are **not** linked to their source's group (unlike
///   `duplicate_selected`, which preserves `group_id` verbatim) —
///   each copy carries its own minted (typically singleton) group id.
/// - **Append order / return.** Copies are pushed onto the end of
///   `clips` in copied order, after all pre-existing clips, which
///   keep their relative slice order and positions. The returned vec
///   holds the copies' new indices in that same order
///   (`old_len, old_len + 1, …`).
///
/// Returns an empty vec, leaving `clips` completely untouched and
/// never calling `id_mint`, when `offset_sec` is non-finite
/// (`NaN`/±∞) — the offset is never coerced to `0.0` — and likewise
/// (with no copies to make) when `indices` is empty or every index is
/// out of range.
pub fn duplicate_clips_at_offset(
    clips: &mut Vec<TimelineClip>,
    indices: &[usize],
    offset_sec: f32,
    mut id_mint: impl FnMut(usize) -> String,
) -> Vec<usize> {
    if !offset_sec.is_finite() {
        return Vec::new();
    }
    // Build the copies first, from an immutable borrow, in input
    // order; out-of-range indices are skipped.
    let mut copies: Vec<TimelineClip> = Vec::new();
    for &index in indices {
        if let Some(original) = clips.get(index) {
            let mut copy = original.clone();
            copy.start_sec = clamp_non_negative_to_f32(
                sanitize_non_negative(original.start_sec) as f64 + offset_sec as f64,
            );
            // Whole-clip scalar gain (T2737): the copy keeps the
            // original's `volume` verbatim (explicit, not just via
            // the clone above — cf. `duplicate_selected` in
            // `timeline.rs`, T2708).
            copy.volume = original.volume;
            copies.push(copy);
        }
    }
    // Mint ids by 0-based position in copied order (no gaps from
    // skipped indices: copies only contains the clips actually made).
    for (position, copy) in copies.iter_mut().enumerate() {
        let minted = id_mint(position);
        copy.group_id = if minted.is_empty() {
            None
        } else {
            Some(minted)
        };
    }
    let base_index = clips.len();
    let new_indices: Vec<usize> = (base_index..base_index + copies.len()).collect();
    clips.extend(copies);
    new_indices
}

// ---------------------------------------------------------------------------
// T2092: delete clips at slice indices (on `Vec<TimelineClip>`)
// ---------------------------------------------------------------------------
//
// The single-clip deletes in this module are ripple deletes
// ([`ripple_delete_at_index_ops`], which also shifts following
// same-track clips left). There was no plain bulk form that simply
// removes a set of addressed clips, so a caller deleting a
// multi-selection had to open-code the removal loop — and get the
// index-shifting wrong: removing ascending positions shifts every
// later clip down one slot, so the next addressed position then
// names the wrong clip. [`delete_clips_at_indices`] is that loop as
// a reusable op: the addressed positions are de-duplicated and
// removed in descending order, so each removal only affects
// positions above the one just removed and every remaining target
// still names the clip it named on entry.

/// Delete the clips at slice positions `indices` from `clips`
/// (plain removal, **not** a ripple delete: no following clip is
/// shifted, trimmed or otherwise rewritten, and no track or
/// linked-group expansion happens — the caller lists every clip to
/// remove and owns any selection repair afterwards, since no
/// selection state is passed here).
///
/// `indices` are positions into `clips` as it is on entry, taken as
/// a set: they are de-duplicated (a repeated index removes its clip
/// once and counts once), out-of-range indices are ignored (valid
/// only — they remove nothing and count for nothing), and input
/// order does not matter (the surviving distinct valid indices are
/// removed in descending order; see the T2092 section docs).
/// Survivors keep their relative slice order and are carried
/// verbatim.
///
/// Returns the number of clips actually removed (the count of
/// distinct valid indices). An empty `indices`, an empty `clips`,
/// or indices that are all out of range return `0` and leave
/// `clips` completely untouched.
pub fn delete_clips_at_indices(clips: &mut Vec<TimelineClip>, indices: &[usize]) -> usize {
    if indices.is_empty() || clips.is_empty() {
        return 0;
    }
    let mut valid: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|&index| index < clips.len())
        .collect();
    if valid.is_empty() {
        return 0;
    }
    valid.sort_unstable();
    valid.dedup();
    let removed_count = valid.len();
    // Descending removal: deleting a higher position does not shift
    // the positions of the lower targets still to remove.
    for &index in valid.iter().rev() {
        clips.remove(index);
    }
    removed_count
}

// ---------------------------------------------------------------------------
// T2120: split clips at multiple times (on `Vec<TimelineClip>`)
// ---------------------------------------------------------------------------
//
// There was no ops-level multi-split: `timeline.rs` carries the
// single-split entries (`split_at_playhead`, which locates the first
// clip strictly containing a time, and `split_clip_at_time`, which is
// addressed by index), and this module carried only the private
// remnant builders [`left_remnant_to`] / [`right_remnant_at`] that
// `insert_clip_at` / `overwrite_clip_at` use to cut a straddler.
// [`split_clips_at_times`] is the loop a caller making several cuts
// (blade drag, marker cuts) had to open-code: per time, re-locate the
// containing clip — slice indices shift as pieces are inserted, while
// the times are absolute timeline times — and cut it with those same
// remnant builders, which mirror `timeline::split_at_playhead`
// piece-for-piece (see the T1692 section docs).

/// Split the clip containing each of `times` at that time, returning
/// the total number of splits performed.
///
/// **Order:** `times` are sanitized (non-finite times are dropped,
/// negative finite times clamp to `0.0`, duplicates collapse) and
/// processed in **ascending** sanitized order, regardless of input
/// order. Each split re-finds the clip containing its time *at that
/// moment* (earlier cuts have already inserted their right pieces),
/// so unsorted input cuts exactly like the sorted set.
///
/// Per time, the first clip in slice order whose sanitized span
/// strictly contains the time splits there — mirroring
/// `timeline::split_at_playhead`'s locating rule — using
/// `left_remnant_to` / `right_remnant_at`: the left piece keeps
/// its start, label and pre-cut keyframes with a shortened duration,
/// and the right piece is inserted immediately after it starting at
/// the cut, with the derived `"(2)"` label, keyframes at/after the
/// cut rebased to its own start, and every other field (track,
/// peaks, thumb, group, clip gain `volume` — T2737: both pieces keep
/// the parent's level verbatim, as the web split keeps `clip.volume`
/// on both fragments) carried verbatim. A cut exactly on a clip
/// edge, outside every clip, or at a non-finite time splits nothing
/// for that time; there is no minimum-duration floor (strict
/// containment already guarantees both pieces are positive-length).
/// Only the one containing clip splits per time — a linked-group
/// partner on another track (or an overlapping clip later in slice
/// order) is not cut, as in `split_at_playhead`; both pieces keep the
/// original `group_id`. A caller wanting a whole linked group cut
/// at one time uses [`split_linked_at`] /
/// [`split_selected_linked`] (T2541) instead of looping per track.
///
/// Returns the number of splits actually performed (at most the
/// number of distinct sanitized times). An empty `times`, an empty
/// `clips`, or times that hit no clip interior return `0`; times
/// that split nothing leave their would-be clip untouched.
pub fn split_clips_at_times(clips: &mut Vec<TimelineClip>, times: &[f32]) -> usize {
    if clips.is_empty() || times.is_empty() {
        return 0;
    }
    let mut cuts: Vec<f32> = times
        .iter()
        .copied()
        .filter(|time| time.is_finite())
        .map(sanitize_non_negative)
        .collect();
    if cuts.is_empty() {
        return 0;
    }
    cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    cuts.dedup();
    let mut splits = 0;
    for cut in cuts {
        if split_once_at_time(clips, cut as f64) {
            splits += 1;
        }
    }
    splits
}

/// Split the first clip (in slice order) strictly containing
/// `at_sec` at `at_sec`, via the shared remnant builders. Returns
/// `false`, leaving `clips` untouched, when no clip strictly
/// contains the time. See [`split_clips_at_times`].
fn split_once_at_time(clips: &mut Vec<TimelineClip>, at_sec: f64) -> bool {
    let Some(index) = clips.iter().position(|clip| {
        let (start_sec, end_sec) = edit_clip_span_sec(clip);
        start_sec < at_sec && at_sec < end_sec
    }) else {
        return false;
    };
    split_one_at_index(clips, index, at_sec)
}

/// Split `clips[index]` at `at_sec` via the shared remnant builders
/// (the single-split core extracted for T2541): the left piece
/// replaces `clips[index]` and the right piece is inserted
/// immediately after it. Returns `false`, leaving `clips`
/// untouched, when `index` is out of range or the clip's sanitized
/// span does not strictly contain `at_sec`. There is no id to
/// mint — [`TimelineClip`] carries no id field, so the right piece
/// is the remnant clone exactly as in [`split_once_at_time`]
/// (derived `"(2)"` label, `group_id` and every other field
/// carried verbatim).
fn split_one_at_index(clips: &mut Vec<TimelineClip>, index: usize, at_sec: f64) -> bool {
    let Some(original) = clips.get(index).cloned() else {
        return false;
    };
    let (start_sec, end_sec) = edit_clip_span_sec(&original);
    if !(start_sec < at_sec && at_sec < end_sec) {
        return false;
    }
    let left_piece = left_remnant_to(&original, at_sec);
    let right_piece =
        right_remnant_at(&original, at_sec, end_sec - at_sec, at_sec - start_sec);
    clips[index] = left_piece;
    clips.insert(index + 1, right_piece);
    true
}

// ---------------------------------------------------------------------------
// T2541 (MIGRATION 3.4.3 remainder): linked-group split at one time
// ---------------------------------------------------------------------------
//
// `split_clips_at_times` above cuts only the first containing clip
// per time, so splitting one member of a linked A/V pair left its
// partner whole and desynced the pair. The two ops below close
// that gap over a non-empty `group_id` group (the same membership
// test as `group_clip_indices` / `timeline::linked_indices`):
// every member strictly containing the cut time is split there via
// the extracted single-split core ([`split_one_at_index`]), so both
// pieces of every split member keep the original `group_id` — the
// right pieces stay linked to the same group, as in
// `timeline::split_clip_at_time`.
//
// Web reference: `splitAt` in `packages/core/src/editing/
// premiere-edits.ts:100-124` splits every clip on the given tracks
// that straddles the time, and the web playhead split expands the
// selection through its linked partners before splitting each
// straddling id (`useKeyboardShortcuts.ts` `splitAtPlayhead` via
// `getEditableTimelineSelection`, which honors the linked-selection
// flag). Callers here pass that flag as `linked` to
// [`split_selected_linked`]; with it off — or for an ungrouped
// anchor — the op is exactly the single split.

/// Split every member of the linked group `group_id` that strictly
/// contains `at_sec` at `at_sec`, returning the final slice indices
/// of the new right-hand pieces (in the originating members' slice
/// order).
///
/// Members are found with [`group_clip_indices`] (same non-empty
/// `group_id`, any track) *before* any mutation, then split in
/// ascending slice order via [`split_one_at_index`] with a running
/// insert offset, so each member is cut at the same absolute time
/// regardless of earlier insertions shifting indices. A member
/// whose sanitized span does not strictly contain the (sanitized)
/// cut — outside it or exactly on either edge — is left untouched,
/// as is every non-member, however many other clips contain the
/// time. Both pieces of a split member keep the original
/// `group_id` verbatim (the remnant builders clone the source
/// clip; [`TimelineClip`] has no id field to mint).
///
/// `locked_tracks` names track indices that must not be edited
/// (callers derive it from the timeline state's locked tracks —
/// `timeline::can_edit_track` is the same predicate the blade
/// emission/`timeline_ui_vec` applier gate on in `timeline.rs`): a
/// member on a locked track is refused — skipped untouched — while
/// unlocked members still split. Passing an empty slice disables
/// lock gating, matching [`split_clips_at_times`], which has no
/// lock concept.
///
/// Returns an empty vec, leaving `clips` untouched, when
/// `group_id` is empty (empty-id clips are ungrouped, never a
/// group), when `at_sec` is non-finite, when no clip carries the
/// id, or when no member strictly contains the time. A negative
/// finite `at_sec` sanitizes to `0.0` and so straddles nothing.
pub fn split_linked_at(
    clips: &mut Vec<TimelineClip>,
    at_sec: f32,
    group_id: &str,
    locked_tracks: &[usize],
) -> Vec<usize> {
    if group_id.is_empty() || !at_sec.is_finite() || clips.is_empty() {
        return Vec::new();
    }
    let cut_sec = sanitize_non_negative(at_sec) as f64;
    let members = group_clip_indices(clips, group_id);
    let mut right_indices: Vec<usize> = Vec::new();
    // Ascending original indices plus the count of pieces inserted
    // so far: a split at original `index` now sits at
    // `index + inserted`, and its right piece lands right after it.
    let mut inserted_before: usize = 0;
    for index in members {
        let current_index = index + inserted_before;
        if locked_tracks.contains(&clips[current_index].track) {
            continue;
        }
        if split_one_at_index(clips, current_index, cut_sec) {
            right_indices.push(current_index + 1);
            inserted_before += 1;
        }
    }
    right_indices
}

/// [`split_linked_at`] for the group of the selected clip, or the
/// single split when `linked` is off / the selected clip is
/// ungrouped: `selected` is the positional selection used by
/// `timeline.rs` (an index into `clips`), taken as a plain
/// `Option<usize>` like [`nudge_selected`]. Returns the final
/// slice indices of the new right-hand pieces (see
/// [`split_linked_at`]); the originating/anchor clip's right piece
/// is among them whenever it straddles the cut.
///
/// With `linked == true` and a selected clip carrying a non-empty
/// [`TimelineClip::group_id`], the whole group is split via
/// [`split_linked_at`] — including a straddling partner when the
/// anchor itself does not straddle `at_sec` — mirroring the web
/// playhead/blade split expanding through linked partners only
/// when linked selection is on. With `linked == false`, or an
/// ungrouped selected clip (`group_id: None`, or an empty id set
/// by direct assignment), only the selected clip splits, exactly
/// like the existing single split ([`split_one_at_index`]):
/// byte-identical to the pre-T2541 behaviour, partners untouched.
///
/// Lock gating (`locked_tracks`, see [`split_linked_at`]): a
/// selected clip on a locked track refuses the whole op (empty
/// vec, untouched) — the same refusal as the blade tool emitting
/// nothing for a locked clicked clip in `timeline.rs`. In the
/// linked path a *partner* on a locked track is instead skipped
/// per-member while the anchor and other unlocked members split.
///
/// `None` (no selection), a stale/out-of-range `selected`, or a
/// non-finite `at_sec` addresses nothing and returns an empty vec
/// with `clips` untouched.
pub fn split_selected_linked(
    clips: &mut Vec<TimelineClip>,
    selected: Option<usize>,
    at_sec: f32,
    linked: bool,
    locked_tracks: &[usize],
) -> Vec<usize> {
    let Some(clip_index) = selected else {
        return Vec::new();
    };
    if !at_sec.is_finite() {
        return Vec::new();
    }
    // Read (and clone) the anchor's group/track before mutating.
    let Some(anchor) = clips.get(clip_index).cloned() else {
        return Vec::new();
    };
    if locked_tracks.contains(&anchor.track) {
        return Vec::new();
    }
    let group_id = anchor
        .group_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| id.to_owned());
    if linked {
        if let Some(group_id) = group_id {
            return split_linked_at(clips, at_sec, &group_id, locked_tracks);
        }
    }
    let cut_sec = sanitize_non_negative(at_sec) as f64;
    if split_one_at_index(clips, clip_index, cut_sec) {
        vec![clip_index + 1]
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// T2570 (MIGRATION 3.4.3 remainder): split-edit extend to playhead;
// T3031 (Hybrid-A, ci-logs/T3022-altjl-decision.md): the fixed-frame
// J/L-cut op below (`split_edit_cut_offset`) takes the web `Alt+J`/`Alt+L`
// chords, and this extend core moves to plain `E` (its web chord)
// ---------------------------------------------------------------------------
//
// Web semantics verified read-only before writing this op — three distinct
// keyboard behaviours exist there, and only the third is mirrored here:
//
// - **Plain `J`/`L` are shuttle** (`keyboard-shortcuts.ts`:
//   `playback.shuttleBack`/`shuttleForward` on `j`/`l`). Their one editing
//   override is *dynamic trimming*: with an edit point selected, J/L shuttle
//   the trim instead of playback (`useKeyboardShortcuts.ts` `dynamicShuttle`,
//   gated on `dynamicTrimAvailable()`), falling back to shuttle otherwise.
// - **`Alt+J`/`Alt+L` are the fixed-frame J/L-cuts** (`editing.jCut`/
//   `editing.lCut` -> `makeSplitEdit(kind)` in
//   `apps/web/src/services/split-edit-commands.ts:125-146`, planner
//   `planSplitEdit` in `packages/core/src/editing/split-edit.ts:480-517`):
//   the *audio* side's cut is placed a fixed `splitEditFrames` (default 12,
//   store-clamped 1..=300) **before** (J, audio leads) or **after** (L, audio
//   trails) the reference (video) side's cut, *idempotently* (measured from
//   the reference edge, never accumulated), and it **requires** linked
//   video+audio clips — otherwise it fails with `"A split edit needs linked
//   video and audio clips. Separate the audio first."`
//   (`split-edit.ts:499-502`). It does not move an edge to the playhead.
// - **`E` (Extend Edit)** is the move-to-playhead op this function mirrors:
//   `extendSelectedEdit` (`split-edit-commands.ts:72-91`) picks the edge with
//   `chooseNudgeEdge` (the clip edge nearest the playhead, ties to the right
//   edge — `timeline-tool-nudge.ts:19-26`; the context-menu variant
//   `pickCutEdge` first prefers an edge a neighbour touches, else the same
//   nearest-edge rule, `split-edit-commands.ts:54-69`), expands the selection
//   through linked partners when linked selection is on, and calls
//   `planExtendEdit` (`split-edit.ts:534-552`): each clip's chosen edge moves
//   by `delta = playhead - edgeTime` with `exact: true` (the distance is
//   already to a target time, so **no frame snapping** — `resolveMove` only
//   rounds non-exact deltas to whole frames, `split-edit.ts:274`), skipping
//   moves within `ADJACENT` (`1e-4`s) of the playhead. The underlying
//   `resolveMove` (`split-edit.ts:223-302`) then rolls the neighbour's facing
//   edge with it when the edge is a cut (a same-track clip touches it), or
//   trims/extends into free space bounded by the gap wall / timeline start
//   when it is not, clamped by source handles and a one-frame minimum
//   length. Locked tracks throw `"Unlock the affected tracks before
//   editing."` (`split-edit.ts:154-155`) before anything is committed, so a
//   locked refusal is atomic. A `TimelineClip` has no source in/out points
//   or fps, so the source-handle and frame-snap parts cannot be mirrored
//   (the web extend is `exact` anyway); minimum-length clamping reuses this
//   module's existing trim floor ([`ripple_trim_min_duration_sec`]).
//
// This native op is the T2570 adaptation of that Extend Edit core, with the
// direction made explicit instead of playhead-relative (the brief's J/L):
//
// - [`SplitEditDirection::J`] moves the **outgoing** (left) clip's end edge
//   to `at_sec`; [`SplitEditDirection::L`] moves the **incoming** (right)
//   clip's start edge to `at_sec`. The cut is found per member clip by the
//   web rule above (touching edge first, else the edge nearest `at_sec`):
//   a chosen right edge makes the member the outgoing clip, a chosen left
//   edge makes it the incoming clip, and the other face of the cut is its
//   temporal same-track neighbour (touching, else nearest on that side).
//   When the pair is adjacent both faces land on `at_sec` (a roll, exactly
//   the web adjacent-neighbour behaviour); direction then chooses only
//   which face is *named* as moving. When there is a gap, only the named
//   face moves (extend into / trim away from the gap, the web gap-wall
//   behaviour), unless `at_sec` lies strictly inside the neighbour clip —
//   the case the web planner would clamp at the wall — where this op
//   instead fabricates the cut at `at_sec` (split the neighbour there via
//   the T2541 single-split core [`split_one_at_index`], then trim away the
//   piece between the old cut and `at_sec`), landing the same geometry as
//   a roll across the gap. The surviving piece keeps the neighbour's
//   original label (web `moveEdge` preserves clip identity; only its
//   start/duration — and, via the remnant builder, its clip-local
//   keyframes — change), departing from the native split piece's derived
//   `"(2)"` label for that reason.
// - **Linked expansion** mirrors `extendSelectedEdit("both")` +
//   `getLinkedTimelineSelection`: with `linked == true` and a grouped
//   selected clip, every member of its group ([`group_clip_indices`])
//   performs the move on its own track (each clamped independently by its
//   own pair's bounds); with `linked == false`, or an ungrouped selected
//   clip, only the selected clip's track moves. (Unlike web
//   `makeSplitEdit`, which centres on a linked A/V pair and moves only the
//   audio side a fixed frame count, this op extends *every* expanded
//   member to `at_sec` — it is the Extend Edit shape, not the Alt+J/L
//   fixed-frame cut; see the mapping above. T3031 Hybrid-A: that cut is
//   now [`split_edit_cut_offset`] below on `Alt+J`/`Alt+L`, and this op
//   is dispatched by plain `E` with its direction derived by
//   [`split_edit_extend_direction_for`]. Sub-decision D3 (parent ruling
//   for T3031): the gap-fabrication divergence described above is
//   **retained** for `E` — this op stays frozen so its eight T2570 op
//   tests stand untouched; the cut op instead clamps at the gap wall.)
// - **Clamping.** `at_sec` is clamped into the pair's valid interval
//   `[outgoing.start + min_duration, incoming.end - min_duration]` (either
//   bound absent when that side has no clip — free-space extension — with
//   the timeline start `0.0` as the lower bound when there is no outgoing
//   clip), so neither piece shrinks below the trim floor; a member whose
//   clamped target lands within [`TOUCHING_AT_TIME_EPS_SEC`] of its current
//   face (the web `ADJACENT` skip) contributes nothing. All plans are
//   computed and lock-validated **before** any clip is mutated: a moving
//   face or rolled neighbour on a `locked_tracks` track refuses the whole
//   op atomically with the web locked message (the snapshot/validate-first
//   pattern of the planner's throw-before-commit, and stricter than
//   [`split_linked_at`]'s per-member locked skip — a split edit that moved
//   only the unlocked side would silently unalign a linked pair).
// - Sanitizing mirrors the neighbouring split ops: stored spans sanitize
//   via [`edit_clip_span_sec`]; a negative finite `at_sec` sanitizes to
//   `0.0`. (The web planner instead rejects a negative/non-finite playhead
//   with `"The playhead position is invalid."`; only the non-finite case is
//   kept as a refusal here, for consistency with this module's other ops.)

/// Which face of the selected cut a split-edit extend moves (T2570):
/// `J` extends the outgoing (left) clip's end to the target time, `L`
/// extends the incoming (right) clip's start to it. This is an internal
/// extend face selector only (T3031 Hybrid-A): plain `E` derives it from
/// the selected clip's nearest edge via
/// [`split_edit_extend_direction_for`]; it no longer names a chord (the
/// fixed-frame `Alt+J`/`Alt+L` cuts use [`SplitEditCutKind`] instead —
/// reusing this enum there would re-encode the face-vs-side confusion
/// Hybrid-A removes). See the T2570 section docs for the web mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitEditDirection {
    /// Move the outgoing clip's end edge to the target time.
    J,
    /// Move the incoming clip's start edge to the target time.
    L,
}

/// Outcome of [`split_edit_extend_to`] (T2570): the extended clip indices,
/// an atomic web-worded refusal, or a genuine no-op (the cut already sits
/// at the target within tolerance, or no member could move).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitEditOutcome {
    /// The edit point moved to the target on at least one track: the final
    /// slice indices of every clip whose facing edge changed (outgoing
    /// and, where rolled/fabricated, incoming pieces), sorted ascending
    /// and de-duplicated. The slice length is unchanged (the fabrication
    /// split inserts one piece and trims one away).
    Extended {
        /// Final slice indices of the clips that moved.
        indices: Vec<usize>,
    },
    /// Nothing was mutated: no clip is selected, the selection is stale,
    /// `at_sec` is non-finite, or a clip that would move sits on a locked
    /// track. The message is the web planner's verbatim refusal for the
    /// corresponding case (see the T2570 section docs).
    Refused(String),
    /// Nothing was mutated because every expanded member's cut already
    /// sits at the target (within [`TOUCHING_AT_TIME_EPS_SEC`]), or is
    /// clamped back onto its current face by the minimum-length floor.
    NoOp,
}

/// One member track's planned split-edit move (T2570, private): the cut
/// pair on that track and the clamped target time both faces land on.
struct SplitEditPlan {
    outgoing: Option<usize>,
    incoming: Option<usize>,
    target_sec: f64,
}

/// Whether `member`'s **right** edge is the cut edge for a target at
/// `at_sec`, by the web rule (see the T2570 section docs): an edge a
/// same-track neighbour touches wins (right over left only when both or
/// neither touch — the `pickCutEdge` fallthrough), otherwise
/// `chooseNudgeEdge`'s nearest-edge rule with ties to the right edge.
fn split_edit_right_edge_is_cut(clips: &[TimelineClip], member: usize, at_sec: f64) -> bool {
    let clip = &clips[member];
    let (start_sec, end_sec) = edit_clip_span_sec(clip);
    let track = clip.track;
    let touches = |edge_sec: f64, is_start: bool| {
        clips.iter().enumerate().any(|(index, other)| {
            if index == member || other.track != track {
                return false;
            }
            let (other_start_sec, other_end_sec) = edit_clip_span_sec(other);
            let neighbour_edge_sec = if is_start {
                other_end_sec
            } else {
                other_start_sec
            };
            (neighbour_edge_sec - edge_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC
        })
    };
    let touches_right = touches(end_sec, false);
    let touches_left = touches(start_sec, true);
    if touches_right != touches_left {
        return touches_right;
    }
    // `chooseNudgeEdge`: left only when the playhead is strictly nearer
    // the start than the end; equidistant lands on the right edge.
    (at_sec - start_sec).abs() >= (at_sec - end_sec).abs()
}

/// The temporal next same-track clip after `clips[index]`: the candidate
/// (other than the clip itself) with the smallest sanitized start at or
/// after the clip's end (within [`TOUCHING_AT_TIME_EPS_SEC`]), ties broken
/// by sanitized end then slice index. `None` when no same-track clip
/// starts at/after the end. See the T2570 section docs.
fn split_edit_next_same_track(clips: &[TimelineClip], index: usize) -> Option<usize> {
    let clip = &clips[index];
    let track = clip.track;
    let (_, end_sec) = edit_clip_span_sec(clip);
    let mut best: Option<(f64, f64, usize)> = None;
    for (other_index, other) in clips.iter().enumerate() {
        if other_index == index || other.track != track {
            continue;
        }
        let (start_sec, other_end_sec) = edit_clip_span_sec(other);
        if start_sec < end_sec - TOUCHING_AT_TIME_EPS_SEC {
            continue;
        }
        let key = (start_sec, other_end_sec, other_index);
        if best.is_none_or(|current| key < current) {
            best = Some(key);
        }
    }
    best.map(|key| key.2)
}

/// The temporal previous same-track clip before `clips[index]`: the
/// candidate (other than the clip itself) with the greatest sanitized end
/// at or before the clip's start (within [`TOUCHING_AT_TIME_EPS_SEC`]),
/// ties broken by greater start then smaller slice index. `None` when no
/// same-track clip ends at/before the start. See the T2570 section docs.
fn split_edit_prev_same_track(clips: &[TimelineClip], index: usize) -> Option<usize> {
    let clip = &clips[index];
    let track = clip.track;
    let (start_sec, _) = edit_clip_span_sec(clip);
    let mut best: Option<(f64, f64, usize)> = None;
    for (other_index, other) in clips.iter().enumerate() {
        if other_index == index || other.track != track {
            continue;
        }
        let (other_start_sec, other_end_sec) = edit_clip_span_sec(other);
        if other_end_sec > start_sec + TOUCHING_AT_TIME_EPS_SEC {
            continue;
        }
        let key = (other_end_sec, other_start_sec, other_index);
        if best.is_none_or(|current| {
            current.0 < key.0
                || (current.0 == key.0
                    && (current.1 < key.1 || (current.1 == key.1 && current.2 > key.2)))
        }) {
            best = Some(key);
        }
    }
    best.map(|key| key.2)
}

/// Whether the clips at `outgoing`/`incoming` form an adjacent cut pair:
/// the incoming sanitized start touches the outgoing sanitized end within
/// [`TOUCHING_AT_TIME_EPS_SEC`] (the web `ADJACENT` roll condition).
fn split_edit_pair_adjacent(clips: &[TimelineClip], outgoing: usize, incoming: usize) -> bool {
    let (_, outgoing_end_sec) = edit_clip_span_sec(&clips[outgoing]);
    let (incoming_start_sec, _) = edit_clip_span_sec(&clips[incoming]);
    (incoming_start_sec - outgoing_end_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC
}

/// The [`SplitEditDirection`] for a plain-`E` extend of `selected` to
/// `at_sec` (T3031 Hybrid-A): web `chooseNudgeEdge`
/// (`split-edit-commands.ts:54-69,80` — the Extend Edit handler picks
/// the edge nearest the playhead on the primary clip, ties to the
/// right edge). Right edge → [`SplitEditDirection::J`] (the outgoing
/// face), left edge → [`SplitEditDirection::L`] (the incoming face).
/// This is deliberately the pure nearest-edge rule, **not**
/// [`split_edit_right_edge_is_cut`]'s touching-edge-first `pickCutEdge`
/// rule (that one still locates each member's cut pair inside
/// [`split_edit_extend_to`] and [`split_edit_cut_offset`]).
///
/// `at_sec` is sanitized like the neighbouring ops (a negative finite
/// value reads as `0.0`). Returns `None` for no/stale selection or a
/// non-finite `at_sec` — the caller surfaces the corresponding
/// [`split_edit_extend_to`] refusal string for that case.
pub fn split_edit_extend_direction_for(
    clips: &[TimelineClip],
    selected: Option<usize>,
    at_sec: f64,
) -> Option<SplitEditDirection> {
    if !at_sec.is_finite() {
        return None;
    }
    let clip = clips.get(selected?)?;
    let (start_sec, end_sec) = edit_clip_span_sec(clip);
    let at_sec = at_sec.max(0.0);
    // `chooseNudgeEdge`: left only when strictly nearer the start;
    // equidistant lands on the right edge.
    if (at_sec - start_sec).abs() >= (at_sec - end_sec).abs() {
        Some(SplitEditDirection::J)
    } else {
        Some(SplitEditDirection::L)
    }
}

/// Extend the selected cut to `at_sec` (T2570 split-edit extend; see the
/// T2570 section docs for the full web mapping and the J/L direction
/// choice): [`SplitEditDirection::J`] lands the outgoing clip's end on
/// `at_sec`, [`SplitEditDirection::L`] lands the incoming clip's start on
/// it, splitting the neighbour at `at_sec` and trimming the intervening
/// piece away when `at_sec` falls strictly inside it.
///
/// `selected` is the positional selection used by `timeline.rs` (an index
/// into `clips`); with `linked == true` a grouped selected clip expands
/// to its whole [`group_clip_indices`] group (each member on its own
/// track), otherwise only the selected clip's track moves. `locked_tracks`
/// names track indices that must not be edited: if any clip that would
/// move sits on one, the whole op returns
/// [`SplitEditOutcome::Refused`] with `"Unlock the affected tracks before
/// editing."` and `clips` is left completely untouched (atomic — unlike
/// [`split_linked_at`]'s per-member locked skip).
///
/// Returns [`SplitEditOutcome::Extended`] with the final indices of the
/// clips whose facing edge moved, [`SplitEditOutcome::NoOp`] when the cut
/// already sits at `at_sec` (within tolerance, or clamped back onto its
/// face), or [`SplitEditOutcome::Refused`] for no selection
/// (`"Select a clip to extend its edit."`), a stale selection
/// (`"This timeline item is no longer available."`), or a non-finite
/// `at_sec` (`"The playhead position is invalid."`) — the web planner's
/// verbatim strings for each case. The target is clamped by both pieces'
/// minimum-duration floors (see the section docs); no frame snapping is
/// applied (the web extend target is exact). Slice length never changes.
pub fn split_edit_extend_to(
    clips: &mut Vec<TimelineClip>,
    selected: Option<usize>,
    at_sec: f32,
    direction: SplitEditDirection,
    linked: bool,
    locked_tracks: &[usize],
) -> SplitEditOutcome {
    let Some(selected_index) = selected else {
        return SplitEditOutcome::Refused("Select a clip to extend its edit.".to_owned());
    };
    if !at_sec.is_finite() {
        return SplitEditOutcome::Refused("The playhead position is invalid.".to_owned());
    }
    let Some(anchor) = clips.get(selected_index) else {
        return SplitEditOutcome::Refused(
            "This timeline item is no longer available.".to_owned(),
        );
    };
    let target_sec = sanitize_non_negative(at_sec) as f64;
    // Linked expansion (web `getLinkedTimelineSelection` under the
    // linked-selection flag): the selected clip's whole non-empty group,
    // or just itself when unlinked off here / ungrouped — the same
    // expansion [`split_selected_linked`] applies.
    let anchor_group_id = anchor
        .group_id
        .as_deref()
        .filter(|group_id| !group_id.is_empty())
        .map(|group_id| group_id.to_owned());
    let members: Vec<usize> = match (linked, &anchor_group_id) {
        (true, Some(group_id)) => group_clip_indices(clips, group_id),
        _ => vec![selected_index],
    };

    // Plan every member track against the entry geometry first: no clip
    // is mutated until all plans exist and the lock check below passes.
    let mut plans: Vec<SplitEditPlan> = Vec::new();
    for member in members {
        let (outgoing, incoming) = if split_edit_right_edge_is_cut(clips, member, target_sec) {
            (Some(member), split_edit_next_same_track(clips, member))
        } else {
            (split_edit_prev_same_track(clips, member), Some(member))
        };
        let face_sec = match direction {
            SplitEditDirection::J => {
                outgoing.map(|index| edit_clip_span_sec(&clips[index]).1)
            }
            SplitEditDirection::L => {
                incoming.map(|index| edit_clip_span_sec(&clips[index]).0)
            }
        };
        let Some(face_sec) = face_sec else {
            continue;
        };
        let lower_bound_sec = match outgoing {
            Some(index) => {
                let (start_sec, end_sec) = edit_clip_span_sec(&clips[index]);
                start_sec + ripple_trim_min_duration_sec(end_sec - start_sec)
            }
            None => 0.0,
        };
        let upper_bound_sec = match incoming {
            Some(index) => {
                let (start_sec, end_sec) = edit_clip_span_sec(&clips[index]);
                end_sec - ripple_trim_min_duration_sec(end_sec - start_sec)
            }
            None => f64::INFINITY,
        };
        if lower_bound_sec > upper_bound_sec {
            continue;
        }
        let clamped_target_sec = target_sec.clamp(lower_bound_sec, upper_bound_sec);
        if (clamped_target_sec - face_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC {
            continue;
        }
        // Two members of one group can address the same track pair (a
        // group carrying two clips on one track); plan it once.
        if plans
            .iter()
            .any(|plan| plan.outgoing == outgoing && plan.incoming == incoming)
        {
            continue;
        }
        plans.push(SplitEditPlan {
            outgoing,
            incoming,
            target_sec: clamped_target_sec,
        });
    }
    if plans.is_empty() {
        return SplitEditOutcome::NoOp;
    }

    // Atomic lock gate (web `assertTrimmable` throwing before commit):
    // every clip either face move would touch — the moving face and any
    // rolled/fabricated neighbour (same track as its pair, checked here
    // by index regardless) — must sit on an unlocked track.
    for plan in &plans {
        for index in [plan.outgoing, plan.incoming].into_iter().flatten() {
            if locked_tracks.contains(&clips[index].track) {
                return SplitEditOutcome::Refused(
                    "Unlock the affected tracks before editing.".to_owned(),
                );
            }
        }
    }

    // Apply. Each plan's fabrication (split + remove of the intervening
    // piece) is net-zero for slice indices and direct face moves never
    // insert, so the captured indices stay valid across plans.
    let mut indices: Vec<usize> = Vec::new();
    for plan in &plans {
        let target_sec = plan.target_sec;
        match direction {
            SplitEditDirection::J => {
                // J plans are only built when the outgoing face exists.
                let Some(outgoing) = plan.outgoing else {
                    continue;
                };
                let (outgoing_start_sec, outgoing_end_sec) = edit_clip_span_sec(&clips[outgoing]);
                indices.push(outgoing);
                if let Some(incoming) = plan.incoming {
                    let (incoming_start_sec, incoming_end_sec) =
                        edit_clip_span_sec(&clips[incoming]);
                    if target_sec > incoming_start_sec + TOUCHING_AT_TIME_EPS_SEC
                        && target_sec < incoming_end_sec - TOUCHING_AT_TIME_EPS_SEC
                    {
                        // Target strictly inside the neighbour: fabricate
                        // the cut there, then trim the piece between the
                        // old cut and the target away, keeping the
                        // neighbour's identity/label on the survivor.
                        let original_label = clips[incoming].label.clone();
                        if split_one_at_index(clips, incoming, target_sec) {
                            clips.remove(incoming);
                            clips[incoming].label = original_label;
                            indices.push(incoming);
                        } else {
                            clips[incoming].start_sec = clamp_non_negative_to_f32(target_sec);
                            clips[incoming].duration_sec =
                                clamp_non_negative_to_f32(incoming_end_sec - target_sec);
                            indices.push(incoming);
                        }
                    } else if split_edit_pair_adjacent(clips, outgoing, incoming)
                        && target_sec < outgoing_end_sec - TOUCHING_AT_TIME_EPS_SEC
                    {
                        // Adjacent cut rolling earlier: both faces move.
                        clips[incoming].start_sec = clamp_non_negative_to_f32(target_sec);
                        clips[incoming].duration_sec =
                            clamp_non_negative_to_f32(incoming_end_sec - target_sec);
                        indices.push(incoming);
                    }
                    // Otherwise (gap extend/trim, or target on the
                    // neighbour's start): only the outgoing face moves.
                }
                clips[outgoing].duration_sec =
                    clamp_non_negative_to_f32(target_sec - outgoing_start_sec);
            }
            SplitEditDirection::L => {
                // L plans are only built when the incoming face exists.
                let Some(incoming) = plan.incoming else {
                    continue;
                };
                let (incoming_start_sec, incoming_end_sec) = edit_clip_span_sec(&clips[incoming]);
                indices.push(incoming);
                if let Some(outgoing) = plan.outgoing {
                    let (outgoing_start_sec, outgoing_end_sec) =
                        edit_clip_span_sec(&clips[outgoing]);
                    if target_sec < outgoing_end_sec - TOUCHING_AT_TIME_EPS_SEC
                        && target_sec > outgoing_start_sec + TOUCHING_AT_TIME_EPS_SEC
                    {
                        // Target strictly inside the neighbour: fabricate
                        // the cut there, then trim the piece between the
                        // target and the old cut away (the left remnant
                        // already ends at the target).
                        if split_one_at_index(clips, outgoing, target_sec) {
                            clips.remove(outgoing + 1);
                            indices.push(outgoing);
                        } else {
                            clips[outgoing].duration_sec =
                                clamp_non_negative_to_f32(target_sec - outgoing_start_sec);
                            indices.push(outgoing);
                        }
                    } else if split_edit_pair_adjacent(clips, outgoing, incoming)
                        && target_sec > incoming_start_sec + TOUCHING_AT_TIME_EPS_SEC
                    {
                        // Adjacent cut rolling later: both faces move.
                        clips[outgoing].duration_sec =
                            clamp_non_negative_to_f32(target_sec - outgoing_start_sec);
                        indices.push(outgoing);
                    }
                    // Otherwise (gap extend/trim, or target on the
                    // neighbour's end): only the incoming face moves.
                }
                clips[incoming].start_sec = clamp_non_negative_to_f32(target_sec);
                clips[incoming].duration_sec =
                    clamp_non_negative_to_f32(incoming_end_sec - target_sec);
            }
        }
    }
    indices.sort_unstable();
    indices.dedup();
    if indices.is_empty() {
        SplitEditOutcome::NoOp
    } else {
        SplitEditOutcome::Extended { indices }
    }
}

// ---------------------------------------------------------------------------
// T3031 (Hybrid-A per ci-logs/T3022-altjl-decision.md §5.1): fixed-frame
// J/L split-edit cuts on Alt+J/Alt+L
// ---------------------------------------------------------------------------
//
// Web semantics (`makeSplitEdit` in `split-edit-commands.ts:124-146`,
// planner `planSplitEdit` in `packages/core/src/editing/split-edit.ts:
// 480-517`): the *audio* side's cut is placed a fixed frame count
// (`frames`, default [`DEFAULT_SPLIT_EDIT_FRAMES`]) **before** (J-cut,
// audio leads) or **after** (L-cut, audio trails) the reference (first
// non-audio member's) cut edge, converted at the project frame rate and
// never snapped to the frame grid. The offset is re-measured from the
// reference edge on every press, so a repeat press at the target is a
// no-op (idempotent) and J↔L switches re-measure instead of
// accumulating. Linked video+audio is mandatory: the op refuses
// verbatim (`"A split edit needs linked video and audio clips.
// Separate the audio first."`) unless the selected clip's group holds
// both an audio member and a non-audio reference. Parent rulings for
// this slice: D1 — the linked-selection toggle is **not** consulted
// (web parity; `makeSplitEdit` never reads it — group membership alone
// defines the members); D2 — side-filtered `E` stays deferred (the
// plain-`E` extend path is unfiltered, exactly like the pre-T3031
// `Alt+J`/`Alt+L` extend); the gap rules below deliberately differ
// from [`split_edit_extend_to`]'s retained D3 fabrication: a cut that
// would cross a gap instead **clamps at the gap wall** (web
// `resolveMove` gap walls), never fabricates a cut in the neighbour.
//
// Native limitations carried over from the T2570 docs: a `TimelineClip`
// has no source in/out points or fps, so there is no source-handle
// clamp (the typed write-back re-derives source-out per T2806) and
// speed-ramped/frozen clips are not refused (the mirror has no
// ramp/freeze fields; ignored in v1 exactly like the extend op).
// Minimum length reuses [`ripple_trim_min_duration_sec`]; slice length
// and clip labels are preserved (web `moveEdge` identity).

/// Default J/L-cut length in frames (web
/// `packages/core/src/editing/split-edit.ts:34`).
pub const DEFAULT_SPLIT_EDIT_FRAMES: u32 = 12;

/// Smallest J/L-cut length in frames (web store clamp `1..=300`,
/// `editor-workspace-store.ts:167-169`).
pub const MIN_SPLIT_EDIT_FRAMES: u32 = 1;

/// Largest J/L-cut length in frames (web store clamp `1..=300`).
pub const MAX_SPLIT_EDIT_FRAMES: u32 = 300;

/// Which fixed-frame split-edit cut [`split_edit_cut_offset`] makes
/// (T3031): `J` places the audio cut `frames` **before** the reference
/// cut (audio leads), `L` places it `frames` **after** (audio trails).
/// Deliberately not [`SplitEditDirection`] — that enum names an extend
/// face (outgoing/incoming); this one names which side leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitEditCutKind {
    /// Audio leads: target is the reference edge minus the offset.
    J,
    /// Audio trails: target is the reference edge plus the offset.
    L,
}

/// Outcome of [`split_edit_cut_offset`] (T3031): the audio (plus any
/// rolled same-track neighbour) indices that moved, an atomic
/// web-verbatim refusal, or a genuine no-op (every audio edge already
/// sits at the target within tolerance, or clamped back onto its
/// current face by the gap wall / minimum-length floor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitEditCutOutcome {
    /// The cut landed: final slice indices of every clip whose facing
    /// edge changed (audio members and, where rolled, their adjacent
    /// same-track neighbours), sorted ascending and de-duplicated.
    /// Slice length never changes.
    Cut {
        /// Final slice indices of the clips that moved.
        indices: Vec<usize>,
    },
    /// Nothing was mutated: no selection, stale selection, no linked
    /// video+audio pair, or a clip that would move sits on a locked
    /// track. The message is the web planner's/commands' verbatim
    /// refusal for the corresponding case.
    Refused(String),
    /// Nothing was mutated because every audio member's cut already
    /// sits at the (clamped) target within
    /// [`TOUCHING_AT_TIME_EPS_SEC`].
    NoOp,
}

/// One audio track's planned J/L-cut move (T3031, private): the cut
/// pair on that track (`SplitEditDirection`-style outgoing/incoming),
/// whether an adjacent neighbour rolls with the audio face, and the
/// clamped target time the audio face lands on.
struct SplitEditCutPlan {
    outgoing: Option<usize>,
    incoming: Option<usize>,
    roll_neighbour: bool,
    target_sec: f64,
}

/// Make a fixed-frame J/L split-edit cut (T3031 Hybrid-A; see the
/// T3031 section docs for the full web mapping): move each linked
/// **audio** member's cut edge to the reference (first non-audio
/// member's) same-named edge time ± `frames / frame_rate` seconds
/// (`J` −, `L` +), exactly, with no frame snapping. The reference side
/// never moves.
///
/// `selected` is the positional selection used by `timeline.rs` (an
/// index into `clips`). Members are the selected clip's whole
/// [`group_clip_indices`] group **regardless of any linked-selection
/// toggle** (D1, web parity), or just the selected clip when
/// ungrouped. `audio_tracks` is the caller-derived set of track
/// indices that are audio (`TimelineClip.track` row indices; the app
/// derives it from the typed project with a `clip_media` fallback —
/// see `app.rs`). `playhead_sec` is the edge-selection fallback only
/// (touching edge wins, else nearest, ties right — the same-named edge
/// then applies to reference and moving members alike); it is never
/// the target. A non-finite or `<= 0` `frame_rate` falls back to
/// `30.0` (web `frameRateOf`), and a negative/non-finite
/// `playhead_sec` sanitizes to `0.0` like the neighbouring ops.
/// `frames` is taken as given (the app clamps it to
/// `1..=300` — [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]).
///
/// Geometry per audio member: an adjacent same-track neighbour rolls
/// its facing edge with the audio edge; across a gap only the audio
/// face moves, clamped at the gap wall (the next/prev same-track
/// start/end, or `0.0`) — no fabrication. Targets are also clamped by
/// both pieces' minimum-duration floors. All plans are computed and
/// lock-validated before any mutation: a moving or rolled clip on a
/// `locked_tracks` track refuses the whole op atomically with
/// `"Unlock the affected tracks before editing."`.
///
/// Returns [`SplitEditCutOutcome::Cut`] with the moved indices,
/// [`SplitEditCutOutcome::NoOp`] when every audio edge already sits at
/// the target (the idempotency mechanism), or
/// [`SplitEditCutOutcome::Refused`] for no selection (`"Select a clip
/// at the cut first."`), a stale selection (`"This timeline item is
/// no longer available."`), a missing linked partner (`"A split edit
/// needs linked video and audio clips. Separate the audio first."`),
/// or a locked track — the web verbatim strings for each case.
pub fn split_edit_cut_offset(
    clips: &mut Vec<TimelineClip>,
    selected: Option<usize>,
    playhead_sec: f32,
    kind: SplitEditCutKind,
    frames: u32,
    frame_rate: f64,
    audio_tracks: &[usize],
    locked_tracks: &[usize],
) -> SplitEditCutOutcome {
    let Some(selected_index) = selected else {
        return SplitEditCutOutcome::Refused("Select a clip at the cut first.".to_owned());
    };
    let Some(anchor) = clips.get(selected_index) else {
        return SplitEditCutOutcome::Refused(
            "This timeline item is no longer available.".to_owned(),
        );
    };
    // D1 (web parity): group membership alone defines the members —
    // the linked-selection toggle is never consulted here.
    let members: Vec<usize> = match anchor
        .group_id
        .as_deref()
        .filter(|group_id| !group_id.is_empty())
    {
        Some(group_id) => group_clip_indices(clips, group_id),
        None => vec![selected_index],
    };
    let moving: Vec<usize> = members
        .iter()
        .copied()
        .filter(|&index| audio_tracks.contains(&clips[index].track))
        .collect();
    let reference = members
        .iter()
        .copied()
        .find(|&index| !audio_tracks.contains(&clips[index].track));
    let (moving, reference) = match (moving.is_empty(), reference) {
        (false, Some(reference)) => (moving, reference),
        _ => {
            return SplitEditCutOutcome::Refused(
                "A split edit needs linked video and audio clips. Separate the audio first."
                    .to_owned(),
            )
        }
    };

    // Edge (`pickCutEdge` on the selected member; the same-named edge
    // applies to the reference and every moving member) and target
    // (reference edge ± fixed frame offset, exact).
    let playhead_sec = sanitize_non_negative(playhead_sec) as f64;
    let right_edge = split_edit_right_edge_is_cut(clips, selected_index, playhead_sec);
    let (reference_start_sec, reference_end_sec) = edit_clip_span_sec(&clips[reference]);
    let reference_edge_sec = if right_edge {
        reference_end_sec
    } else {
        reference_start_sec
    };
    let frame_rate = if frame_rate.is_finite() && frame_rate > 0.0 {
        frame_rate
    } else {
        30.0
    };
    let offset_sec = f64::from(frames) / frame_rate;
    let desired_target_sec = match kind {
        SplitEditCutKind::J => reference_edge_sec - offset_sec,
        SplitEditCutKind::L => reference_edge_sec + offset_sec,
    };

    // Plan every audio member against the entry geometry first: no
    // clip is mutated until all plans exist and the lock check passes.
    let mut plans: Vec<SplitEditCutPlan> = Vec::new();
    for &audio in &moving {
        let (audio_start_sec, audio_end_sec) = edit_clip_span_sec(&clips[audio]);
        let (outgoing, incoming, face_sec, lower_bound_sec, upper_bound_sec, roll_neighbour) =
            if right_edge {
                let incoming = split_edit_next_same_track(clips, audio);
                let roll_neighbour = incoming
                    .is_some_and(|index| split_edit_pair_adjacent(clips, audio, index));
                let lower_bound_sec = audio_start_sec
                    + ripple_trim_min_duration_sec(audio_end_sec - audio_start_sec);
                let upper_bound_sec = match incoming {
                    // Adjacent: the rolled neighbour's minimum-duration
                    // floor bounds the shared cut.
                    Some(index) if roll_neighbour => {
                        let (start_sec, end_sec) = edit_clip_span_sec(&clips[index]);
                        end_sec - ripple_trim_min_duration_sec(end_sec - start_sec)
                    }
                    // Gap: the wall is the neighbour's start — clamp
                    // there, never fabricate a cut across the gap.
                    Some(index) => edit_clip_span_sec(&clips[index]).0,
                    None => f64::INFINITY,
                };
                (
                    Some(audio),
                    incoming,
                    audio_end_sec,
                    lower_bound_sec,
                    upper_bound_sec,
                    roll_neighbour,
                )
            } else {
                let outgoing = split_edit_prev_same_track(clips, audio);
                let roll_neighbour = outgoing
                    .is_some_and(|index| split_edit_pair_adjacent(clips, index, audio));
                let upper_bound_sec = audio_end_sec
                    - ripple_trim_min_duration_sec(audio_end_sec - audio_start_sec);
                let lower_bound_sec = match outgoing {
                    Some(index) if roll_neighbour => {
                        let (start_sec, end_sec) = edit_clip_span_sec(&clips[index]);
                        start_sec + ripple_trim_min_duration_sec(end_sec - start_sec)
                    }
                    // Gap: the wall is the neighbour's end; with no
                    // neighbour the timeline start bounds the face.
                    Some(index) => edit_clip_span_sec(&clips[index]).1,
                    None => 0.0,
                };
                (
                    outgoing,
                    Some(audio),
                    audio_start_sec,
                    lower_bound_sec,
                    upper_bound_sec,
                    roll_neighbour,
                )
            };
        if lower_bound_sec > upper_bound_sec {
            continue;
        }
        let target_sec = desired_target_sec.clamp(lower_bound_sec, upper_bound_sec);
        // Idempotency: an audio edge already at the (clamped) target
        // contributes nothing; every member skipped is a NoOp.
        if (target_sec - face_sec).abs() <= TOUCHING_AT_TIME_EPS_SEC {
            continue;
        }
        // Two audio members can address the same track pair; plan once.
        if plans
            .iter()
            .any(|plan| plan.outgoing == outgoing && plan.incoming == incoming)
        {
            continue;
        }
        plans.push(SplitEditCutPlan {
            outgoing,
            incoming,
            roll_neighbour,
            target_sec,
        });
    }
    if plans.is_empty() {
        return SplitEditCutOutcome::NoOp;
    }

    // Atomic lock gate before any mutation: every clip a face move
    // would touch — the moving audio face and any rolled neighbour
    // (same track as its pair, checked here by index regardless) —
    // must sit on an unlocked track.
    for plan in &plans {
        for index in [plan.outgoing, plan.incoming].into_iter().flatten() {
            if locked_tracks.contains(&clips[index].track) {
                return SplitEditCutOutcome::Refused(
                    "Unlock the affected tracks before editing.".to_owned(),
                );
            }
        }
    }

    // Apply. The cut never inserts or removes a clip, so the planned
    // indices stay valid across plans and the slice length is
    // preserved; only the moving audio face and any rolled neighbour
    // facing edge change.
    let mut indices: Vec<usize> = Vec::new();
    for plan in &plans {
        let target_sec = plan.target_sec;
        if right_edge {
            // The audio member is the outgoing clip; its end lands on
            // the target and an adjacent incoming neighbour rolls.
            if let Some(outgoing) = plan.outgoing {
                let (outgoing_start_sec, _) = edit_clip_span_sec(&clips[outgoing]);
                if plan.roll_neighbour {
                    if let Some(incoming) = plan.incoming {
                        let (_, incoming_end_sec) = edit_clip_span_sec(&clips[incoming]);
                        clips[incoming].start_sec = clamp_non_negative_to_f32(target_sec);
                        clips[incoming].duration_sec =
                            clamp_non_negative_to_f32(incoming_end_sec - target_sec);
                        indices.push(incoming);
                    }
                }
                clips[outgoing].duration_sec =
                    clamp_non_negative_to_f32(target_sec - outgoing_start_sec);
                indices.push(outgoing);
            }
        } else {
            // The audio member is the incoming clip; its start lands
            // on the target and an adjacent outgoing neighbour rolls.
            if let Some(incoming) = plan.incoming {
                let (_, incoming_end_sec) = edit_clip_span_sec(&clips[incoming]);
                if plan.roll_neighbour {
                    if let Some(outgoing) = plan.outgoing {
                        let (outgoing_start_sec, _) = edit_clip_span_sec(&clips[outgoing]);
                        clips[outgoing].duration_sec =
                            clamp_non_negative_to_f32(target_sec - outgoing_start_sec);
                        indices.push(outgoing);
                    }
                }
                clips[incoming].start_sec = clamp_non_negative_to_f32(target_sec);
                clips[incoming].duration_sec =
                    clamp_non_negative_to_f32(incoming_end_sec - target_sec);
                indices.push(incoming);
            }
        }
    }
    indices.sort_unstable();
    indices.dedup();
    if indices.is_empty() {
        SplitEditCutOutcome::NoOp
    } else {
        SplitEditCutOutcome::Cut { indices }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::HistoryEntry;
    use egui::Color32;

    fn clip(start_sec: f32, duration_sec: f32, speed_rate: f32) -> TimelineClip {
        TimelineClip::new(
            0,
            start_sec,
            duration_sec,
            "clip",
            Color32::from_rgb(80, 140, 220),
        )
        .with_speed_rate(speed_rate)
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    // --- stretched_duration -----------------------------------------------

    #[test]
    fn stretched_duration_doubling_rate_halves_duration() {
        approx(stretched_duration(10.0, 1.0, 2.0), 5.0);
        approx(stretched_duration(10.0, 1.0, 4.0), 2.5);
        approx(stretched_duration(10.0, 1.0, 0.5), 20.0);
        approx(stretched_duration(10.0, 1.0, 1.5), 6.666_667);
    }

    #[test]
    fn stretched_duration_slowdown_quadruples_relative_duration() {
        // A clip occupying 5s at 2x holds 10s of source; at 0.5x
        // it occupies 20s — four times its *previous* duration.
        approx(stretched_duration(5.0, 2.0, 0.5), 20.0);
        approx(stretched_duration(10.0, 2.0, 0.5), 40.0);
        // Same rate on both sides is the identity.
        approx(stretched_duration(10.0, 1.0, 1.0), 10.0);
        approx(stretched_duration(10.0, 2.0, 2.0), 10.0);
        approx(stretched_duration(7.5, 0.5, 0.5), 7.5);
        // Source length (duration * rate) is preserved.
        let stretched = stretched_duration(6.0, 1.5, 0.75);
        approx(stretched, 12.0);
        approx(stretched * 0.75, 6.0 * 1.5);
    }

    #[test]
    fn stretched_duration_clamps_both_rates() {
        // New rate 100 clamps to 4x: 10s at 1x becomes 2.5s.
        approx(stretched_duration(10.0, 1.0, 100.0), 2.5);
        // Old rate 100 clamps to 4x: 10s of timeline at "100x"
        // is 40s of source, so at 1x it stretches to 40s.
        approx(stretched_duration(10.0, 100.0, 1.0), 40.0);
        // Rates below the floor clamp to 0.1x on either side.
        approx(stretched_duration(10.0, 1.0, 0.0), 100.0);
        approx(stretched_duration(10.0, 0.0, 1.0), 1.0);
        approx(stretched_duration(10.0, -3.0, 1.0), 1.0);
    }

    #[test]
    fn stretched_duration_non_finite_rates_fall_back_to_normal_speed() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            // Non-finite new rate -> 1.0x (duration unchanged
            // when the old rate is also 1x).
            approx(stretched_duration(10.0, 1.0, bad), 10.0);
            // Non-finite old rate -> 1.0x.
            approx(stretched_duration(10.0, bad, 2.0), 5.0);
            approx(stretched_duration(10.0, bad, bad), 10.0);
        }
    }

    #[test]
    fn stretched_duration_bad_duration_is_zero_and_overflow_is_capped() {
        assert_eq!(stretched_duration(0.0, 1.0, 2.0), 0.0);
        assert_eq!(stretched_duration(-5.0, 1.0, 2.0), 0.0);
        assert_eq!(stretched_duration(f32::NAN, 1.0, 2.0), 0.0);
        assert_eq!(stretched_duration(f32::INFINITY, 1.0, 2.0), 0.0);
        // A finite result too large for f32 caps at f32::MAX
        // instead of becoming infinite.
        let capped = stretched_duration(f32::MAX, 4.0, 0.1);
        assert_eq!(capped, f32::MAX);
        assert!(capped.is_finite());
    }

    // --- nudge_clip ---------------------------------------------------------

    #[test]
    fn nudge_moves_start_positive_and_negative() {
        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        assert!(nudge_clip(&mut clips, 0, 1.5));
        approx(clips[0].start_sec, 3.5);
        assert!(nudge_clip(&mut clips, 0, -0.5));
        approx(clips[0].start_sec, 3.0);
        // Only start_sec changed.
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[0].track, 0);
        assert_eq!(clips[0].speed_rate, 1.0);
    }

    #[test]
    fn nudge_clamps_at_zero() {
        let mut clips = vec![clip(1.0, 4.0, 1.0)];
        assert!(nudge_clip(&mut clips, 0, -5.0));
        assert_eq!(clips[0].start_sec, 0.0);
        // Landing exactly on zero is not clamped away.
        let mut clips = vec![clip(1.0, 4.0, 1.0)];
        assert!(nudge_clip(&mut clips, 0, -1.0));
        assert_eq!(clips[0].start_sec, 0.0);
        // Already at zero, nudging left stays at zero (still true).
        assert!(nudge_clip(&mut clips, 0, -1.0));
        assert_eq!(clips[0].start_sec, 0.0);
    }

    #[test]
    fn nudge_zero_delta_is_true_no_op() {
        let mut clips = vec![clip(2.0, 4.0, 2.0)];
        let before = clips.clone();
        assert!(nudge_clip(&mut clips, 0, 0.0));
        assert_eq!(clips, before);
        assert!(nudge_clip(&mut clips, 0, -0.0));
        assert_eq!(clips, before);
        // "No-op" is verbatim: even an unsanitised stored start
        // is left exactly as-is by a zero delta.
        clips[0].start_sec = f32::NAN;
        assert!(nudge_clip(&mut clips, 0, 0.0));
        assert!(clips[0].start_sec.is_nan());
    }

    #[test]
    fn nudge_bad_index_is_false_and_untouched() {
        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        let before = clips.clone();
        assert!(!nudge_clip(&mut clips, 1, 1.0));
        assert!(!nudge_clip(&mut clips, usize::MAX, -1.0));
        assert_eq!(clips, before);
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!nudge_clip(&mut empty, 0, 1.0));
    }

    #[test]
    fn nudge_non_finite_delta_is_false_and_untouched() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![clip(2.0, 4.0, 1.0)];
            let before = clips.clone();
            assert!(!nudge_clip(&mut clips, 0, bad), "delta {bad}");
            assert_eq!(clips, before, "delta {bad}");
        }
    }

    #[test]
    fn nudge_sanitizes_stored_start_for_non_zero_delta() {
        // Direct field writes bypass TimelineClip::new's
        // sanitizing; a real nudge treats them as 0.0.
        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        clips[0].start_sec = f32::NAN;
        assert!(nudge_clip(&mut clips, 0, 1.0));
        approx(clips[0].start_sec, 1.0);

        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        clips[0].start_sec = -3.0;
        assert!(nudge_clip(&mut clips, 0, 1.0));
        approx(clips[0].start_sec, 1.0);

        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        clips[0].start_sec = f32::INFINITY;
        assert!(nudge_clip(&mut clips, 0, -1.0));
        assert_eq!(clips[0].start_sec, 0.0);
    }

    #[test]
    fn nudge_only_moves_addressed_clip() {
        let mut clips = vec![clip(0.0, 2.0, 1.0), clip(3.0, 2.0, 1.0)];
        let other = clips[0].clone();
        assert!(nudge_clip(&mut clips, 1, 0.25));
        approx(clips[1].start_sec, 3.25);
        assert_eq!(clips[0], other);
    }

    // --- nudge_selected -----------------------------------------------------

    #[test]
    fn nudge_selected_none_is_false_no_op() {
        let mut clips = vec![clip(2.0, 4.0, 1.0)];
        let before = clips.clone();
        assert!(!nudge_selected(&mut clips, None, 1.0));
        assert!(!nudge_selected(&mut clips, None, 0.0));
        assert!(!nudge_selected(&mut clips, None, f32::NAN));
        assert_eq!(clips, before);
    }

    #[test]
    fn nudge_selected_delegates_to_clip() {
        let mut clips = vec![clip(0.0, 2.0, 1.0), clip(3.0, 2.0, 1.0)];
        assert!(nudge_selected(&mut clips, Some(1), -1.0));
        approx(clips[1].start_sec, 2.0);
        approx(clips[0].start_sec, 0.0);
        // Zero delta on a valid selection is the true no-op.
        assert!(nudge_selected(&mut clips, Some(1), 0.0));
        approx(clips[1].start_sec, 2.0);
        // Bad index / bad delta stay false through the delegate.
        assert!(!nudge_selected(&mut clips, Some(9), 1.0));
        assert!(!nudge_selected(&mut clips, Some(0), f32::INFINITY));
        approx(clips[0].start_sec, 0.0);
    }

    // --- rate_stretch_clip ---------------------------------------------------

    #[test]
    fn rate_stretch_to_double_speed_halves_duration() {
        let mut clips = vec![clip(2.0, 10.0, 1.0)];
        assert!(rate_stretch_clip(&mut clips, 0, 2.0));
        approx(clips[0].duration_sec, 5.0);
        assert_eq!(clips[0].speed_rate, 2.0);
        // Start is the anchor; source length preserved (10s).
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec * clips[0].speed_rate, 10.0);
    }

    #[test]
    fn rate_stretch_from_double_to_half_speed_quadruples_duration() {
        // 5s at 2x = 10s of source; at 0.5x it occupies 20s.
        let mut clips = vec![clip(0.0, 5.0, 2.0)];
        assert!(rate_stretch_clip(&mut clips, 0, 0.5));
        approx(clips[0].duration_sec, 20.0);
        assert_eq!(clips[0].speed_rate, 0.5);
        approx(clips[0].duration_sec * clips[0].speed_rate, 10.0);
    }

    #[test]
    fn rate_stretch_same_rate_is_identity() {
        let mut clips = vec![clip(1.0, 10.0, 2.0)];
        assert!(rate_stretch_clip(&mut clips, 0, 2.0));
        approx(clips[0].duration_sec, 10.0);
        assert_eq!(clips[0].speed_rate, 2.0);
        approx(clips[0].start_sec, 1.0);
    }

    #[test]
    fn rate_stretch_clamps_rate_into_range() {
        // 100 clamps to the 4x maximum.
        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        assert!(rate_stretch_clip(&mut clips, 0, 100.0));
        assert_eq!(clips[0].speed_rate, 4.0);
        approx(clips[0].duration_sec, 2.5);

        // 0 clamps to the 0.1x minimum.
        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        assert!(rate_stretch_clip(&mut clips, 0, 0.0));
        assert_eq!(clips[0].speed_rate, 0.1);
        approx(clips[0].duration_sec, 100.0);
    }

    #[test]
    fn rate_stretch_non_finite_new_rate_becomes_normal_speed() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            // 5s at 2x stretched to a non-finite rate -> 1.0x:
            // the full 10s of source at normal speed.
            let mut clips = vec![clip(0.0, 5.0, 2.0)];
            assert!(rate_stretch_clip(&mut clips, 0, bad), "rate {bad}");
            assert_eq!(clips[0].speed_rate, 1.0, "rate {bad}");
            approx(clips[0].duration_sec, 10.0);
        }
    }

    #[test]
    fn rate_stretch_uses_sanitized_old_rate() {
        // Direct field writes bypass with_speed_rate's clamping;
        // the old rate is still read clamped/sanitized.
        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        clips[0].speed_rate = 100.0; // behaves as 4x
        assert!(rate_stretch_clip(&mut clips, 0, 1.0));
        approx(clips[0].duration_sec, 40.0);
        assert_eq!(clips[0].speed_rate, 1.0);

        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        clips[0].speed_rate = f32::NAN; // behaves as 1x
        assert!(rate_stretch_clip(&mut clips, 0, 2.0));
        approx(clips[0].duration_sec, 5.0);
        assert_eq!(clips[0].speed_rate, 2.0);

        // A broken stored duration counts as 0 and stays 0,
        // while the rate is still applied.
        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        clips[0].duration_sec = f32::NAN;
        assert!(rate_stretch_clip(&mut clips, 0, 2.0));
        assert_eq!(clips[0].duration_sec, 0.0);
        assert_eq!(clips[0].speed_rate, 2.0);
    }

    #[test]
    fn rate_stretch_bad_index_is_false_and_untouched() {
        let mut clips = vec![clip(0.0, 10.0, 1.0), clip(12.0, 3.0, 2.0)];
        let before = clips.clone();
        assert!(!rate_stretch_clip(&mut clips, 2, 2.0));
        assert!(!rate_stretch_clip(&mut clips, usize::MAX, 0.5));
        assert_eq!(clips, before);
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!rate_stretch_clip(&mut empty, 0, 2.0));
    }

    #[test]
    fn rate_stretch_only_changes_addressed_clip() {
        let mut clips = vec![clip(0.0, 10.0, 1.0), clip(12.0, 3.0, 2.0)];
        let other = clips[0].clone();
        assert!(rate_stretch_clip(&mut clips, 1, 1.0));
        // 3s at 2x -> 6s at 1x; the neighbour is untouched
        // (no ripple in this kernel).
        approx(clips[1].duration_sec, 6.0);
        assert_eq!(clips[1].speed_rate, 1.0);
        approx(clips[1].start_sec, 12.0);
        assert_eq!(clips[0], other);
    }

    // --- rate_stretch_selected ----------------------------------------------

    #[test]
    fn rate_stretch_selected_none_is_false_no_op() {
        let mut clips = vec![clip(0.0, 10.0, 1.0)];
        let before = clips.clone();
        assert!(!rate_stretch_selected(&mut clips, None, 2.0));
        assert!(!rate_stretch_selected(&mut clips, None, f64::NAN));
        assert_eq!(clips, before);
    }

    #[test]
    fn rate_stretch_selected_delegates_to_clip() {
        let mut clips = vec![clip(0.0, 10.0, 1.0), clip(12.0, 5.0, 2.0)];
        assert!(rate_stretch_selected(&mut clips, Some(1), 0.5));
        approx(clips[1].duration_sec, 20.0);
        assert_eq!(clips[1].speed_rate, 0.5);
        approx(clips[0].duration_sec, 10.0);
        assert_eq!(clips[0].speed_rate, 1.0);

        // Non-finite rate through the delegate -> 1.0x.
        assert!(rate_stretch_selected(&mut clips, Some(0), f64::INFINITY));
        assert_eq!(clips[0].speed_rate, 1.0);
        approx(clips[0].duration_sec, 10.0);

        // Bad index stays false and untouched.
        let before = clips.clone();
        assert!(!rate_stretch_selected(&mut clips, Some(7), 2.0));
        assert_eq!(clips, before);
    }

    // --- T670: roll / slip / slide -----------------------------------------

    fn clip_on(track: usize, start_sec: f32, duration_sec: f32) -> TimelineClip {
        let mut value = clip(start_sec, duration_sec, 1.0);
        value.track = track;
        value
    }

    // --- roll_clip / roll_selected ------------------------------------------

    #[test]
    fn roll_clip_moves_shared_edge_both_ways_and_preserves_outer_span() {
        // P 0..2, L 2..6, R 6..9, S 9..12 on track 0.
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 2.0, 4.0),
            clip_on(0, 6.0, 3.0),
            clip_on(0, 9.0, 3.0),
        ];
        let preceding = clips[0].clone();
        let trailing = clips[3].clone();
        assert!(roll_clip(&mut clips, 1, 1.5));
        approx(clips[1].duration_sec, 5.5);
        approx(clips[2].start_sec, 7.5);
        approx(clips[2].duration_sec, 1.5);
        approx(clips[2].end_sec(), 9.0);
        // Clips outside the rolled pair are untouched.
        assert_eq!(clips[0], preceding);
        assert_eq!(clips[3], trailing);

        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        assert!(roll_clip(&mut clips, 0, -1.0));
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 4.0);
        approx(clips[1].end_sec(), 7.0);
    }

    #[test]
    fn roll_clip_clamps_to_trim_floors_and_zero_delta_is_true() {
        // Right floor bounds a rightward roll: applied = 3 - 0.1 = 2.9.
        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        assert!(roll_clip(&mut clips, 0, 100.0));
        approx(clips[0].duration_sec, 6.9);
        approx(clips[1].start_sec, 6.9);
        approx(clips[1].duration_sec, 0.1);

        // Left floor bounds a leftward roll: applied = -(4 - 0.1) = -3.9.
        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        assert!(roll_clip(&mut clips, 0, -100.0));
        approx(clips[0].duration_sec, 0.1);
        approx(clips[1].start_sec, 0.1);
        approx(clips[1].duration_sec, 6.9);

        // Zero delta on a valid pair applies and returns true.
        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        let before = clips.clone();
        assert!(roll_clip(&mut clips, 0, 0.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn roll_clip_false_on_bad_index_no_pair_gap_or_cross_track() {
        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        let before = clips.clone();
        assert!(!roll_clip(&mut clips, 2, 1.0));
        assert!(!roll_clip(&mut clips, usize::MAX, 1.0));
        assert_eq!(clips, before);

        let mut lone = vec![clip_on(0, 0.0, 2.0)];
        assert!(!roll_clip(&mut lone, 0, 1.0));

        // A gap at the cut is not a shared edge.
        let mut gapped = vec![clip_on(0, 0.0, 2.0), clip_on(0, 3.0, 2.0)];
        let before = gapped.clone();
        assert!(!roll_clip(&mut gapped, 0, 1.0));
        assert_eq!(gapped, before);

        // A touching clip on another track does not count.
        let mut cross_track = vec![clip_on(0, 0.0, 2.0), clip_on(1, 2.0, 2.0)];
        assert!(!roll_clip(&mut cross_track, 0, 1.0));

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!roll_clip(&mut empty, 0, 1.0));
    }

    #[test]
    fn roll_clip_non_finite_delta_is_false_and_untouched() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
            let before = clips.clone();
            assert!(!roll_clip(&mut clips, 0, bad), "delta {bad}");
            assert_eq!(clips, before, "delta {bad}");
        }
    }

    #[test]
    fn roll_selected_none_is_false_and_delegates_to_left_clip() {
        let mut clips = vec![clip_on(0, 0.0, 4.0), clip_on(0, 4.0, 3.0)];
        let before = clips.clone();
        assert!(!roll_selected(&mut clips, None, 1.0));
        assert_eq!(clips, before);

        assert!(roll_selected(&mut clips, Some(0), 1.0));
        approx(clips[0].duration_sec, 5.0);
        approx(clips[1].start_sec, 5.0);

        // Selection is the left clip: selecting the right clip (no
        // following pair) is false, as is a bad index.
        let before = clips.clone();
        assert!(!roll_selected(&mut clips, Some(1), 1.0));
        assert!(!roll_selected(&mut clips, Some(9), 1.0));
        assert_eq!(clips, before);
    }

    // --- slip_clip / slip_selected --------------------------------------------

    #[test]
    fn slip_clip_moves_offset_only_and_leaves_every_clip_untouched() {
        let mut clips = vec![clip_on(0, 2.0, 3.0), clip_on(1, 2.0, 3.0)];
        let before = clips.clone();
        let mut slip = SlipState::default();
        assert!(slip_clip(&mut clips, 0, &mut slip, 2.0, 5.0, 5.0));
        approx(slip.offset_sec, 2.0);
        // Start/duration neutral by construction: no clip changed,
        // on this track or any other.
        assert_eq!(clips, before);
        // The offset applies equally to both base source points.
        approx(slip.source_in_sec(10.0), 12.0);
        approx(slip.source_out_sec(13.0), 15.0);

        // Slipping back earlier than the base window.
        assert!(slip_clip(&mut clips, 0, &mut slip, -3.0, 5.0, 5.0));
        approx(slip.offset_sec, -1.0);
        assert_eq!(clips, before);
    }

    #[test]
    fn slip_clip_clamps_to_headrooms() {
        let mut clips = vec![clip_on(0, 0.0, 3.0)];
        let mut slip = SlipState::new(2.0);
        assert!(slip_clip(&mut clips, 0, &mut slip, 100.0, 5.0, 3.0));
        approx(slip.offset_sec, 3.0);
        assert!(slip_clip(&mut clips, 0, &mut slip, -100.0, 5.0, 3.0));
        approx(slip.offset_sec, -5.0);

        // Infinite headroom is unbounded; invalid headrooms are zero room.
        let mut slip = SlipState::new(2.0);
        assert!(slip_clip(&mut clips, 0, &mut slip, 1000.0, f32::INFINITY, f32::INFINITY));
        approx(slip.offset_sec, 1002.0);
        let mut slip = SlipState::default();
        assert!(slip_clip(&mut clips, 0, &mut slip, 1.0, f32::NAN, -1.0));
        approx(slip.offset_sec, 0.0);

        // Zero delta still re-clamps an out-of-range stored offset.
        let mut slip = SlipState::new(10.0);
        assert!(slip_clip(&mut clips, 0, &mut slip, 0.0, 5.0, 3.0));
        approx(slip.offset_sec, 3.0);
    }

    #[test]
    fn slip_clip_false_on_bad_index_or_non_finite_and_untouched() {
        let mut clips = vec![clip_on(0, 0.0, 3.0)];
        let before = clips.clone();
        let mut slip = SlipState::new(1.5);
        assert!(!slip_clip(&mut clips, 9, &mut slip, 1.0, 5.0, 5.0));
        assert!(!slip_clip(&mut clips, usize::MAX, &mut slip, 1.0, 5.0, 5.0));
        approx(slip.offset_sec, 1.5);
        assert_eq!(clips, before);

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!slip_clip(&mut empty, 0, &mut slip, 1.0, 5.0, 5.0));
        approx(slip.offset_sec, 1.5);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!slip_clip(&mut clips, 0, &mut slip, bad, 5.0, 5.0), "delta {bad}");
            approx(slip.offset_sec, 1.5);
            assert_eq!(clips, before, "delta {bad}");
        }
    }

    #[test]
    fn slip_selected_none_is_false_and_delegates() {
        let mut clips = vec![clip_on(0, 0.0, 3.0), clip_on(0, 3.0, 2.0)];
        let before = clips.clone();
        let mut slip = SlipState::new(1.0);
        assert!(!slip_selected(&mut clips, None, &mut slip, 1.0, 5.0, 5.0));
        approx(slip.offset_sec, 1.0);
        assert_eq!(clips, before);

        assert!(slip_selected(&mut clips, Some(1), &mut slip, 1.0, 5.0, 5.0));
        approx(slip.offset_sec, 2.0);
        assert_eq!(clips, before);

        assert!(!slip_selected(&mut clips, Some(9), &mut slip, 1.0, 5.0, 5.0));
        approx(slip.offset_sec, 2.0);
    }

    // --- slip_clip_bounded -----------------------------------------------------

    #[test]
    fn slip_clip_bounded_clamps_at_both_source_ends() {
        // Clip 0 spans 3s of source; source is 10s, so the offset
        // range is [0, 10 - 3] at any current offset.
        let clips = vec![clip(0.0, 3.0, 1.0), clip(10.0, 9.0, 1.0)];
        let before = clips.clone();
        let mut slip = SlipState::default();
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 2.0, 10.0));
        approx(slip.offset_sec, 2.0);
        // Forward bound: out-point reaches the source limit exactly.
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 100.0, 10.0));
        approx(slip.offset_sec, 7.0);
        approx(slip.source_in_sec(0.0), 7.0);
        approx(slip.source_out_sec(3.0), 10.0);
        // Backward bound: in-point stops at the source head, not
        // below it, however far the current offset had slipped.
        assert!(slip_clip_bounded(&clips, 0, &mut slip, -100.0, 10.0));
        approx(slip.offset_sec, 0.0);
        approx(slip.source_in_sec(0.0), 0.0);
        assert_eq!(clips, before);

        // A clip exactly filling the source has no room either way.
        let clips = vec![clip(0.0, 3.0, 1.0)];
        let mut slip = SlipState::new(2.0);
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 5.0, 3.0));
        approx(slip.offset_sec, 0.0);
    }

    #[test]
    fn slip_clip_bounded_is_rate_aware() {
        // 4s on the timeline at 2x spans 8s of source; a 20s source
        // leaves [0, 12] of source offset, and a 1s timeline delta
        // shifts the window by 2 source seconds (delta * rate).
        let clips = vec![clip(0.0, 4.0, 2.0)];
        let mut slip = SlipState::default();
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 1.0, 20.0));
        approx(slip.offset_sec, 2.0);
        approx(slip.source_in_sec(0.0), 2.0);
        approx(slip.source_out_sec(8.0), 10.0);
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 100.0, 20.0));
        approx(slip.offset_sec, 12.0);
        assert!(slip_clip_bounded(&clips, 0, &mut slip, -100.0, 20.0));
        approx(slip.offset_sec, 0.0);

        // An unsanitised stored rate of 100 behaves as the 4x clamp:
        // span is 2 * 4 = 8s of a 10s source, leaving 2s of room.
        let mut clips = vec![clip(0.0, 2.0, 1.0)];
        clips[0].speed_rate = 100.0;
        let mut slip = SlipState::default();
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 1.0, 10.0));
        approx(slip.offset_sec, 2.0);
    }

    #[test]
    fn slip_clip_bounded_zero_delta_reclamps_into_bounds() {
        let clips = vec![clip(0.0, 3.0, 1.0)];
        let mut slip = SlipState::new(100.0);
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 0.0, 10.0));
        approx(slip.offset_sec, 7.0);
        let mut slip = SlipState::new(-5.0);
        assert!(slip_clip_bounded(&clips, 0, &mut slip, 0.0, 10.0));
        approx(slip.offset_sec, 0.0);
    }

    #[test]
    fn slip_clip_bounded_false_and_untouched_on_bad_inputs() {
        let clips = vec![clip(0.0, 3.0, 1.0)];
        let before = clips.clone();
        let mut slip = SlipState::new(1.5);

        // Bad index (slip unchanged), including an empty slice.
        assert!(!slip_clip_bounded(&clips, 9, &mut slip, 1.0, 10.0));
        assert!(!slip_clip_bounded(&clips, usize::MAX, &mut slip, 1.0, 10.0));
        let empty: Vec<TimelineClip> = Vec::new();
        assert!(!slip_clip_bounded(&empty, 0, &mut slip, 1.0, 10.0));
        approx(slip.offset_sec, 1.5);

        // Invalid source duration: zero, negative, non-finite.
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                !slip_clip_bounded(&clips, 0, &mut slip, 1.0, bad),
                "source {bad}"
            );
            approx(slip.offset_sec, 1.5);
        }

        // Source shorter than the clip's 3s span cannot fit it.
        assert!(!slip_clip_bounded(&clips, 0, &mut slip, 1.0, 2.5));
        approx(slip.offset_sec, 1.5);

        // Non-finite delta, mirroring slip_clip's rejection.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!slip_clip_bounded(&clips, 0, &mut slip, bad, 10.0), "delta {bad}");
            approx(slip.offset_sec, 1.5);
        }
        assert_eq!(clips, before);
    }

    // --- slide_clip (web slide) / slide_selected ------------------------------

    #[test]
    fn slide_clip_moves_subject_and_resizes_both_neighbours() {
        // P 0..2, S 2..5, N 5..9, F 9..11 on track 0; X on track 1.
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 2.0, 3.0),
            clip_on(0, 5.0, 4.0),
            clip_on(0, 9.0, 2.0),
            clip_on(1, 2.0, 3.0),
        ];
        let trailing = clips[3].clone();
        let other_track = clips[4].clone();
        assert!(slide_clip(&mut clips, 1, 1.0));
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 6.0);
        approx(clips[2].duration_sec, 3.0);
        approx(clips[2].end_sec(), 9.0);
        // Beyond the neighbours, and on other tracks: untouched.
        assert_eq!(clips[3], trailing);
        assert_eq!(clips[4], other_track);

        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        assert!(slide_clip(&mut clips, 1, -0.5));
        approx(clips[0].duration_sec, 1.5);
        approx(clips[1].start_sec, 1.5);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 4.5);
        approx(clips[2].duration_sec, 4.5);
    }

    #[test]
    fn slide_clip_clamps_to_neighbour_floors_and_zero_delta_is_true() {
        // P 0..2, S 2..5, N 5..9. Right: applied = 4 - 0.1 = 3.9.
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        assert!(slide_clip(&mut clips, 1, 100.0));
        approx(clips[0].duration_sec, 5.9);
        approx(clips[1].start_sec, 5.9);
        approx(clips[2].start_sec, 8.9);
        approx(clips[2].duration_sec, 0.1);

        // Left: applied = -(2 - 0.1) = -1.9.
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        assert!(slide_clip(&mut clips, 1, -100.0));
        approx(clips[0].duration_sec, 0.1);
        approx(clips[1].start_sec, 0.1);
        approx(clips[2].start_sec, 3.1);
        approx(clips[2].duration_sec, 5.9);

        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        let before = clips.clone();
        assert!(slide_clip(&mut clips, 1, 0.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn slide_clip_requires_adjacent_neighbours_on_both_sides() {
        let base = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        let mut clips = base.clone();
        assert!(!slide_clip(&mut clips, 0, 1.0));
        assert!(!slide_clip(&mut clips, 2, 1.0));
        assert!(!slide_clip(&mut clips, 9, 1.0));
        assert_eq!(clips, base);

        // A gap on either side breaks the slide.
        let mut gap_after = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 6.0, 4.0)];
        let before = gap_after.clone();
        assert!(!slide_clip(&mut gap_after, 1, 1.0));
        assert_eq!(gap_after, before);
        let mut gap_before = vec![clip_on(0, 0.0, 1.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        assert!(!slide_clip(&mut gap_before, 1, 1.0));

        // A previous clip only on another track does not count.
        let mut cross_track = vec![
            clip_on(1, 0.0, 2.0),
            clip_on(0, 2.0, 3.0),
            clip_on(0, 5.0, 4.0),
        ];
        assert!(!slide_clip(&mut cross_track, 1, 1.0));

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!slide_clip(&mut empty, 0, 1.0));
    }

    #[test]
    fn slide_clip_non_finite_delta_is_false_and_untouched() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
            let before = clips.clone();
            assert!(!slide_clip(&mut clips, 1, bad), "delta {bad}");
            assert_eq!(clips, before, "delta {bad}");
        }
    }

    #[test]
    fn slide_selected_none_is_false_and_delegates() {
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 4.0)];
        let before = clips.clone();
        assert!(!slide_selected(&mut clips, None, 1.0));
        assert_eq!(clips, before);

        assert!(slide_selected(&mut clips, Some(1), 1.0));
        approx(clips[1].start_sec, 3.0);

        let before = clips.clone();
        assert!(!slide_selected(&mut clips, Some(9), 1.0));
        assert!(!slide_selected(&mut clips, Some(0), 1.0));
        assert_eq!(clips, before);
    }

    // --- slide_with_followers (brief's follower-shift) ------------------------

    #[test]
    fn slide_with_followers_shifts_subject_and_following_same_track() {
        // Slice order is scrambled on purpose: following is temporal.
        // P 0..2, S 2..5, gap, F 6..8, gap, F2 10..11 (track 0); X track 1.
        let mut clips = vec![
            clip_on(0, 10.0, 1.0),
            clip_on(0, 0.0, 2.0),
            clip_on(1, 2.0, 3.0),
            clip_on(0, 2.0, 3.0),
            clip_on(0, 6.0, 2.0),
        ];
        let preceding = clips[1].clone();
        let other_track = clips[2].clone();
        assert!(slide_with_followers(&mut clips, 3, 1.5));
        approx(clips[3].start_sec, 3.5);
        approx(clips[4].start_sec, 7.5);
        approx(clips[0].start_sec, 11.5);
        // Durations and gaps preserved; preceding/other-track untouched.
        approx(clips[3].duration_sec, 3.0);
        approx(clips[4].duration_sec, 2.0);
        approx(clips[0].duration_sec, 1.0);
        assert_eq!(clips[1], preceding);
        assert_eq!(clips[2], other_track);

        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 3.0), clip_on(0, 6.0, 2.0)];
        assert!(slide_with_followers(&mut clips, 1, -1.0));
        approx(clips[1].start_sec, 1.0);
        approx(clips[2].start_sec, 5.0);
        approx(clips[0].start_sec, 0.0);
    }

    #[test]
    fn slide_with_followers_clamps_at_zero_by_applied_delta() {
        // Subject at 1..4, follower 4..6: delta -5 applies only -1,
        // so the follower shifts by -1 (to 3), not by -5.
        let mut clips = vec![clip_on(0, 0.0, 1.0), clip_on(0, 1.0, 3.0), clip_on(0, 4.0, 2.0)];
        let preceding = clips[0].clone();
        assert!(slide_with_followers(&mut clips, 1, -5.0));
        approx(clips[1].start_sec, 0.0);
        approx(clips[2].start_sec, 3.0);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].duration_sec, 2.0);
        assert_eq!(clips[0], preceding);

        // Already at zero, sliding left clamps to a zero applied
        // delta: true, and nothing moves.
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 2.0)];
        let before = clips.clone();
        assert!(slide_with_followers(&mut clips, 0, -1.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn slide_with_followers_zero_delta_is_verbatim_no_op() {
        let mut clips = vec![clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 2.0)];
        let before = clips.clone();
        assert!(slide_with_followers(&mut clips, 0, 0.0));
        assert_eq!(clips, before);
        // Verbatim even for an unsanitised stored start.
        clips[0].start_sec = f32::NAN;
        assert!(slide_with_followers(&mut clips, 0, 0.0));
        assert!(clips[0].start_sec.is_nan());
    }

    #[test]
    fn slide_with_followers_false_on_bad_index_or_non_finite() {
        let mut clips = vec![clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 2.0)];
        let before = clips.clone();
        assert!(!slide_with_followers(&mut clips, 2, 1.0));
        assert!(!slide_with_followers(&mut clips, usize::MAX, 1.0));
        assert_eq!(clips, before);

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!slide_with_followers(&mut empty, 0, 1.0));

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 2.0)];
            let before = clips.clone();
            assert!(!slide_with_followers(&mut clips, 0, bad), "delta {bad}");
            assert_eq!(clips, before, "delta {bad}");
        }
    }

    #[test]
    fn slide_with_followers_selected_none_is_false_and_delegates() {
        let mut clips = vec![clip_on(0, 2.0, 3.0), clip_on(0, 5.0, 2.0)];
        let before = clips.clone();
        assert!(!slide_with_followers_selected(&mut clips, None, 1.0));
        assert_eq!(clips, before);

        assert!(slide_with_followers_selected(&mut clips, Some(0), 1.0));
        approx(clips[0].start_sec, 3.0);
        approx(clips[1].start_sec, 6.0);

        assert!(!slide_with_followers_selected(&mut clips, Some(9), 1.0));
        assert!(!slide_with_followers_selected(&mut clips, Some(0), f32::NAN));
    }

    // --- T794: ripple-delete wrappers ------------------------------------------

    #[test]
    fn ripple_delete_at_index_ops_shifts_followers_by_removed_duration() {
        // Slice order is scrambled apart from the deletion index:
        // following is temporal. Delete idx 2 (track 0, 2..4, dur 2).
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 9.0, 1.0),        // follower -> 7
            clip_on(0, 2.0, 2.0),        // removed
            clip_on(1, 4.0, 3.0),        // other track: untouched
            clip_on(0, 4.0, 3.0),        // follower -> 2
        ];
        let preceding = clips[0].clone();
        let other_track = clips[3].clone();
        assert!(ripple_delete_at_index_ops(&mut clips, 2));
        assert_eq!(clips.len(), 4);
        assert_eq!(clips[0], preceding);
        approx(clips[1].start_sec, 7.0);
        approx(clips[1].duration_sec, 1.0);
        assert_eq!(clips[2], other_track);
        approx(clips[3].start_sec, 2.0);
        approx(clips[3].duration_sec, 3.0);
    }

    #[test]
    fn ripple_delete_at_index_ops_false_on_bad_index_and_empty() {
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 2.0)];
        let before = clips.clone();
        assert!(!ripple_delete_at_index_ops(&mut clips, 2));
        assert!(!ripple_delete_at_index_ops(&mut clips, usize::MAX));
        assert_eq!(clips, before);
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!ripple_delete_at_index_ops(&mut empty, 0));
        assert!(empty.is_empty());
    }

    #[test]
    fn ripple_delete_selected_ops_shifts_followers_and_clears_selection() {
        // Selected: idx 1 (track 0, 2..4). Follower at 10 -> 8 (by the
        // removed duration 2, gap shrinks but is not snapped shut);
        // the track-1 clip at the same time is untouched.
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 2.0, 2.0),
            clip_on(0, 10.0, 2.0),
            clip_on(1, 10.0, 2.0),
            clip_on(0, 14.0, 1.0),
        ];
        let mut state = TimelineState::default();
        state.selected = Some(1);
        assert!(ripple_delete_selected_ops(&mut state, &mut clips));
        assert_eq!(clips.len(), 4);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 8.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[2].track, 1);
        approx(clips[2].start_sec, 10.0);
        approx(clips[3].start_sec, 12.0);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn ripple_delete_selected_ops_no_or_stale_selection_is_false() {
        let mut clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 2.0, 2.0)];
        let before = clips.clone();
        let mut state = TimelineState::default();
        // No selection: no-op, selection stays None.
        assert!(!ripple_delete_selected_ops(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
        // Stale selection: delegate clears it, removes nothing.
        state.selected = Some(9);
        assert!(!ripple_delete_selected_ops(&mut state, &mut clips));
        assert_eq!(clips, before);
        assert_eq!(state.selected, None);
        // Stale selection on an empty timeline likewise.
        let mut empty: Vec<TimelineClip> = Vec::new();
        state.selected = Some(0);
        assert!(!ripple_delete_selected_ops(&mut state, &mut empty));
        assert_eq!(state.selected, None);
    }

    #[test]
    fn ripple_delete_selected_opt_ops_delegates_and_none_is_false() {
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 2.0, 2.0),
            clip_on(0, 4.0, 3.0),
            clip_on(1, 4.0, 3.0),
        ];
        let before = clips.clone();
        assert!(!ripple_delete_selected_opt_ops(&mut clips, None));
        assert_eq!(clips, before);
        // Bad index stays false through the delegate.
        assert!(!ripple_delete_selected_opt_ops(&mut clips, Some(9)));
        assert_eq!(clips, before);

        assert!(ripple_delete_selected_opt_ops(&mut clips, Some(1)));
        assert_eq!(clips.len(), 3);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 2.0); // follower 4 -> 2 by removed 2
        assert_eq!(clips[2].track, 1);
        approx(clips[2].start_sec, 4.0);
    }

    // --- T794: move_clip_clamped / apply_move_clamped -------------------------

    #[test]
    fn move_clip_clamped_middle_gap_clamps_to_nearest_edge() {
        // Temporally on track 0: P 0..2, S 3..5, N 10..12, so the
        // subject's interval is [2, 10-2] = [2, 8]. Slice order is
        // scrambled (subject is index 2) and a track-1 clip spanning
        // everything must not constrain the move. Pure: no mutation.
        let clips = vec![
            clip_on(1, 0.0, 100.0),
            clip_on(0, 10.0, 2.0),
            clip_on(0, 3.0, 2.0),
            clip_on(0, 0.0, 2.0),
        ];
        let before = clips.clone();
        approx(move_clip_clamped(&clips, 2, 4.0), 4.0);
        approx(move_clip_clamped(&clips, 2, 100.0), 8.0);
        approx(move_clip_clamped(&clips, 2, 9.0), 8.0);
        approx(move_clip_clamped(&clips, 2, -5.0), 2.0);
        approx(move_clip_clamped(&clips, 2, 0.0), 2.0);
        approx(move_clip_clamped(&clips, 2, 2.0), 2.0);
        approx(move_clip_clamped(&clips, 2, 8.0), 8.0);
        assert_eq!(clips, before);
    }

    #[test]
    fn move_clip_clamped_no_prev_lower_bound_is_timeline_start() {
        // Subject first on its track: 5..7 (dur 2), next 10..12, so
        // the interval is [0, 8] — 0 is the lower bound, not a prev end.
        let clips = vec![
            clip_on(0, 5.0, 2.0),
            clip_on(0, 10.0, 2.0),
            clip_on(1, 0.0, 3.0),
        ];
        approx(move_clip_clamped(&clips, 0, -3.0), 0.0);
        approx(move_clip_clamped(&clips, 0, 0.0), 0.0);
        approx(move_clip_clamped(&clips, 0, 4.0), 4.0);
        approx(move_clip_clamped(&clips, 0, 100.0), 8.0);
    }

    #[test]
    fn move_clip_clamped_no_next_has_no_upper_bound() {
        // Prev 0..2, subject 3..5 (last on track): interval [2, +inf).
        let clips = vec![clip_on(0, 0.0, 2.0), clip_on(0, 3.0, 2.0)];
        approx(move_clip_clamped(&clips, 1, -10.0), 2.0);
        approx(move_clip_clamped(&clips, 1, 3.0), 3.0);
        approx(move_clip_clamped(&clips, 1, 100.0), 100.0);

        // A lone clip has neither neighbour: interval [0, +inf).
        let lone = vec![clip_on(0, 5.0, 2.0)];
        approx(move_clip_clamped(&lone, 0, -1.0), 0.0);
        approx(move_clip_clamped(&lone, 0, 42.0), 42.0);
    }

    #[test]
    fn move_clip_clamped_duration_over_gap_returns_original() {
        // P 0..2, S 3..9 (dur 6), N 7..9: gap [2, 7] is 5 < 6, the
        // interval [2, 7-6] = [2, 1] is empty, so every target —
        // even an in-gap-looking one — resolves to the original 3.
        let clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 6.0),
            clip_on(0, 7.0, 2.0),
        ];
        for target in [-100.0, 0.0, 3.0, 5.0, 100.0] {
            approx(move_clip_clamped(&clips, 1, target), 3.0);
        }

        // Duration exactly filling the gap is NOT empty: P 0..2,
        // S 3..8 (dur 5), N 7..9 gives the single point [2, 2].
        let exact = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 5.0),
            clip_on(0, 7.0, 2.0),
        ];
        approx(move_clip_clamped(&exact, 1, 100.0), 2.0);
        approx(move_clip_clamped(&exact, 1, -100.0), 2.0);
        approx(move_clip_clamped(&exact, 1, 2.0), 2.0);
    }

    #[test]
    fn move_clip_clamped_non_finite_and_bad_index() {
        let clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 2.0),
            clip_on(0, 10.0, 2.0),
        ];
        // Non-finite target -> original (sanitized) start.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            approx(move_clip_clamped(&clips, 1, bad), 3.0);
        }
        // Bad index -> documented 0.0 sentinel (no original exists).
        assert_eq!(move_clip_clamped(&clips, 3, 1.0), 0.0);
        assert_eq!(move_clip_clamped(&clips, usize::MAX, 1.0), 0.0);
        let empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(move_clip_clamped(&empty, 0, 1.0), 0.0);

        // Sanitizing, like nudge: an unsanitised stored start counts
        // as 0.0 — a finite in-interval target resolves normally, a
        // non-finite target resolves to the sanitized original 0.0.
        let mut clips = clips.clone();
        clips[1].start_sec = f32::NAN;
        approx(move_clip_clamped(&clips, 1, 4.0), 4.0);
        approx(move_clip_clamped(&clips, 1, f32::NAN), 0.0);
    }

    #[test]
    fn apply_move_clamped_sets_resolved_start_on_subject_only() {
        // P 0..2, S 3..5, N 10..12 on track 0; X on track 1.
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 2.0),
            clip_on(0, 10.0, 2.0),
            clip_on(1, 3.0, 2.0),
        ];
        let prev = clips[0].clone();
        let next = clips[2].clone();
        let other_track = clips[3].clone();
        assert!(apply_move_clamped(&mut clips, 1, 100.0));
        approx(clips[1].start_sec, 8.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[0], prev);
        assert_eq!(clips[2], next);
        assert_eq!(clips[3], other_track);

        assert!(apply_move_clamped(&mut clips, 1, -100.0));
        approx(clips[1].start_sec, 2.0);
        assert!(apply_move_clamped(&mut clips, 1, 4.5));
        approx(clips[1].start_sec, 4.5);
        assert_eq!(clips[0], prev);
        assert_eq!(clips[2], next);
        assert_eq!(clips[3], other_track);
    }

    #[test]
    fn apply_move_clamped_false_on_bad_index_or_non_finite_and_untouched() {
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 2.0),
            clip_on(0, 10.0, 2.0),
        ];
        let before = clips.clone();
        assert!(!apply_move_clamped(&mut clips, 3, 5.0));
        assert!(!apply_move_clamped(&mut clips, usize::MAX, 5.0));
        assert_eq!(clips, before);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!apply_move_clamped(&mut clips, 1, bad), "target {bad}");
            assert_eq!(clips, before, "target {bad}");
        }
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!apply_move_clamped(&mut empty, 0, 5.0));
        assert!(empty.is_empty());
    }

    #[test]
    fn apply_move_clamped_duration_over_gap_keeps_original_start() {
        // Empty clamp interval: resolved = original, applied as a
        // true (no-move) result for a valid index + finite target.
        let mut clips = vec![
            clip_on(0, 0.0, 2.0),
            clip_on(0, 3.0, 6.0),
            clip_on(0, 7.0, 2.0),
        ];
        let before = clips.clone();
        assert!(apply_move_clamped(&mut clips, 1, 0.0));
        assert_eq!(clips, before);
        assert!(apply_move_clamped(&mut clips, 1, 100.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn apply_move_clamped_at_timeline_start_with_no_prev() {
        // First on its track (5..7) with a next at 10: interval
        // [0, 8], so a negative target lands exactly on 0.
        let mut clips = vec![clip_on(0, 5.0, 2.0), clip_on(0, 10.0, 2.0)];
        assert!(apply_move_clamped(&mut clips, 0, -3.0));
        assert_eq!(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 10.0);
    }

    #[test]
    fn move_clip_clamped_clears_long_earlier_clip_past_immediate_prev() {
        // L 0..10 overlaps P 4..5 (such overlaps are reachable via
        // the permissive same-track drag/nudge paths); the subject
        // S 6..8 sits after P in sorted order but inside L. Its
        // immediate prev is P (end 5), yet a resolved start of 5 or
        // 6 would still overlap L, so the lower bound is the prefix
        // max end (10), not prev.end. Slice order is scrambled
        // (subject is index 0).
        let clips = vec![
            clip_on(0, 6.0, 2.0),  // S (subject)
            clip_on(0, 0.0, 10.0), // L
            clip_on(0, 4.0, 1.0),  // P
        ];
        approx(move_clip_clamped(&clips, 0, 6.0), 10.0);
        approx(move_clip_clamped(&clips, 0, 5.0), 10.0);
        approx(move_clip_clamped(&clips, 0, 20.0), 20.0);

        // With a next at 9..11 the prefix-max lower bound (10) makes
        // the interval [10, 9 - 2] empty, so every target falls back
        // to the subject's original start (the documented
        // empty-interval rule).
        let clips = vec![
            clip_on(0, 6.0, 2.0),  // S (subject)
            clip_on(0, 0.0, 10.0), // L
            clip_on(0, 4.0, 1.0),  // P
            clip_on(0, 9.0, 2.0),  // N
        ];
        for target in [-100.0, 6.0, 100.0] {
            approx(move_clip_clamped(&clips, 0, target), 6.0);
        }
    }

    #[test]
    fn apply_move_clamped_clears_long_earlier_clip_past_immediate_prev() {
        // Mutating counterpart of the test above: target 5 would
        // resolve to the immediate prev's end under the old bound;
        // the prefix max (L's end, 10) is the collision-free start.
        let mut clips = vec![
            clip_on(0, 6.0, 2.0),  // S (subject)
            clip_on(0, 0.0, 10.0), // L
            clip_on(0, 4.0, 1.0),  // P
        ];
        let long = clips[1].clone();
        let prev = clips[2].clone();
        assert!(apply_move_clamped(&mut clips, 0, 5.0));
        approx(clips[0].start_sec, 10.0);
        approx(clips[0].duration_sec, 2.0);
        assert_eq!(clips[1], long);
        assert_eq!(clips[2], prev);
    }

    // --- T880: group move -----------------------------------------------------

    fn grouped_on(
        track: usize,
        start_sec: f32,
        duration_sec: f32,
        group_id: &str,
    ) -> TimelineClip {
        clip_on(track, start_sec, duration_sec).with_group_id(group_id)
    }

    #[test]
    fn move_group_by_shifts_whole_group_rigidly_across_tracks() {
        // Linked A/V-style group "av-1" spans tracks 0 and 1
        // (starts 2, 2, 6); "other" and an ungrouped clip sit among
        // them and must not move.
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "av-1"),
            grouped_on(1, 2.0, 2.0, "av-1"),
            grouped_on(0, 6.0, 1.0, "av-1"),
            grouped_on(1, 20.0, 3.0, "other"),
            clip_on(0, 9.0, 1.0),
        ];
        let other = clips[3].clone();
        let ungrouped = clips[4].clone();
        assert_eq!(move_group_by(&mut clips, "av-1", 1.5), 3);
        approx(clips[0].start_sec, 3.5);
        approx(clips[1].start_sec, 3.5);
        approx(clips[2].start_sec, 7.5);
        // Relative offsets/gaps and durations preserved (rigid).
        approx(clips[2].start_sec - clips[0].start_sec, 4.0);
        approx(clips[0].duration_sec, 2.0);
        approx(clips[2].duration_sec, 1.0);
        assert_eq!(clips[3], other);
        assert_eq!(clips[4], ungrouped);
    }

    #[test]
    fn move_group_by_clamps_once_by_min_start_and_preserves_gaps() {
        // Partial clamp: members at 1 and 4, delta -5. The applied
        // delta clamps once by the minimum start (1) to -1, landing
        // at 0 and 3. Per-clip clamping (nudge_clip per member)
        // would land both at 0, distorting the 3s gap to 0.
        let mut clips = vec![
            grouped_on(0, 1.0, 2.0, "g"),
            grouped_on(1, 4.0, 2.0, "g"),
        ];
        assert_eq!(move_group_by(&mut clips, "g", -5.0), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].start_sec - clips[0].start_sec, 3.0);

        // Distortion case at the timeline start: earliest member
        // already at 0, delta -2. Rigid semantics apply max(-2,
        // -0) = 0 to the whole group, so both members stay at 0
        // and 5 (gap preserved) instead of per-clip clamping
        // moving only the second to 3 (gap 5 -> 3). The returned
        // count is still the group size (applied-to count, as
        // documented), even though nothing was rewritten.
        let mut clips = vec![
            grouped_on(0, 0.0, 2.0, "g"),
            grouped_on(1, 5.0, 2.0, "g"),
        ];
        let before = clips.clone();
        assert_eq!(move_group_by(&mut clips, "g", -2.0), 2);
        assert_eq!(clips, before);

        // Landing exactly on zero is not clamped away.
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "g"),
            grouped_on(1, 5.0, 2.0, "g"),
        ];
        assert_eq!(move_group_by(&mut clips, "g", -2.0), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 3.0);
    }

    #[test]
    fn move_group_by_leaves_other_groups_and_unknown_group_untouched() {
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "av-1"),
            grouped_on(0, 2.0, 2.0, "other"),
            grouped_on(1, 4.0, 2.0, "other"),
            clip_on(1, 2.0, 2.0),
        ];
        let before = clips.clone();
        // Unknown group: nothing addressed, nothing changes.
        assert_eq!(move_group_by(&mut clips, "nope", 3.0), 0);
        assert_eq!(clips, before);

        assert_eq!(move_group_by(&mut clips, "av-1", 3.0), 1);
        approx(clips[0].start_sec, 5.0);
        // The other group and the ungrouped clip are verbatim.
        assert_eq!(clips[1], before[1]);
        assert_eq!(clips[2], before[2]);
        assert_eq!(clips[3], before[3]);

        // Moving the other group leaves the first group put.
        let av = clips[0].clone();
        assert_eq!(move_group_by(&mut clips, "other", -1.0), 2);
        approx(clips[1].start_sec, 1.0);
        approx(clips[2].start_sec, 3.0);
        assert_eq!(clips[0], av);
        assert_eq!(clips[3], before[3]);
    }

    #[test]
    fn move_group_by_empty_group_id_is_zero_no_op() {
        // An empty argument never addresses a group: not the
        // "av-1" clip, and not the clip whose empty id was set by
        // direct assignment (`Some("")` is ungrouped, see
        // `group_ids`).
        let mut empty_id = clip_on(0, 3.0, 2.0);
        empty_id.group_id = Some(String::new());
        let mut clips = vec![
            grouped_on(0, 1.0, 2.0, "av-1"),
            empty_id,
            clip_on(0, 5.0, 2.0),
        ];
        let before = clips.clone();
        assert_eq!(move_group_by(&mut clips, "", 10.0), 0);
        assert_eq!(move_group_by(&mut clips, "", -10.0), 0);
        assert_eq!(clips, before);
    }

    #[test]
    fn move_group_by_non_finite_zero_delta_and_sanitizing() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![
                grouped_on(0, 2.0, 2.0, "g"),
                grouped_on(1, 5.0, 2.0, "g"),
            ];
            let before = clips.clone();
            assert_eq!(move_group_by(&mut clips, "g", bad), 0, "delta {bad}");
            assert_eq!(clips, before, "delta {bad}");
        }

        // Zero delta: applied-to count is the group size, and the
        // move is verbatim (like nudge_clip's true no-op).
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "g"),
            grouped_on(1, 5.0, 2.0, "g"),
        ];
        let before = clips.clone();
        assert_eq!(move_group_by(&mut clips, "g", 0.0), 2);
        assert_eq!(clips, before);

        // Sanitizing, as in nudge_clip: a stored NaN start counts
        // as 0.0 for the minimum and the move. Delta +2 rewrites
        // it to 2.0 and shifts the partner to 7.0.
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "g"),
            grouped_on(1, 5.0, 2.0, "g"),
        ];
        clips[0].start_sec = f32::NAN;
        assert_eq!(move_group_by(&mut clips, "g", 2.0), 2);
        approx(clips[0].start_sec, 2.0);
        approx(clips[1].start_sec, 7.0);

        // A NaN member is the sanitized minimum (0.0), so a
        // leftward delta clamps the applied delta to 0.0: count is
        // the group size and nothing is rewritten (NaN verbatim).
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "g"),
            grouped_on(1, 5.0, 2.0, "g"),
        ];
        clips[0].start_sec = f32::NAN;
        assert_eq!(move_group_by(&mut clips, "g", -1.0), 2);
        assert!(clips[0].start_sec.is_nan());
        approx(clips[1].start_sec, 5.0);
    }

    #[test]
    fn group_ids_sorted_unique_non_empty() {
        let mut empty_id = clip_on(1, 8.0, 1.0);
        empty_id.group_id = Some(String::new());
        let clips = vec![
            grouped_on(0, 0.0, 1.0, "b-2"),
            grouped_on(1, 0.0, 1.0, "a-1"),
            grouped_on(0, 2.0, 1.0, "b-2"),
            clip_on(0, 3.0, 1.0),
            empty_id,
            grouped_on(1, 4.0, 1.0, "c-3"), // singleton id still listed
            grouped_on(0, 5.0, 1.0, "a-1"),
        ];
        let before = clips.clone();
        assert_eq!(group_ids(&clips), vec!["a-1", "b-2", "c-3"]);
        // Pure: reading the ids changes nothing.
        assert_eq!(clips, before);

        let empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(group_ids(&empty), Vec::<String>::new());
        let mut ungrouped = vec![clip_on(0, 0.0, 1.0)];
        ungrouped[0].group_id = Some(String::new());
        assert_eq!(group_ids(&ungrouped), Vec::<String>::new());
        assert_eq!(group_ids(&[clip_on(0, 0.0, 1.0)]), Vec::<String>::new());
    }

    #[test]
    fn move_selected_group_moves_whole_group_of_selected() {
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "av-1"),
            grouped_on(1, 3.0, 2.0, "other"),
            grouped_on(1, 6.0, 2.0, "av-1"),
            clip_on(1, 6.0, 2.0),
        ];
        let other = clips[1].clone();
        let ungrouped = clips[3].clone();
        // Selecting the second member moves the whole group.
        assert_eq!(move_selected_group(&mut clips, Some(2), -1.0), 2);
        approx(clips[0].start_sec, 1.0);
        approx(clips[2].start_sec, 5.0);
        assert_eq!(clips[1], other);
        assert_eq!(clips[3], ungrouped);

        // No selection, stale selection, non-finite delta: 0, untouched.
        let before = clips.clone();
        assert_eq!(move_selected_group(&mut clips, None, 1.0), 0);
        assert_eq!(move_selected_group(&mut clips, Some(99), 1.0), 0);
        assert_eq!(move_selected_group(&mut clips, Some(usize::MAX), 1.0), 0);
        assert_eq!(move_selected_group(&mut clips, Some(0), f32::NAN), 0);
        assert_eq!(move_selected_group(&mut clips, Some(0), f32::INFINITY), 0);
        assert_eq!(clips, before);
    }

    #[test]
    fn move_selected_group_ungrouped_moves_single_only() {
        let mut empty_first = clip_on(0, 9.0, 2.0);
        empty_first.group_id = Some(String::new());
        let mut empty_second = clip_on(0, 12.0, 2.0);
        empty_second.group_id = Some(String::new());
        let mut clips = vec![
            grouped_on(0, 2.0, 2.0, "av-1"),
            clip_on(0, 3.0, 2.0), // ungrouped (None)
            clip_on(1, 7.0, 2.0), // ungrouped (None): never links
            empty_first,          // ungrouped (Some(""))
            empty_second,         // ungrouped (Some("")): never links
        ];
        let grouped = clips[0].clone();
        let other_ungrouped = clips[2].clone();
        let empty_second_before = clips[4].clone();

        // Ungrouped selected clip moves single: count 1, only it moves.
        assert_eq!(move_selected_group(&mut clips, Some(1), 1.5), 1);
        approx(clips[1].start_sec, 4.5);
        assert_eq!(clips[0], grouped);
        assert_eq!(clips[2], other_ungrouped);

        // A `Some("")` selected clip is likewise ungrouped: it
        // moves single and does not drag the other `Some("")` clip.
        assert_eq!(move_selected_group(&mut clips, Some(3), 1.0), 1);
        approx(clips[3].start_sec, 10.0);
        assert_eq!(clips[4], empty_second_before);

        // Single-clip path inherits nudge_clip's counting: clamped
        // at 0 still counts 1 while staying at 0.
        let mut lone = vec![clip_on(0, 0.0, 2.0), clip_on(0, 5.0, 2.0)];
        assert_eq!(move_selected_group(&mut lone, Some(0), -5.0), 1);
        assert_eq!(lone[0].start_sec, 0.0);
        approx(lone[1].start_sec, 5.0);
    }

    // --- T1895: group_clip_indices / group_bounds_sec / group_tracks -----------

    #[test]
    fn group_helpers_multi_clip_bounds_tracks_and_indices() {
        // "av-1" members (slice order): track 2 at 2..4, track 0 at
        // 1..2, track 2 again at 6..9. "other", an ungrouped clip and
        // a Some("") clip span far wider and must not contribute.
        let mut empty_id = clip_on(5, 0.0, 100.0);
        empty_id.group_id = Some(String::new());
        let clips = vec![
            grouped_on(2, 2.0, 2.0, "av-1"),
            grouped_on(0, 1.0, 1.0, "av-1"),
            grouped_on(2, 6.0, 3.0, "av-1"),
            grouped_on(1, 0.0, 100.0, "other"),
            clip_on(0, 0.0, 100.0),
            empty_id,
        ];
        let before = clips.clone();
        assert_eq!(group_clip_indices(&clips, "av-1"), vec![0, 1, 2]);
        // Min sanitized start is the second member's 1.0; max
        // sanitized end is the third member's 6.0 + 3.0.
        assert_eq!(group_bounds_sec(&clips, "av-1"), Some((1.0, 9.0)));
        // Distinct member tracks, sorted (member order was 2, 0, 2).
        assert_eq!(group_tracks(&clips, "av-1"), vec![0, 2]);
        // Pure: reading membership/bounds/tracks changes nothing.
        assert_eq!(clips, before);
    }

    #[test]
    fn group_helpers_blank_and_unknown_are_empty() {
        // A clip carrying Some("") by direct assignment is ungrouped,
        // so even it is not a member of the blank group.
        let mut empty_id = clip_on(3, 4.0, 10.0);
        empty_id.group_id = Some(String::new());
        let clips = vec![
            grouped_on(0, 1.0, 2.0, "av-1"),
            empty_id,
            clip_on(1, 5.0, 2.0),
        ];
        for group_id in ["", "nope"] {
            assert!(
                group_clip_indices(&clips, group_id).is_empty(),
                "group {group_id:?}"
            );
            assert_eq!(group_bounds_sec(&clips, group_id), None, "group {group_id:?}");
            assert!(group_tracks(&clips, group_id).is_empty(), "group {group_id:?}");
        }
        let empty: Vec<TimelineClip> = Vec::new();
        assert!(group_clip_indices(&empty, "av-1").is_empty());
        assert_eq!(group_bounds_sec(&empty, "av-1"), None);
        assert!(group_tracks(&empty, "av-1").is_empty());
    }

    #[test]
    fn group_bounds_sec_degenerate_durations_sanitized() {
        // Degenerate members sanitize via edit_clip_span_sec
        // (non-finite/negative counts as 0.0): NaN/NaN -> 0..0,
        // -5/-3 -> 0..0, 3/+inf-duration -> 3..3. Only the last
        // member spans positively (2..4.5), so the bounds are
        // (min start 0.0, max end 4.5) instead of NaN/inf.
        // Assigned directly (as in the move_group_by sanitizing test)
        // so the degenerate values survive construction and reach
        // edit_clip_span_sec unsanitised.
        let mut clips = vec![
            grouped_on(3, 0.0, 1.0, "g"),
            grouped_on(1, 0.0, 1.0, "g"),
            grouped_on(3, 0.0, 1.0, "g"),
            grouped_on(1, 2.0, 2.5, "g"),
            grouped_on(0, 0.0, 100.0, "other"),
        ];
        clips[0].start_sec = f32::NAN;
        clips[0].duration_sec = f32::NAN;
        clips[1].start_sec = -5.0;
        clips[1].duration_sec = -3.0;
        clips[2].start_sec = 3.0;
        clips[2].duration_sec = f32::INFINITY;
        assert_eq!(group_clip_indices(&clips, "g"), vec![0, 1, 2, 3]);
        assert_eq!(group_bounds_sec(&clips, "g"), Some((0.0, 4.5)));
        assert_eq!(group_tracks(&clips, "g"), vec![1, 3]);
    }

    // --- T1657: history panel ------------------------------------------------

    fn history_entry(label: &str, is_current: bool, index: usize) -> HistoryEntry {
        HistoryEntry {
            label: label.to_owned(),
            is_current,
            index,
        }
    }

    #[test]
    fn history_entry_is_redo_after_current_and_all_when_none_current() {
        // Current in the middle: entries after it are the future.
        let entries = vec![
            history_entry("a", false, 0),
            history_entry("b", true, 1),
            history_entry("c", false, 2),
            history_entry("d", false, 3),
        ];
        assert_eq!(
            (0..entries.len())
                .map(|pos| history_entry_is_redo(&entries, pos))
                .collect::<Vec<_>>(),
            [false, false, true, true]
        );
        // Current last (nothing redoable): nothing is future.
        let entries = vec![history_entry("a", false, 0), history_entry("b", true, 1)];
        assert_eq!(
            (0..entries.len())
                .map(|pos| history_entry_is_redo(&entries, pos))
                .collect::<Vec<_>>(),
            [false, false]
        );
        // No current (cursor before the first entry): all future.
        let entries = vec![history_entry("a", false, 0), history_entry("b", false, 1)];
        assert_eq!(
            (0..entries.len())
                .map(|pos| history_entry_is_redo(&entries, pos))
                .collect::<Vec<_>>(),
            [true, true]
        );
    }

    #[test]
    fn render_history_panel_smoke_headless_empty_and_entries() {
        // Headless egui harness (same pattern as
        // `speed::paint_speed_curve_and_panel_preview_smoke_headless`):
        // rendering the empty state and a mixed applied/current/redo
        // list must not panic, and with no pointer input nothing is
        // jumped to.
        let entries = vec![
            history_entry("Move clip c1", false, 0),
            history_entry("Trim clip", true, 1),
            history_entry("Move clip c2", false, 2),
        ];
        let mut on_jump: Option<usize> = None;
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_history_panel(ui, &[], &mut on_jump);
                render_history_panel(ui, &entries, &mut on_jump);
                // Also the no-current (all-redoable) shape.
                let all_future = [history_entry("Only future", false, 0)];
                render_history_panel(ui, &all_future, &mut on_jump);
            });
        });
        assert_eq!(on_jump, None, "no clicks in default headless input");
    }

    // --- T1692: insert / overwrite edits ------------------------------------

    fn labelled_clip(
        track: usize,
        start_sec: f32,
        duration_sec: f32,
        label: &str,
    ) -> TimelineClip {
        let mut value = clip_on(track, start_sec, duration_sec);
        value.label = label.to_owned();
        value
    }

    fn find_labelled<'a>(clips: &'a [TimelineClip], label: &str) -> &'a TimelineClip {
        clips
            .iter()
            .find(|clip| clip.label == label)
            .unwrap_or_else(|| panic!("no clip labelled {label}"))
    }

    #[test]
    fn insert_ripple_shifts_followers_and_splits_straddler() {
        // a 0..2, b 2..6 (straddles the insert point 4), c 6..8,
        // d 10..11 on track 0; x on track 1 overlapping everything.
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 2.0, 4.0, "b"),
            labelled_clip(0, 6.0, 2.0, "c"),
            labelled_clip(0, 10.0, 1.0, "d"),
            labelled_clip(1, 4.0, 5.0, "x"),
        ];
        let preceding = clips[0].clone();
        let other_track = clips[4].clone();
        // The source's own stored start (999) is ignored.
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 999.0, 2.0, "new"),
            4.0,
            true
        ));
        assert_eq!(clips.len(), 7);
        // Preceding clip and the other track are untouched.
        assert_eq!(clips[0], preceding);
        assert_eq!(clips[6], other_track);
        // Straddler split at 4: left piece stays 2..4, right piece
        // shifts with the followers to 6..8 with the derived label.
        let left = find_labelled(&clips, "b");
        approx(left.start_sec, 2.0);
        approx(left.duration_sec, 2.0);
        let right = find_labelled(&clips, "b (2)");
        approx(right.start_sec, 6.0);
        approx(right.duration_sec, 2.0);
        // Inserted source sits in the opened space.
        let inserted = find_labelled(&clips, "new");
        approx(inserted.start_sec, 4.0);
        approx(inserted.duration_sec, 2.0);
        assert_eq!(inserted.track, 0);
        // Followers shift by exactly the source duration, gaps kept.
        approx(find_labelled(&clips, "c").start_sec, 8.0);
        approx(find_labelled(&clips, "c").duration_sec, 2.0);
        approx(find_labelled(&clips, "d").start_sec, 12.0);
        approx(find_labelled(&clips, "d").duration_sec, 1.0);

        // Inserting exactly at a follower's start is not a straddle:
        // a 0..6 ends at the point and stays whole, b 6..8 shifts.
        let mut clips = vec![
            labelled_clip(0, 0.0, 6.0, "a"),
            labelled_clip(0, 6.0, 2.0, "b"),
        ];
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 2.0, "new"),
            6.0,
            true
        ));
        approx(find_labelled(&clips, "a").start_sec, 0.0);
        approx(find_labelled(&clips, "a").duration_sec, 6.0);
        approx(find_labelled(&clips, "new").start_sec, 6.0);
        approx(find_labelled(&clips, "b").start_sec, 8.0);
    }

    #[test]
    fn insert_and_overwrite_remnants_keep_parent_volume() {
        // T2737: insert/overwrite cut straddlers through the same
        // remnant builders as a split, so both remnants keep the
        // parent clip's gain; the placed source keeps its own.
        // Ripple insert at 4 into b 2..6 (gain 2.5), source gain 0.5.
        let mut clips = vec![labelled_clip(0, 2.0, 4.0, "b").with_volume(2.5)];
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 2.0, "new").with_volume(0.5),
            4.0,
            true
        ));
        approx(find_labelled(&clips, "b").volume, 2.5);
        approx(find_labelled(&clips, "b (2)").volume, 2.5);
        approx(find_labelled(&clips, "new").volume, 0.5);
        // Overwrite 3..5 over a 0..10 (gain 0.75), source gain 3.0:
        // both remnants keep 0.75.
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "a").with_volume(0.75)];
        approx(
            overwrite_clip_at(
                &mut clips,
                labelled_clip(0, 0.0, 2.0, "new").with_volume(3.0),
                3.0,
            ),
            2.0,
        );
        approx(find_labelled(&clips, "a").volume, 0.75);
        approx(find_labelled(&clips, "a (2)").volume, 0.75);
        approx(find_labelled(&clips, "new").volume, 3.0);
        // Default unity when the straddler's gain was never set.
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "a")];
        approx(
            overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 2.0, "new"), 3.0),
            2.0,
        );
        assert_eq!(find_labelled(&clips, "a").volume, 1.0);
        assert_eq!(find_labelled(&clips, "a (2)").volume, 1.0);
        assert_eq!(find_labelled(&clips, "new").volume, 1.0);
    }

    #[test]
    fn insert_on_empty_track_and_with_no_same_track_followers() {
        // Empty vec, both modes place the source.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(insert_clip_at(
            &mut empty,
            labelled_clip(2, 0.0, 1.5, "new"),
            3.0,
            true
        ));
        assert_eq!(empty.len(), 1);
        approx(empty[0].start_sec, 3.0);
        approx(empty[0].duration_sec, 1.5);
        assert_eq!(empty[0].track, 2);

        // Only an other-track clip exists: it does not shift, and an
        // overlap with it does not reject a non-ripple insert.
        let mut clips = vec![labelled_clip(1, 0.0, 4.0, "x")];
        let other_track = clips[0].clone();
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 2.0, "new"),
            1.0,
            false
        ));
        assert_eq!(clips[0], other_track);
        approx(find_labelled(&clips, "new").start_sec, 1.0);

        // Only an earlier same-track clip: ripple shifts nothing and
        // the source lands after the existing clip.
        let mut clips = vec![labelled_clip(0, 0.0, 2.0, "a")];
        let preceding = clips[0].clone();
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 1.0, "new"),
            5.0,
            true
        ));
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0], preceding);
        approx(find_labelled(&clips, "new").start_sec, 5.0);
    }

    #[test]
    fn insert_non_ripple_fits_gap_and_touching_edges() {
        // a 0..2 and b 6..8 leave the gap 2..6 on track 0.
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 6.0, 2.0, "b"),
        ];
        // 2..5 touches a's end.
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 3.0, "n1"),
            2.0,
            false
        ));
        // 5..6 touches b's start (and n1's end).
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 1.0, "n2"),
            5.0,
            false
        ));
        assert_eq!(clips.len(), 4);
        // Nothing moved: only the two sources were added.
        approx(find_labelled(&clips, "a").start_sec, 0.0);
        approx(find_labelled(&clips, "n1").start_sec, 2.0);
        approx(find_labelled(&clips, "n2").start_sec, 5.0);
        approx(find_labelled(&clips, "b").start_sec, 6.0);

        // Empty track, non-ripple.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(insert_clip_at(
            &mut empty,
            labelled_clip(0, 0.0, 2.0, "new"),
            1.5,
            false
        ));
        approx(empty[0].start_sec, 1.5);
    }

    #[test]
    fn insert_non_ripple_rejects_overlap_and_leaves_clips_untouched() {
        // a 0..4, b 6..8 on track 0; x on track 1.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 6.0, 2.0, "b"),
            labelled_clip(1, 0.0, 4.0, "x"),
        ];
        let before = clips.clone();
        // 2..5 overlaps a; 3..5 straddles a's interior; 5..8 overlaps b.
        for (at, duration) in [(2.0, 3.0), (3.0, 2.0), (5.0, 3.0)] {
            assert!(
                !insert_clip_at(&mut clips, labelled_clip(0, 0.0, duration, "n"), at, false),
                "at {at} dur {duration}"
            );
            assert_eq!(clips, before, "at {at} dur {duration}");
        }
        // Overlap on a track with no same-track clip is no rejection:
        // track 2 is empty even though tracks 0/1 are busy at t=0.
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(2, 0.0, 4.0, "n"),
            0.0,
            false
        ));
        // Touching b's end (8..10) is fine on track 0.
        assert!(insert_clip_at(
            &mut clips,
            labelled_clip(0, 0.0, 2.0, "tail"),
            8.0,
            false
        ));
        approx(find_labelled(&clips, "a").start_sec, 0.0);
        approx(find_labelled(&clips, "b").start_sec, 6.0);
    }

    #[test]
    fn insert_rejects_non_finite_time_and_bad_duration() {
        let mut clips = vec![labelled_clip(0, 0.0, 2.0, "a")];
        let before = clips.clone();
        for bad_at in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for ripple in [true, false] {
                assert!(
                    !insert_clip_at(&mut clips, labelled_clip(0, 0.0, 1.0, "n"), bad_at, ripple),
                    "at {bad_at} ripple {ripple}"
                );
                assert_eq!(clips, before, "at {bad_at} ripple {ripple}");
            }
        }
        for bad_duration in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut source = labelled_clip(0, 0.0, 1.0, "n");
            source.duration_sec = bad_duration;
            assert!(
                !insert_clip_at(&mut clips, source, 1.0, true),
                "duration {bad_duration}"
            );
            assert_eq!(clips, before, "duration {bad_duration}");
        }
        // A negative finite time clamps to the timeline start.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(insert_clip_at(
            &mut empty,
            labelled_clip(0, 0.0, 1.0, "new"),
            -5.0,
            false
        ));
        assert_eq!(empty[0].start_sec, 0.0);
    }

    #[test]
    fn overwrite_middle_replaces_range_and_trims_neighbours() {
        // p 0..2, a 2..6, b 6..10, c 10..12 on track 0; x on track 1.
        // Overwriting 4..8 trims a's right edge and b's left edge.
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "p"),
            labelled_clip(0, 2.0, 4.0, "a"),
            labelled_clip(0, 6.0, 4.0, "b"),
            labelled_clip(0, 10.0, 2.0, "c"),
            labelled_clip(1, 0.0, 20.0, "x"),
        ];
        let preceding = clips[0].clone();
        let following = clips[3].clone();
        let other_track = clips[4].clone();
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 999.0, 4.0, "new"), 4.0);
        approx(inserted, 4.0);
        assert_eq!(clips.len(), 6);
        // Outside the range, and on the other track: verbatim.
        assert_eq!(clips[0], preceding);
        assert_eq!(clips[4], following);
        assert_eq!(clips[5], other_track);
        // Left neighbour trimmed to end at the range start.
        let left = find_labelled(&clips, "a");
        approx(left.start_sec, 2.0);
        approx(left.duration_sec, 2.0);
        // Source placed exactly on the range.
        let source = find_labelled(&clips, "new");
        approx(source.start_sec, 4.0);
        approx(source.duration_sec, 4.0);
        // Right neighbour keeps its remnant from the range end.
        let right = find_labelled(&clips, "b (2)");
        approx(right.start_sec, 8.0);
        approx(right.duration_sec, 2.0);
    }

    #[test]
    fn overwrite_straddling_clip_keeps_both_remnants() {
        // One clip 0..10 overwritten over 3..5 splits into both pieces.
        let mut original = labelled_clip(0, 0.0, 10.0, "a");
        original.keyframe_secs = vec![1.0, 4.0, 9.0];
        original.peaks = Some(vec![0.25, 0.75]);
        let mut clips = vec![original];
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 2.0, "new"), 3.0);
        approx(inserted, 2.0);
        assert_eq!(clips.len(), 3);
        let left = find_labelled(&clips, "a");
        approx(left.start_sec, 0.0);
        approx(left.duration_sec, 3.0);
        // Keyframes before the cut stay; the one at 4 (inside the
        // replaced range) is gone from both pieces.
        assert_eq!(left.keyframe_secs, vec![1.0]);
        let source = find_labelled(&clips, "new");
        approx(source.start_sec, 3.0);
        approx(source.duration_sec, 2.0);
        let right = find_labelled(&clips, "a (2)");
        approx(right.start_sec, 5.0);
        approx(right.duration_sec, 5.0);
        // Right piece keyframes rebased to the cut at 5: 9 -> 4.
        assert_eq!(right.keyframe_secs, vec![4.0]);
        // Peaks carry verbatim, as in split_at_playhead.
        assert_eq!(right.peaks, Some(vec![0.25, 0.75]));
    }

    #[test]
    fn overwrite_removes_clips_fully_inside_range() {
        // a 0..2, b 2..5, c 5..6, d 6..12; overwriting 2..6 removes
        // b and c whole, and merely touches a's end and d's start.
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 2.0, 3.0, "b"),
            labelled_clip(0, 5.0, 1.0, "c"),
            labelled_clip(0, 6.0, 6.0, "d"),
        ];
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 4.0, "new"), 2.0);
        approx(inserted, 4.0);
        assert_eq!(clips.len(), 3);
        assert_eq!(
            clips.iter().map(|clip| clip.label.as_str()).collect::<Vec<_>>(),
            vec!["a", "new", "d"]
        );
        approx(find_labelled(&clips, "a").duration_sec, 2.0);
        approx(find_labelled(&clips, "new").start_sec, 2.0);
        approx(find_labelled(&clips, "new").duration_sec, 4.0);
        approx(find_labelled(&clips, "d").start_sec, 6.0);
        approx(find_labelled(&clips, "d").duration_sec, 6.0);
    }

    #[test]
    fn overwrite_at_track_edges_and_past_last_clip() {
        // At the very start of the track: no left remnant, the
        // overwritten clip keeps only its right remnant.
        let mut clips = vec![labelled_clip(0, 0.0, 6.0, "a")];
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 2.0, "new"), 0.0);
        approx(inserted, 2.0);
        assert_eq!(clips.len(), 2);
        approx(find_labelled(&clips, "new").start_sec, 0.0);
        let right = find_labelled(&clips, "a (2)");
        approx(right.start_sec, 2.0);
        approx(right.duration_sec, 4.0);

        // Past the last clip's end: the last clip keeps its left
        // remnant, nothing follows the source.
        let mut clips = vec![
            labelled_clip(0, 0.0, 3.0, "a"),
            labelled_clip(0, 3.0, 2.0, "b"),
        ];
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 4.0, "new"), 4.0);
        approx(inserted, 4.0);
        assert_eq!(clips.len(), 3);
        approx(find_labelled(&clips, "a").duration_sec, 3.0);
        let left = find_labelled(&clips, "b");
        approx(left.start_sec, 3.0);
        approx(left.duration_sec, 1.0);
        approx(find_labelled(&clips, "new").start_sec, 4.0);
        approx(find_labelled(&clips, "new").duration_sec, 4.0);

        // Exactly covering a whole clip replaces it with no remnants.
        let mut clips = vec![labelled_clip(0, 2.0, 3.0, "a")];
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 3.0, "new"), 2.0);
        approx(inserted, 3.0);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].label, "new");
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 3.0);
    }

    #[test]
    fn overwrite_on_empty_track_places_source() {
        // Empty vec: the source is simply placed, full duration back.
        let mut empty: Vec<TimelineClip> = Vec::new();
        let inserted =
            overwrite_clip_at(&mut empty, labelled_clip(1, 999.0, 2.5, "new"), 3.0);
        approx(inserted, 2.5);
        assert_eq!(empty.len(), 1);
        approx(empty[0].start_sec, 3.0);
        approx(empty[0].duration_sec, 2.5);
        assert_eq!(empty[0].track, 1);

        // Only other-track clips: they are untouched and the source
        // is appended on its own (empty) track.
        let mut clips = vec![labelled_clip(1, 0.0, 4.0, "x")];
        let other_track = clips[0].clone();
        let inserted = overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 2.0, "new"), 1.0);
        approx(inserted, 2.0);
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0], other_track);
        approx(find_labelled(&clips, "new").start_sec, 1.0);
    }

    #[test]
    fn overwrite_rejects_invalid_and_returns_zero_untouched() {
        let mut clips = vec![labelled_clip(0, 0.0, 4.0, "a")];
        let before = clips.clone();
        for bad_at in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let inserted =
                overwrite_clip_at(&mut clips, labelled_clip(0, 0.0, 1.0, "n"), bad_at);
            assert_eq!(inserted, 0.0, "at {bad_at}");
            assert_eq!(clips, before, "at {bad_at}");
        }
        for bad_duration in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut source = labelled_clip(0, 0.0, 1.0, "n");
            source.duration_sec = bad_duration;
            let inserted = overwrite_clip_at(&mut clips, source, 1.0);
            assert_eq!(inserted, 0.0, "duration {bad_duration}");
            assert_eq!(clips, before, "duration {bad_duration}");
        }
        // A negative finite time clamps to the timeline start.
        let mut empty: Vec<TimelineClip> = Vec::new();
        let inserted = overwrite_clip_at(&mut empty, labelled_clip(0, 0.0, 1.0, "new"), -2.0);
        approx(inserted, 1.0);
        assert_eq!(empty[0].start_sec, 0.0);
    }

    #[test]
    fn insert_and_overwrite_leave_linked_partners_on_other_tracks_untouched() {
        // Documented limitation (see the T1692 section docs): like the
        // existing structural ops, these edits are track-local, so a
        // `group_id` partner on another track neither shifts (ripple
        // insert) nor is replaced (overwrite).
        let mut clips = vec![
            grouped_on(0, 0.0, 4.0, "av-1"),
            grouped_on(1, 0.0, 4.0, "av-1"),
            labelled_clip(0, 6.0, 2.0, "follow"),
        ];
        let partner = clips[1].clone();
        let mut source = grouped_on(0, 0.0, 2.0, "av-1");
        source.label = "new".to_owned();
        assert!(insert_clip_at(&mut clips, source, 2.0, true));
        assert_eq!(clips.len(), 5);
        // Track 0 rippled (straddler split at 2, follower 6 -> 8)...
        approx(find_labelled(&clips, "follow").start_sec, 8.0);
        let inserted = find_labelled(&clips, "new");
        approx(inserted.start_sec, 2.0);
        assert_eq!(inserted.group_id.as_deref(), Some("av-1"));
        // ...while the track-1 partner is verbatim at its old start.
        assert_eq!(clips[3], partner);

        let mut clips = vec![grouped_on(0, 0.0, 4.0, "av-1"), grouped_on(1, 0.0, 4.0, "av-1")];
        let partner = clips[1].clone();
        let mut source = grouped_on(0, 0.0, 2.0, "av-1");
        source.label = "new".to_owned();
        approx(overwrite_clip_at(&mut clips, source, 0.0), 2.0);
        assert_eq!(clips.len(), 3);
        approx(find_labelled(&clips, "new").start_sec, 0.0);
        // The overwritten clip's right remnant keeps the group id...
        let right = &clips[1];
        approx(right.start_sec, 2.0);
        assert_eq!(right.group_id.as_deref(), Some("av-1"));
        assert_eq!(right.track, 0);
        // ...and the partner on track 1 is untouched.
        assert_eq!(clips[2], partner);
    }

    // --- T1805: ripple trim at absolute end / start --------------------------

    fn ripple_trim_base() -> Vec<TimelineClip> {
        vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 2.0, "b"),
            labelled_clip(0, 6.0, 2.0, "c"),
            labelled_clip(1, 4.0, 2.0, "x"),
        ]
    }

    #[test]
    fn ripple_trim_end_at_shifts_same_track_followers() {
        // Shorten a 0..4 -> end 2: followers starting at/after the old
        // end (b at 4, c at 6) shift left by 2; the other track and
        // a's own start are untouched.
        let mut clips = ripple_trim_base();
        let other_track = clips[3].clone();
        assert!(ripple_trim_end_at(&mut clips, 0, 2.0));
        let a = find_labelled(&clips, "a");
        approx(a.start_sec, 0.0);
        approx(a.duration_sec, 2.0);
        approx(a.end_sec(), 2.0);
        approx(find_labelled(&clips, "b").start_sec, 2.0);
        approx(find_labelled(&clips, "c").start_sec, 4.0);
        assert_eq!(clips[3], other_track);

        // Lengthen a -> end 6: followers shift right by 2.
        let mut clips = ripple_trim_base();
        assert!(ripple_trim_end_at(&mut clips, 0, 6.0));
        approx(find_labelled(&clips, "a").duration_sec, 6.0);
        approx(find_labelled(&clips, "b").start_sec, 6.0);
        approx(find_labelled(&clips, "c").start_sec, 8.0);
        approx(find_labelled(&clips, "x").start_sec, 4.0);

        // Trimming a middle clip only ripples its own followers: a
        // (preceding) and x (other track) stay put.
        let mut clips = ripple_trim_base();
        let preceding = clips[0].clone();
        assert!(ripple_trim_end_at(&mut clips, 1, 5.0));
        approx(find_labelled(&clips, "b").duration_sec, 1.0);
        approx(find_labelled(&clips, "c").start_sec, 5.0);
        assert_eq!(clips[0], preceding);

        // A same-track clip overlapping the trimmed span (starting
        // before its old end) does not shift, as in
        // `timeline::ripple_trim_clip`.
        let mut overlapping = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 2.0, 2.0, "o"),
            labelled_clip(0, 4.0, 2.0, "b"),
        ];
        assert!(ripple_trim_end_at(&mut overlapping, 0, 2.0));
        approx(find_labelled(&overlapping, "o").start_sec, 2.0);
        approx(find_labelled(&overlapping, "b").start_sec, 2.0);

        // Same end applies (`true`) and shifts nothing.
        let mut clips = ripple_trim_base();
        let before = clips.clone();
        assert!(ripple_trim_end_at(&mut clips, 0, 4.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn ripple_trim_start_at_anchors_start_and_shifts_followers() {
        // Web ripple-in semantics (see the T1805 section docs):
        // trimming b's head towards 5 shortens b by 1 from its tail —
        // its start stays anchored at 4 — and c shifts left by 1.
        let mut clips = ripple_trim_base();
        let preceding = clips[0].clone();
        let other_track = clips[3].clone();
        assert!(ripple_trim_start_at(&mut clips, 1, 5.0));
        let b = find_labelled(&clips, "b");
        approx(b.start_sec, 4.0);
        approx(b.duration_sec, 1.0);
        approx(b.end_sec(), 5.0);
        approx(find_labelled(&clips, "c").start_sec, 5.0);
        assert_eq!(clips[0], preceding);
        assert_eq!(clips[3], other_track);

        // Extending the head towards 3 lengthens b by 1 (start still
        // anchored) and pushes c right by 1.
        let mut clips = ripple_trim_base();
        assert!(ripple_trim_start_at(&mut clips, 1, 3.0));
        let b = find_labelled(&clips, "b");
        approx(b.start_sec, 4.0);
        approx(b.duration_sec, 3.0);
        approx(b.end_sec(), 7.0);
        approx(find_labelled(&clips, "c").start_sec, 7.0);
        approx(find_labelled(&clips, "x").start_sec, 4.0);

        // Trimming to the current start applies and shifts nothing.
        let mut clips = ripple_trim_base();
        let before = clips.clone();
        assert!(ripple_trim_start_at(&mut clips, 1, 4.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn ripple_trim_at_rejects_below_min_duration_untouched() {
        // End trim to a 0.05s duration: below the 0.1s floor.
        let mut clips = ripple_trim_base();
        let before = clips.clone();
        assert!(!ripple_trim_end_at(&mut clips, 0, 0.05));
        assert_eq!(clips, before);
        // Exactly at the floor applies.
        assert!(ripple_trim_end_at(&mut clips, 0, 0.1));
        approx(
            find_labelled(&clips, "a").duration_sec,
            crate::timeline::MIN_CLIP_DURATION_SEC,
        );
        approx(find_labelled(&clips, "b").start_sec, 0.1);

        // Start trim leaving a 0.05s duration (old end 6, head to
        // 5.95): below the floor, rejected untouched.
        let mut clips = ripple_trim_base();
        let before = clips.clone();
        assert!(!ripple_trim_start_at(&mut clips, 1, 5.95));
        assert_eq!(clips, before);

        // A sub-minimum clip's floor is its own duration (0.05s):
        // shrinking it at either edge is rejected untouched.
        let mut tiny = vec![
            labelled_clip(0, 4.0, 0.05, "tiny"),
            labelled_clip(0, 4.05, 2.0, "c"),
        ];
        let before = tiny.clone();
        assert!(!ripple_trim_end_at(&mut tiny, 0, 4.02));
        assert!(!ripple_trim_start_at(&mut tiny, 0, 4.04));
        assert_eq!(tiny, before);
    }

    #[test]
    fn ripple_trim_at_rejects_oob_and_non_finite_untouched() {
        let mut clips = ripple_trim_base();
        let before = clips.clone();
        assert!(!ripple_trim_end_at(&mut clips, 99, 2.0));
        assert!(!ripple_trim_end_at(&mut clips, usize::MAX, 2.0));
        assert!(!ripple_trim_start_at(&mut clips, 99, 1.0));
        assert!(!ripple_trim_start_at(&mut clips, usize::MAX, 1.0));
        for bad_edge in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!ripple_trim_end_at(&mut clips, 0, bad_edge), "end {bad_edge}");
            assert!(!ripple_trim_start_at(&mut clips, 1, bad_edge), "start {bad_edge}");
        }
        assert_eq!(clips, before);

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!ripple_trim_end_at(&mut empty, 0, 2.0));
        assert!(!ripple_trim_start_at(&mut empty, 0, 0.0));
        assert!(empty.is_empty());
    }

    // --- T1942: shift clips from time / after anchor index -------------------

    fn shift_from_base() -> Vec<TimelineClip> {
        vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 4.0, 2.0, "b"),
            labelled_clip(1, 4.0, 2.0, "x"),
            labelled_clip(0, 6.0, 1.0, "c"),
            labelled_clip(1, 9.0, 1.0, "y"),
        ]
    }

    #[test]
    fn shift_clips_from_time_shifts_at_and_after_inclusive_all_tracks() {
        // From 4.0 (inclusive) +2: b, x, c, y move on both tracks;
        // a (starting before) is carried verbatim.
        let mut clips = shift_from_base();
        let before_a = clips[0].clone();
        assert_eq!(shift_clips_from_time(&mut clips, 4.0, 2.0, None), 4);
        assert_eq!(clips.len(), 5);
        assert_eq!(clips[0], before_a);
        approx(find_labelled(&clips, "b").start_sec, 6.0);
        approx(find_labelled(&clips, "x").start_sec, 6.0);
        approx(find_labelled(&clips, "c").start_sec, 8.0);
        approx(find_labelled(&clips, "y").start_sec, 11.0);
        // Only starts change: durations are verbatim.
        approx(find_labelled(&clips, "b").duration_sec, 2.0);
        approx(find_labelled(&clips, "c").duration_sec, 1.0);
        approx(find_labelled(&clips, "y").duration_sec, 1.0);
    }

    #[test]
    fn shift_clips_from_time_track_filter_and_no_matches() {
        let mut clips = shift_from_base();
        let other_track = clips[2].clone();
        let last = clips[4].clone();
        // Track 0 only: b and c shift left by 1; track-1 clips stay.
        assert_eq!(shift_clips_from_time(&mut clips, 4.0, -1.0, Some(0)), 2);
        approx(find_labelled(&clips, "b").start_sec, 3.0);
        approx(find_labelled(&clips, "c").start_sec, 5.0);
        assert_eq!(clips[2], other_track);
        assert_eq!(clips[4], last);

        // Unknown track, and a from past every start: 0, untouched.
        let before = clips.clone();
        assert_eq!(shift_clips_from_time(&mut clips, 0.0, 5.0, Some(99)), 0);
        assert_eq!(shift_clips_from_time(&mut clips, 1000.0, 5.0, None), 0);
        assert_eq!(clips, before);

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(shift_clips_from_time(&mut empty, 0.0, 1.0, None), 0);
        assert!(empty.is_empty());
    }

    #[test]
    fn shift_clips_from_time_clamps_per_clip_and_zero_or_non_finite() {
        // Per-clip clamp: 1.0 -> 0.0 (clamped), 3.0 -> 0.5, and a
        // clip already at 0.0 stays at 0.0 but still counts as
        // applied (move_group_by's counting rule).
        let mut clips = vec![
            clip_on(0, 1.0, 1.0),
            clip_on(0, 3.0, 1.0),
            clip_on(0, 0.0, 1.0),
        ];
        assert_eq!(shift_clips_from_time(&mut clips, 0.0, -2.5, None), 3);
        approx(clips[0].start_sec, 0.0);
        approx(clips[1].start_sec, 0.5);
        assert_eq!(clips[2].start_sec, 0.0);

        // Zero delta: full matched count, verbatim (like
        // nudge_clip / move_group_by).
        let mut clips = shift_from_base();
        let before = clips.clone();
        assert_eq!(shift_clips_from_time(&mut clips, 4.0, 0.0, None), 4);
        assert_eq!(clips, before);

        // Non-finite in either parameter: 0 and untouched.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = shift_from_base();
            let before = clips.clone();
            assert_eq!(
                shift_clips_from_time(&mut clips, bad, 1.0, None),
                0,
                "from {bad}"
            );
            assert_eq!(
                shift_clips_from_time(&mut clips, 0.0, bad, None),
                0,
                "delta {bad}"
            );
            assert_eq!(clips, before);
        }
    }

    #[test]
    fn shift_clips_from_time_sanitizes_starts_and_from_and_skips_straddlers() {
        // A clip starting before `from` never moves, even when its
        // span extends far past it (start-based matching, no split).
        let mut clips = vec![labelled_clip(0, 2.0, 10.0, "straddle")];
        let before = clips.clone();
        assert_eq!(shift_clips_from_time(&mut clips, 5.0, 1.0, None), 0);
        assert_eq!(clips, before);

        // Negative finite `from` sanitizes to 0.0; stored NaN / -5
        // starts likewise sanitize to 0.0 and match, moving +2.
        let mut clips = vec![
            labelled_clip(0, 0.5, 1.0, "b"),
            labelled_clip(1, 0.0, 1.0, "nan"),
            labelled_clip(1, 0.0, 1.0, "neg"),
        ];
        clips[1].start_sec = f32::NAN;
        clips[2].start_sec = -5.0;
        assert_eq!(shift_clips_from_time(&mut clips, -5.0, 2.0, None), 3);
        approx(clips[0].start_sec, 2.5);
        approx(clips[1].start_sec, 2.0);
        approx(clips[2].start_sec, 2.0);

        // A NaN start sanitizes to 0.0, so it is before a positive
        // `from` and stays verbatim; a zero delta over it is also
        // verbatim while still returning the matched count.
        let mut clips = vec![labelled_clip(0, 0.0, 1.0, "nan")];
        clips[0].start_sec = f32::NAN;
        assert_eq!(shift_clips_from_time(&mut clips, 1.0, 2.0, None), 0);
        assert!(clips[0].start_sec.is_nan());
        assert_eq!(shift_clips_from_time(&mut clips, 0.0, 0.0, None), 1);
        assert!(clips[0].start_sec.is_nan());
    }

    fn shift_after_base() -> Vec<TimelineClip> {
        // Anchor at index 2: track 0, 2..4 (sanitized end 4.0).
        vec![
            labelled_clip(0, 8.0, 1.0, "after-gap"),
            labelled_clip(1, 6.0, 1.0, "other-track"),
            labelled_clip(0, 2.0, 2.0, "anchor"),
            labelled_clip(0, 4.0, 1.0, "touching"),
            labelled_clip(0, 3.0, 1.0, "overlapping"),
            labelled_clip(0, 0.0, 1.0, "before"),
            labelled_clip(0, 5.0, 1.0, "just-after"),
        ]
    }

    #[test]
    fn shift_clips_after_index_shifts_strict_followers_same_track_only() {
        // Strictly after the anchor end (4.0), same track,
        // temporal not slice order: "after-gap" (index 0) and
        // "just-after" move; the anchor, a clip touching the
        // anchor end exactly, an overlapping clip, an earlier
        // clip and the other track are untouched.
        let mut clips = shift_after_base();
        let anchor = clips[2].clone();
        let touching = clips[3].clone();
        let other_track = clips[1].clone();
        assert_eq!(shift_clips_after_index(&mut clips, 2, 1.5), 2);
        approx(find_labelled(&clips, "after-gap").start_sec, 9.5);
        approx(find_labelled(&clips, "just-after").start_sec, 6.5);
        assert_eq!(clips[2], anchor);
        assert_eq!(clips[3], touching);
        assert_eq!(clips[1], other_track);
        approx(find_labelled(&clips, "overlapping").start_sec, 3.0);
        approx(find_labelled(&clips, "before").start_sec, 0.0);
        approx(find_labelled(&clips, "just-after").duration_sec, 1.0);
    }

    #[test]
    fn shift_clips_after_index_clamps_and_rejects_bad_inputs_untouched() {
        // Per-clip clamp on a leftward shift: 1.5 -> 0.0, 3.0 -> 1.0;
        // the clip touching the anchor end (1.0) is excluded.
        let mut clips = vec![
            labelled_clip(0, 0.0, 1.0, "anchor"),
            labelled_clip(0, 1.0, 1.0, "touching"),
            labelled_clip(0, 1.5, 1.0, "near"),
            labelled_clip(0, 3.0, 1.0, "far"),
        ];
        assert_eq!(shift_clips_after_index(&mut clips, 0, -2.0), 2);
        approx(find_labelled(&clips, "touching").start_sec, 1.0);
        approx(find_labelled(&clips, "near").start_sec, 0.0);
        approx(find_labelled(&clips, "far").start_sec, 1.0);

        // Bad index, non-finite delta: 0 and untouched. Zero delta:
        // follower count (2 in this layout) and untouched.
        let mut clips = shift_after_base();
        let before = clips.clone();
        assert_eq!(shift_clips_after_index(&mut clips, 99, 1.0), 0);
        assert_eq!(shift_clips_after_index(&mut clips, usize::MAX, 1.0), 0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(shift_clips_after_index(&mut clips, 2, bad), 0, "delta {bad}");
        }
        assert_eq!(clips, before);
        assert_eq!(shift_clips_after_index(&mut clips, 2, 0.0), 2);
        assert_eq!(clips, before);

        let mut empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(shift_clips_after_index(&mut empty, 0, 1.0), 0);
        assert!(empty.is_empty());
    }

    #[test]
    fn shift_clips_after_index_sanitizes_anchor_span() {
        // Anchor duration +inf sanitizes to 0.0, so its end is its
        // start (3.0): the touching clip at 3.0 stays, 3.5 moves.
        // The anchor is never rewritten (duration stays infinite).
        let mut clips = vec![
            labelled_clip(0, 3.0, 1.0, "anchor"),
            labelled_clip(0, 3.0, 1.0, "touching"),
            labelled_clip(0, 3.5, 1.0, "after"),
            labelled_clip(1, 9.0, 1.0, "other"),
        ];
        clips[0].duration_sec = f32::INFINITY;
        assert_eq!(shift_clips_after_index(&mut clips, 0, 1.0), 1);
        assert!(clips[0].duration_sec.is_infinite());
        approx(find_labelled(&clips, "touching").start_sec, 3.0);
        approx(find_labelled(&clips, "after").start_sec, 4.5);
        approx(find_labelled(&clips, "other").start_sec, 9.0);

        // NaN anchor start/duration sanitize to an end of 0.0: a
        // follower at 0.0 is not strictly after it and stays, one
        // at 0.5 moves; the anchor's NaN start survives verbatim.
        let mut clips = vec![
            labelled_clip(0, 0.0, 1.0, "anchor"),
            labelled_clip(0, 0.0, 1.0, "at-end"),
            labelled_clip(0, 0.5, 1.0, "after"),
        ];
        clips[0].start_sec = f32::NAN;
        clips[0].duration_sec = f32::NAN;
        assert_eq!(shift_clips_after_index(&mut clips, 0, 2.0), 1);
        assert!(clips[0].start_sec.is_nan());
        approx(find_labelled(&clips, "at-end").start_sec, 0.0);
        approx(find_labelled(&clips, "after").start_sec, 2.5);
    }

    // --- T1995: append at track end -------------------------------------------

    #[test]
    fn append_clip_at_track_end_empty_vec_starts_at_zero() {
        let mut clips: Vec<TimelineClip> = Vec::new();
        // The incoming stored start (99.0) is ignored.
        let placed = append_clip_at_track_end(&mut clips, labelled_clip(2, 99.0, 3.0, "new"));
        approx(placed, 0.0);
        assert_eq!(clips.len(), 1);
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 3.0);
        assert_eq!(clips[0].track, 2);
        assert_eq!(clips[0].label, "new");
    }

    #[test]
    fn append_clip_at_track_end_ignores_other_tracks() {
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(1, 0.0, 100.0, "x"),
            labelled_clip(1, 50.0, 50.0, "y"),
        ];
        let before_a = clips[0].clone();
        let before_x = clips[1].clone();
        let before_y = clips[2].clone();

        // Track 0's end is 4.0; the far-later track-1 ends do not count.
        let placed =
            append_clip_at_track_end(&mut clips, labelled_clip(0, 0.0, 2.0, "b"));
        approx(placed, 4.0);
        assert_eq!(clips.len(), 4);
        approx(find_labelled(&clips, "b").start_sec, 4.0);
        assert_eq!(clips[0], before_a);
        assert_eq!(clips[1], before_x);
        assert_eq!(clips[2], before_y);

        // Appending on track 1 instead lands after its own end (100.0).
        let placed =
            append_clip_at_track_end(&mut clips, labelled_clip(1, 0.0, 1.0, "z"));
        approx(placed, 100.0);
        approx(find_labelled(&clips, "z").start_sec, 100.0);
        assert_eq!(clips.len(), 5);
    }

    #[test]
    fn append_clip_at_track_end_uses_max_end_not_last_in_slice() {
        // Max-end pin: the same-track clip stored last in the slice
        // ("trailing-slice", end 4.0) is NOT the one ending latest;
        // "furthest" (stored first) ends at 10.0, so the append is
        // gap-free after that end, with the other track ignored.
        let mut clips = vec![
            labelled_clip(0, 8.0, 2.0, "furthest"),
            labelled_clip(0, 0.0, 3.0, "earlier"),
            labelled_clip(0, 3.0, 1.0, "trailing-slice"),
            labelled_clip(1, 0.0, 50.0, "other-track"),
        ];
        let placed = append_clip_at_track_end(&mut clips, labelled_clip(0, 123.0, 2.5, "new"));
        approx(placed, 10.0);
        assert_eq!(clips.len(), 5);
        let new = find_labelled(&clips, "new");
        approx(new.start_sec, 10.0);
        approx(new.duration_sec, 2.5);
        // Pushed at the vec end; existing clips keep their places.
        assert_eq!(clips.last().map(|c| c.label.as_str()), Some("new"));
        assert_eq!(clips[0].label, "furthest");

        // A second append follows gap-free after the first (12.5).
        let placed = append_clip_at_track_end(&mut clips, labelled_clip(0, 0.0, 1.0, "next"));
        approx(placed, 12.5);
        approx(find_labelled(&clips, "next").start_sec, 12.5);
    }

    #[test]
    fn append_clip_at_track_end_sanitizes_existing_ends() {
        // An infinite stored duration sanitizes to 0.0 (end = its
        // start, 20.0) via edit_clip_span_sec, and the stored clip
        // itself is carried verbatim (still infinite afterwards).
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 20.0, 1.0, "bad-duration"),
        ];
        clips[1].duration_sec = f32::INFINITY;
        let placed = append_clip_at_track_end(&mut clips, labelled_clip(0, 0.0, 1.0, "new"));
        approx(placed, 20.0);
        assert!(clips[1].duration_sec.is_infinite());
        approx(find_labelled(&clips, "new").start_sec, 20.0);
    }

    // --- T2033: clips overlapping a range --------------------------------------

    fn overlap_range_base() -> Vec<TimelineClip> {
        // Slice order is deliberately not temporal order.
        vec![
            labelled_clip(0, 0.0, 2.0, "ends-at-start"), // 0..2
            labelled_clip(0, 6.0, 2.0, "starts-at-end"), // 6..8
            labelled_clip(0, 1.0, 2.0, "straddles-left"), // 1..3
            labelled_clip(1, 2.0, 4.0, "other-track"), // track 1, 2..6
            labelled_clip(0, 5.0, 3.0, "straddles-right"), // 5..8
            labelled_clip(0, 3.0, 1.0, "inside"),       // 3..4
            labelled_clip(0, 0.0, 10.0, "contains"),     // 0..10
            labelled_clip(0, 0.0, 1.0, "before"),        // 0..1
            labelled_clip(0, 8.0, 1.0, "after"),         // 8..9
            labelled_clip(0, 4.0, 0.0, "zero-inside"),   // 4..4
        ]
    }

    #[test]
    fn clips_overlapping_range_positive_overlap_excludes_touching() {
        let clips = overlap_range_base();
        // [2, 6) on track 0: straddles-left, straddles-right,
        // inside and contains positively overlap, reported in
        // slice order. ends-at-start (ends at 2.0),
        // starts-at-end (starts at 6.0), before/after
        // (disjoint), zero-inside (empty span within the
        // range) and the track-1 clip are excluded.
        assert_eq!(
            clips_overlapping_range(&clips, 0, 2.0, 6.0),
            vec![2, 4, 5, 6]
        );
        assert!(any_clip_overlapping(&clips, 0, 2.0, 6.0));
        // Another track only sees its own clip.
        assert_eq!(clips_overlapping_range(&clips, 1, 2.0, 6.0), vec![3]);
        assert!(any_clip_overlapping(&clips, 1, 5.9, 6.0));
        // At [6, 8) the clip starting at 6.0 positively
        // overlaps, along with straddles-right and contains.
        assert_eq!(
            clips_overlapping_range(&clips, 0, 6.0, 8.0),
            vec![1, 4, 6]
        );
        // A range only touched on both sides matches nothing:
        // left ends at 2.0 exactly, right starts at 4.0.
        let touching = vec![
            labelled_clip(0, 0.0, 2.0, "left"),
            labelled_clip(0, 4.0, 2.0, "right"),
        ];
        assert_eq!(
            clips_overlapping_range(&touching, 0, 2.0, 4.0),
            Vec::<usize>::new()
        );
        assert!(!any_clip_overlapping(&touching, 0, 2.0, 4.0));
        // Empty slice, a range past every clip, and an
        // unknown track all match nothing.
        let empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(
            clips_overlapping_range(&empty, 0, 0.0, 10.0),
            Vec::<usize>::new()
        );
        assert!(!any_clip_overlapping(&empty, 0, 0.0, 10.0));
        assert_eq!(
            clips_overlapping_range(&clips, 0, 100.0, 200.0),
            Vec::<usize>::new()
        );
        assert!(!any_clip_overlapping(&clips, 99, 0.0, 100.0));
    }

    #[test]
    fn clips_overlapping_range_invalid_swapped_bounds_are_empty() {
        let clips = overlap_range_base();
        // Non-finite, negative, swapped and empty bounds are
        // invalid: empty / false, never clamped or swapped.
        for (start_sec, end_sec) in [
            (f64::NAN, 6.0),
            (2.0, f64::NAN),
            (f64::INFINITY, 6.0),
            (2.0, f64::INFINITY),
            (f64::NEG_INFINITY, 6.0),
            (2.0, f64::NEG_INFINITY),
            (-1.0, 6.0),
            (2.0, -1.0),
            (6.0, 2.0),
            (2.0, 2.0),
        ] {
            assert_eq!(
                clips_overlapping_range(&clips, 0, start_sec, end_sec),
                Vec::<usize>::new(),
                "bounds {start_sec}..{end_sec}"
            );
            assert!(
                !any_clip_overlapping(&clips, 0, start_sec, end_sec),
                "bounds {start_sec}..{end_sec}"
            );
        }
    }

    #[test]
    fn clips_overlapping_range_sanitizes_spans_via_edit_clip_span_sec() {
        // Stored spans sanitize via edit_clip_span_sec: a NaN
        // start counts from 0.0 (0..3), a negative start
        // counts from 0.0 (0..4), while a negative or infinite
        // duration counts as 0.0 (empty span, never matches).
        let mut clips = vec![
            labelled_clip(0, 0.0, 3.0, "nan-start"),
            labelled_clip(0, 2.5, 1.0, "neg-duration"),
            labelled_clip(0, 2.5, 1.0, "inf-duration"),
            labelled_clip(0, 0.0, 4.0, "neg-start"),
        ];
        clips[0].start_sec = f32::NAN;
        clips[1].duration_sec = -1.0;
        clips[2].duration_sec = f32::INFINITY;
        clips[3].start_sec = -5.0;
        assert_eq!(clips_overlapping_range(&clips, 0, 2.0, 4.0), vec![0, 3]);
        assert!(any_clip_overlapping(&clips, 0, 2.0, 4.0));
        // Still stored verbatim: the query sanitizes only for
        // matching, via the shared helper.
        assert!(clips[0].start_sec.is_nan());
        approx(clips[1].duration_sec, -1.0);
        assert!(clips[2].duration_sec.is_infinite());
        approx(clips[3].start_sec, -5.0);
    }

    // --- T2171: clips touching a time at either edge ---------------------------

    #[test]
    fn clips_touching_at_time_matches_start_and_end_on_all_tracks() {
        // Slice order is deliberately not temporal order, and the
        // query has no track filter.
        let clips = vec![
            labelled_clip(0, 0.0, 2.0, "ends-at-2"),   // 0..2
            labelled_clip(1, 2.0, 3.0, "starts-at-2"), // track 1, 2..5
            labelled_clip(0, 0.0, 10.0, "contains"),   // 0..10 (interior)
            labelled_clip(0, 3.0, 1.0, "after"),       // 3..4
            labelled_clip(0, 0.0, 1.0, "before"),      // 0..1
        ];
        // Exactly on the join: the clip ending at 2.0 and the
        // (other-track) clip starting at 2.0, in slice order. The
        // containing clip does not count — only edges touch.
        assert_eq!(clips_touching_at_time(&clips, 2.0), vec![0, 1]);
        // A lone end edge each.
        assert_eq!(clips_touching_at_time(&clips, 5.0), vec![1]);
        assert_eq!(clips_touching_at_time(&clips, 1.0), vec![4]);
        // 0.0 is the start of "ends-at-2", "contains" and "before".
        assert_eq!(clips_touching_at_time(&clips, 0.0), vec![0, 2, 4]);
        // Inside a clip but touching no edge, and past every clip.
        assert_eq!(clips_touching_at_time(&clips, 7.5), Vec::<usize>::new());
        assert_eq!(clips_touching_at_time(&clips, 100.0), Vec::<usize>::new());
        // Empty slice.
        let empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(clips_touching_at_time(&empty, 2.0), Vec::<usize>::new());
    }

    #[test]
    fn clips_touching_at_time_eps_boundary_is_inclusive() {
        let clips = vec![
            labelled_clip(0, 0.0, 2.0, "left"),  // 0..2
            labelled_clip(0, 2.0, 2.0, "right"), // 2..4
            labelled_clip(0, 5.0, 1.0, "far"),   // 5..6
        ];
        // Within half the tolerance of the shared 2.0 edge, on
        // either side: both neighbours still touch.
        assert_eq!(clips_touching_at_time(&clips, 2.0 + 5e-5), vec![0, 1]);
        assert_eq!(clips_touching_at_time(&clips, 2.0 - 5e-5), vec![0, 1]);
        // Twice the tolerance away: neither edge touches.
        assert_eq!(
            clips_touching_at_time(&clips, 2.0 + 2e-4),
            Vec::<usize>::new()
        );
        assert_eq!(
            clips_touching_at_time(&clips, 2.0 - 2e-4),
            Vec::<usize>::new()
        );
        // Exactly one tolerance from an edge counts (inclusive):
        // the start edge at 0.0, hit at exactly
        // `TOUCHING_AT_TIME_EPS_SEC`, and a hair past a start edge.
        assert_eq!(
            clips_touching_at_time(&clips, TOUCHING_AT_TIME_EPS_SEC),
            vec![0]
        );
        assert_eq!(
            clips_touching_at_time(&clips, 5.0 - TOUCHING_AT_TIME_EPS_SEC),
            vec![2]
        );
        assert_eq!(
            clips_touching_at_time(&clips, 2.0 * TOUCHING_AT_TIME_EPS_SEC),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn clips_touching_at_time_nonfinite_empty_and_sanitizes_spans() {
        // Stored spans sanitize via edit_clip_span_sec: a NaN
        // start counts from 0.0 (0..3), a negative or infinite
        // duration counts as 0.0 (empty span at its start, 3..3).
        let mut clips = vec![
            labelled_clip(0, 0.0, 3.0, "nan-start"),
            labelled_clip(0, 3.0, 1.0, "neg-duration"),
            labelled_clip(0, 3.0, 1.0, "inf-duration"),
        ];
        clips[0].start_sec = f32::NAN;
        clips[1].duration_sec = -1.0;
        clips[2].duration_sec = f32::INFINITY;
        // At 3.0: "nan-start" ends there and both empty spans sit
        // there — each index reported once, even though the empty
        // clips match on both edges.
        assert_eq!(clips_touching_at_time(&clips, 3.0), vec![0, 1, 2]);
        // At 0.0 only the sanitized start of "nan-start" touches.
        assert_eq!(clips_touching_at_time(&clips, 0.0), vec![0]);
        // Non-finite times match nothing.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                clips_touching_at_time(&clips, bad),
                Vec::<usize>::new(),
                "time {bad}"
            );
        }
        // The query is pure: stored values are carried verbatim.
        assert!(clips[0].start_sec.is_nan());
        approx(clips[1].duration_sec, -1.0);
        assert!(clips[2].duration_sec.is_infinite());
    }

    // --- T2071: duplicate clips at an offset ----------------------------------

    #[test]
    fn duplicate_clips_at_offset_appends_in_input_order_and_returns_indices() {
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(1, 2.0, 4.0, "b"),
            labelled_clip(0, 6.0, 2.0, "c"),
        ];
        let before = clips.clone();
        let mut mint_calls: Vec<usize> = Vec::new();
        // Input order is deliberately not sorted: c copies before a.
        let new_indices = duplicate_clips_at_offset(&mut clips, &[2, 0], 10.0, |n| {
            mint_calls.push(n);
            format!("minted-{n}")
        });
        // Copies are appended after the three originals, in input
        // order, and the returned indices name them in that order.
        assert_eq!(new_indices, vec![3, 4]);
        assert_eq!(clips.len(), 5);
        assert_eq!(&clips[..3], &before[..], "originals untouched");
        assert_eq!(mint_calls, vec![0, 1], "minted in copied order");
        // First copy is of c (index 2), shifted by the offset.
        assert_eq!(clips[3].label, "c");
        approx(clips[3].start_sec, 16.0);
        approx(clips[3].duration_sec, 2.0);
        assert_eq!(clips[3].track, 0);
        assert_eq!(clips[3].group_id.as_deref(), Some("minted-0"));
        // Second copy is of a (index 0).
        assert_eq!(clips[4].label, "a");
        approx(clips[4].start_sec, 10.0);
        approx(clips[4].duration_sec, 2.0);
        assert_eq!(clips[4].group_id.as_deref(), Some("minted-1"));
    }

    #[test]
    fn duplicate_clips_at_offset_clamps_and_sanitizes_copy_starts() {
        // Negative offset clamps the copy's start at 0.0.
        let mut clips = vec![labelled_clip(0, 1.0, 2.0, "a")];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], -5.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        assert_eq!(clips[1].start_sec, 0.0);
        approx(clips[0].start_sec, 1.0);

        // An unsanitised stored start sanitizes for the copy's
        // computation; the original's stored start is carried verbatim.
        let mut clips = vec![labelled_clip(0, 2.0, 2.0, "a")];
        clips[0].start_sec = f32::NAN;
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 1.5, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        // NaN start sanitizes to 0.0, plus the 1.5 offset.
        approx(clips[1].start_sec, 1.5);
        assert!(clips[0].start_sec.is_nan(), "original untouched");

        // A zero offset still applies the sanitizing formula to the copy.
        let mut clips = vec![labelled_clip(0, 2.0, 2.0, "a")];
        clips[0].start_sec = -3.0;
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 0.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        assert_eq!(clips[1].start_sec, 0.0, "negative start sanitizes to 0.0");
        approx(clips[0].start_sec, -3.0);

        // A sum past f32::MAX caps there instead of becoming infinite.
        let mut clips = vec![labelled_clip(0, f32::MAX, 2.0, "a")];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 1.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        assert_eq!(clips[1].start_sec, f32::MAX);
        assert!(clips[1].start_sec.is_finite());
    }

    #[test]
    fn duplicate_clips_at_offset_non_finite_offset_is_empty_and_untouched() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = vec![
                labelled_clip(0, 0.0, 2.0, "a"),
                labelled_clip(0, 2.0, 4.0, "b"),
            ];
            let before = clips.clone();
            let mut mint_calls: Vec<usize> = Vec::new();
            let new_indices =
                duplicate_clips_at_offset(&mut clips, &[0, 1], bad, |n| {
                    mint_calls.push(n);
                    format!("m{n}")
                });
            assert_eq!(new_indices, Vec::<usize>::new(), "offset {bad}");
            assert_eq!(clips, before, "offset {bad}");
            assert!(mint_calls.is_empty(), "offset {bad}: mint never called");
        }
    }

    #[test]
    fn duplicate_clips_at_offset_skips_oob_without_minting() {
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 2.0, 4.0, "b"),
        ];
        let before = clips.clone();
        let mut mint_calls: Vec<usize> = Vec::new();
        // Out-of-range entries interleaved with valid ones: they are
        // skipped and consume no mint position, so mint arguments
        // stay contiguous over the copies made (b first, then a).
        let new_indices = duplicate_clips_at_offset(&mut clips, &[99, 1, 98, 0], 1.0, |n| {
            mint_calls.push(n);
            format!("minted-{n}")
        });
        assert_eq!(new_indices, vec![2, 3]);
        assert_eq!(mint_calls, vec![0, 1]);
        assert_eq!(&clips[..2], &before[..], "originals untouched");
        assert_eq!(clips[2].label, "b");
        approx(clips[2].start_sec, 3.0);
        assert_eq!(clips[2].group_id.as_deref(), Some("minted-0"));
        assert_eq!(clips[3].label, "a");
        approx(clips[3].start_sec, 1.0);
        assert_eq!(clips[3].group_id.as_deref(), Some("minted-1"));

        // Empty indices and all-out-of-range indices copy nothing,
        // leave the vec untouched and never mint.
        let empty_indices: &[usize] = &[];
        let oob_indices: &[usize] = &[2, 7];
        for indices in [empty_indices, oob_indices] {
            let mut clips = before.clone();
            let mut mint_calls: Vec<usize> = Vec::new();
            let new_indices =
                duplicate_clips_at_offset(&mut clips, indices, 1.0, |n| {
                    mint_calls.push(n);
                    format!("m{n}")
                });
            assert_eq!(new_indices, Vec::<usize>::new(), "indices {indices:?}");
            assert_eq!(clips, before, "indices {indices:?}");
            assert!(mint_calls.is_empty(), "indices {indices:?}");
        }

        // An index listed twice copies twice (input order taken
        // literally), each copy minting its own position.
        let mut clips = vec![labelled_clip(0, 0.0, 2.0, "a")];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0, 0], 5.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1, 2]);
        assert_eq!(clips[1].label, "a");
        assert_eq!(clips[2].label, "a");
        approx(clips[1].start_sec, 5.0);
        approx(clips[2].start_sec, 5.0);
        assert_eq!(clips[1].group_id.as_deref(), Some("m0"));
        assert_eq!(clips[2].group_id.as_deref(), Some("m1"));
    }

    #[test]
    fn duplicate_clips_at_offset_copies_verbatim_apart_from_start_and_group_id() {
        let original = labelled_clip(1, 2.0, 3.0, "src")
            .with_peaks(vec![0.1, 0.2, 0.3])
            .with_keyframes(vec![0.0, 1.5])
            .with_group_id("av-1")
            .with_speed_rate(2.0);
        let mut clips = vec![original.clone()];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 4.0, |_| "fresh-group".to_owned());
        assert_eq!(new_indices, vec![1]);
        // Identical to the original apart from the shifted start and
        // the minted id in group_id (the copy does not stay linked
        // to the source group "av-1").
        let mut expected = original.clone();
        expected.start_sec = 6.0;
        expected.group_id = Some("fresh-group".to_owned());
        assert_eq!(clips[1], expected);
        assert_eq!(clips[0], original, "original untouched");

        // An empty minted id stores None, mirroring with_group_id.
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 4.0, |_| String::new());
        assert_eq!(new_indices, vec![2]);
        assert_eq!(clips[2].group_id, None);
        approx(clips[2].start_sec, 6.0);
        assert_eq!(clips[2].label, "src");
    }

    #[test]
    fn duplicate_clips_at_offset_copies_volume() {
        // T2737: a duplicate keeps the original's clip gain verbatim.
        let mut clips = vec![labelled_clip(0, 0.0, 2.0, "a").with_volume(0.25)];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 4.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        approx(clips[0].volume, 0.25);
        approx(clips[1].volume, 0.25);

        // Default unity when unset.
        let mut clips = vec![labelled_clip(0, 0.0, 2.0, "a")];
        let new_indices =
            duplicate_clips_at_offset(&mut clips, &[0], 4.0, |n| format!("m{n}"));
        assert_eq!(new_indices, vec![1]);
        assert_eq!(clips[1].volume, 1.0);
    }

    // --- T2092: delete clips at slice indices --------------------------------

    #[test]
    fn delete_clips_at_indices_mixed_duplicate_oob_and_unordered() {
        // Mixed input: unsorted, duplicated and out-of-range indices
        // together. Distinct valid positions are 4 (e), 2 (c) and
        // 0 (a); the repeat of 2 counts once, 99 and usize::MAX are
        // ignored, and input order must not matter.
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(1, 2.0, 2.0, "b"),
            labelled_clip(0, 4.0, 2.0, "c"),
            labelled_clip(1, 6.0, 2.0, "d"),
            labelled_clip(0, 8.0, 2.0, "e"),
        ];
        let before = clips.clone();
        let removed =
            delete_clips_at_indices(&mut clips, &[4, 2, 99, 2, 0, usize::MAX, 2]);
        assert_eq!(removed, 3);
        // Survivors b and d keep their relative order, are carried
        // verbatim (no ripple shifting of followers), and only the
        // three distinct valid clips are gone.
        assert_eq!(clips, vec![before[1].clone(), before[3].clone()]);
        let labels: Vec<&str> = clips.iter().map(|clip| clip.label.as_str()).collect();
        assert_eq!(labels, vec!["b", "d"]);
    }

    #[test]
    fn delete_clips_at_indices_order_does_not_matter() {
        // The same set addressed in ascending, descending and
        // shuffled order removes exactly the same clips: descending
        // removal inside the op makes every ordering equivalent
        // (an ascending-op removal would delete the wrong clips or
        // panic here).
        let make_clips = || {
            vec![
                labelled_clip(0, 0.0, 2.0, "a"),
                labelled_clip(0, 2.0, 2.0, "b"),
                labelled_clip(0, 4.0, 2.0, "c"),
                labelled_clip(0, 6.0, 2.0, "d"),
            ]
        };
        for indices in [&[1, 3][..], &[3, 1][..], &[3, 1, 3, 1][..]] {
            let mut clips = make_clips();
            let before = clips.clone();
            assert_eq!(delete_clips_at_indices(&mut clips, indices), 2);
            assert_eq!(clips, vec![before[0].clone(), before[2].clone()]);
        }
        // Deleting every clip (shuffled, with a duplicate) empties
        // the vec and counts each clip once.
        let mut clips = make_clips();
        assert_eq!(delete_clips_at_indices(&mut clips, &[2, 0, 3, 1, 1]), 4);
        assert!(clips.is_empty());
    }

    #[test]
    fn delete_clips_at_indices_empty_and_all_oob_are_zero_untouched() {
        let mut clips = vec![
            labelled_clip(0, 0.0, 2.0, "a"),
            labelled_clip(0, 2.0, 2.0, "b"),
        ];
        let before = clips.clone();
        // Empty indices: nothing to do, vec untouched.
        assert_eq!(delete_clips_at_indices(&mut clips, &[]), 0);
        assert_eq!(clips, before);
        // All out of range (including a repeat): still 0, untouched.
        assert_eq!(delete_clips_at_indices(&mut clips, &[2, 99, 99]), 0);
        assert_eq!(clips, before);
        // An empty vec has no valid index at all.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(delete_clips_at_indices(&mut empty, &[0, 1]), 0);
        assert!(empty.is_empty());
    }

    // --- T2120: split clips at multiple times -------------------------------

    #[test]
    fn split_clips_at_times_two_cuts_one_clip_into_three_pieces() {
        // One clip 0..10 cut at 3 and 7 (given unsorted: times are
        // processed in ascending sanitized order, each re-finding the
        // clip containing it after the previous cut inserted a piece).
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "clip")];
        let splits = split_clips_at_times(&mut clips, &[7.0, 3.0]);
        assert_eq!(splits, 2);
        assert_eq!(clips.len(), 3);
        // 0..3, 3..7, 7..10 — durations sum back to the original 10.
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 4.0);
        approx(clips[2].start_sec, 7.0);
        approx(clips[2].duration_sec, 3.0);
        let total: f32 = clips.iter().map(|clip| clip.duration_sec).sum();
        approx(total, 10.0);
        // Sequential split_at_playhead-style labels: the second cut
        // lands in the first right piece ("clip (2)"), so its right
        // piece derives "clip (2) (2)".
        assert_eq!(clips[0].label, "clip");
        assert_eq!(clips[1].label, "clip (2)");
        assert_eq!(clips[2].label, "clip (2) (2)");
    }

    #[test]
    fn split_clips_at_times_propagates_volume_to_every_piece() {
        // T2737: the clip gain is a whole-clip scalar, so every piece
        // of a split keeps the parent's `volume` verbatim — never a
        // reset to unity (the web split likewise spreads
        // `...clip` into both fragments in `createClipFragment`,
        // `packages/core/src/editing/clip-fragments.ts`, with the
        // volume-automation curve re-based on `clip.volume`).
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "clip").with_volume(2.5)];
        assert_eq!(split_clips_at_times(&mut clips, &[7.0, 3.0]), 2);
        assert_eq!(clips.len(), 3);
        for piece in &clips {
            approx(piece.volume, 2.5);
        }
        // Default unity when unset: a clip built without
        // `with_volume` (`TimelineClip::new`'s `1.0`) splits into
        // pieces still at unity, not silence.
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "clip")];
        assert_eq!(clips[0].volume, 1.0);
        assert_eq!(split_clips_at_times(&mut clips, &[4.0]), 1);
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].volume, 1.0);
        assert_eq!(clips[1].volume, 1.0);
    }

    #[test]
    fn split_clips_at_times_cuts_in_two_clips_after_index_shift() {
        // a 0..4 cut at 2, b 4..8 cut at 6: the second cut must still
        // find b (indices shifted by the first split's insertion).
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
            labelled_clip(1, 0.0, 8.0, "x"),
        ];
        let other_track = clips[2].clone();
        let splits = split_clips_at_times(&mut clips, &[6.0, 2.0]);
        assert_eq!(splits, 2);
        assert_eq!(clips.len(), 5);
        for (piece, (start, duration)) in clips[..4]
            .iter()
            .zip([(0.0, 2.0), (2.0, 2.0), (4.0, 2.0), (6.0, 2.0)])
        {
            approx(piece.start_sec, start);
            approx(piece.duration_sec, duration);
            assert_eq!(piece.track, 0);
        }
        // The overlapping other-track clip also contains both times
        // but is later in slice order, so it is never the one cut.
        assert_eq!(clips[4], other_track);
    }

    #[test]
    fn split_clips_at_times_edges_outside_and_nonfinite_are_noops() {
        let mut clips = vec![labelled_clip(0, 0.0, 10.0, "clip")];
        let before = clips.clone();
        // Edges (0 after clamping -1), outside, and non-finite times
        // split nothing and leave the clip untouched.
        assert_eq!(
            split_clips_at_times(
                &mut clips,
                &[0.0, 10.0, -1.0, 99.0, f32::NAN, f32::INFINITY]
            ),
            0
        );
        assert_eq!(clips, before);
        assert_eq!(split_clips_at_times(&mut clips, &[]), 0);
        assert_eq!(clips, before);
        // A duplicated cut splits once (deduped; the repeat would
        // land exactly on the new boundary and split nothing).
        assert_eq!(split_clips_at_times(&mut clips, &[3.0, 3.0]), 1);
        assert_eq!(clips.len(), 2);
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 7.0);
        // Empty vec: nothing to cut.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(split_clips_at_times(&mut empty, &[5.0]), 0);
        assert!(empty.is_empty());
    }

    // --- T2541: linked-group split -------------------------------------------

    fn labelled_grouped(
        track: usize,
        start_sec: f32,
        duration_sec: f32,
        label: &str,
        group_id: &str,
    ) -> TimelineClip {
        let mut value = grouped_on(track, start_sec, duration_sec, group_id);
        value.label = label.to_owned();
        value
    }

    #[test]
    fn split_linked_at_splits_av_pair_at_same_offset_and_keeps_group() {
        // Linked A/V pair 0..10 on tracks 0/1, plus an ungrouped
        // neighbour also containing the cut, which must not split.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
            labelled_clip(2, 0.0, 10.0, "neighbour"),
        ];
        let neighbour = clips[2].clone();
        let rights = split_linked_at(&mut clips, 4.0, "av-1", &[]);
        // Video right piece lands at 1, audio's original index 1
        // shifted to 2 by the first insert, so its right piece is 3.
        assert_eq!(rights, vec![1, 3]);
        assert_eq!(clips.len(), 5);
        // Both members cut at the same absolute offset: 0..4 + 4..10.
        for left in [0usize, 2] {
            approx(clips[left].start_sec, 0.0);
            approx(clips[left].duration_sec, 4.0);
        }
        for right in [1usize, 3] {
            approx(clips[right].start_sec, 4.0);
            approx(clips[right].duration_sec, 6.0);
        }
        assert_eq!(clips[0].label, "video");
        assert_eq!(clips[1].label, "video (2)");
        assert_eq!(clips[2].label, "audio");
        assert_eq!(clips[3].label, "audio (2)");
        assert_eq!(clips[0].track, 0);
        assert_eq!(clips[3].track, 1);
        // group_id preserved on both pieces of both members.
        for index in [0usize, 1, 2, 3] {
            assert_eq!(clips[index].group_id.as_deref(), Some("av-1"));
        }
        assert_eq!(clips[4], neighbour);
    }

    #[test]
    fn split_linked_at_propagates_each_members_volume() {
        // T2737: each linked member's pieces keep *that member's*
        // gain (distinct levels prove the copy is per-parent, not a
        // shared/default value); the ungrouped neighbour is untouched.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1").with_volume(2.5),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1").with_volume(0.25),
            labelled_clip(2, 0.0, 10.0, "neighbour"),
        ];
        let rights = split_linked_at(&mut clips, 4.0, "av-1", &[]);
        assert_eq!(rights, vec![1, 3]);
        assert_eq!(clips.len(), 5);
        approx(clips[0].volume, 2.5);
        approx(clips[1].volume, 2.5);
        approx(clips[2].volume, 0.25);
        approx(clips[3].volume, 0.25);
        assert_eq!(clips[4].volume, 1.0, "neighbour untouched, at unity");
    }

    #[test]
    fn split_linked_at_splits_only_the_straddling_member() {
        // Video 0..10 straddles 4; its audio partner 20..30 does not.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 20.0, 10.0, "audio", "av-1"),
        ];
        let audio = clips[1].clone();
        let rights = split_linked_at(&mut clips, 4.0, "av-1", &[]);
        assert_eq!(rights, vec![1]);
        assert_eq!(clips.len(), 3);
        approx(clips[1].start_sec, 4.0);
        approx(clips[1].duration_sec, 6.0);
        assert_eq!(clips[1].group_id.as_deref(), Some("av-1"));
        assert_eq!(clips[2], audio);
        // Via the selected wrapper: anchor not straddling, partner
        // straddling -> only the partner splits.
        let mut clips = vec![
            labelled_grouped(0, 20.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let video = clips[0].clone();
        let rights = split_selected_linked(&mut clips, Some(0), 4.0, true, &[]);
        assert_eq!(rights, vec![2]);
        assert_eq!(clips[0], video);
        approx(clips[1].duration_sec, 4.0);
        approx(clips[2].start_sec, 4.0);
        approx(clips[2].duration_sec, 6.0);
    }

    #[test]
    fn split_selected_linked_off_or_ungrouped_is_the_single_split() {
        // Linked off: only the selected clip splits, partner whole.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let audio = clips[1].clone();
        let rights = split_selected_linked(&mut clips, Some(0), 4.0, false, &[]);
        assert_eq!(rights, vec![1]);
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[2], audio);
        // Linked on, ungrouped anchor: two `None`-group clips never
        // link, so only the anchor splits (single-split regression).
        let mut clips = vec![
            labelled_clip(0, 0.0, 10.0, "a"),
            labelled_clip(1, 0.0, 10.0, "b"),
        ];
        let b = clips[1].clone();
        let rights = split_selected_linked(&mut clips, Some(0), 4.0, true, &[]);
        assert_eq!(rights, vec![1]);
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[2], b);
        // Linked on, grouped anchor: both pieces split (wrapper
        // delegates to split_linked_at).
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let rights = split_selected_linked(&mut clips, Some(1), 4.0, true, &[]);
        assert_eq!(rights, vec![1, 3]);
        assert_eq!(clips.len(), 4);
    }

    #[test]
    fn split_linked_noops_leave_clips_untouched() {
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let before = clips.clone();
        // Empty / unknown group ids are never a group.
        assert!(split_linked_at(&mut clips, 4.0, "", &[]).is_empty());
        assert!(split_linked_at(&mut clips, 4.0, "nope", &[]).is_empty());
        // Edges, outside, negative (sanitizes to 0.0) and non-finite
        // cut times straddle nothing.
        for at_sec in [0.0, 10.0, -1.0, 99.0, f32::NAN, f32::INFINITY] {
            assert!(
                split_linked_at(&mut clips, at_sec, "av-1", &[]).is_empty(),
                "at {at_sec}"
            );
            assert!(
                split_selected_linked(&mut clips, Some(0), at_sec, true, &[]).is_empty(),
                "selected at {at_sec}"
            );
        }
        // No selection / stale selection.
        assert!(split_selected_linked(&mut clips, None, 4.0, true, &[]).is_empty());
        assert!(split_selected_linked(&mut clips, Some(9), 4.0, true, &[]).is_empty());
        assert_eq!(clips, before);
        // Empty vec.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(split_linked_at(&mut empty, 4.0, "av-1", &[]).is_empty());
        assert!(split_selected_linked(&mut empty, Some(0), 4.0, true, &[]).is_empty());
    }

    #[test]
    fn split_linked_locked_member_refused_per_existing_blade_semantics() {
        // Partner locked: the locked member is skipped untouched,
        // the unlocked member still splits.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let audio = clips[1].clone();
        let rights = split_linked_at(&mut clips, 4.0, "av-1", &[1]);
        assert_eq!(rights, vec![1]);
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[2], audio);
        // Selected wrapper, partner locked: same per-member refusal.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let audio = clips[1].clone();
        let rights = split_selected_linked(&mut clips, Some(0), 4.0, true, &[1]);
        assert_eq!(rights, vec![1]);
        assert_eq!(clips[2], audio);
        // Anchor locked: the whole op refuses (blade-on-locked-clip
        // semantics), even though the partner is unlocked.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 10.0, "video", "av-1"),
            labelled_grouped(1, 0.0, 10.0, "audio", "av-1"),
        ];
        let before = clips.clone();
        assert!(split_selected_linked(&mut clips, Some(0), 4.0, true, &[0]).is_empty());
        assert!(split_selected_linked(&mut clips, Some(0), 4.0, false, &[0]).is_empty());
        assert_eq!(clips, before);
    }

    // --- T2570: J/L split-edit extend to playhead ----------------------------

    #[test]
    fn split_edit_j_extends_outgoing_end_into_next_clip_region() {
        // a 0..4 | b 4..8 on track 0; playhead 6 is inside b. J lands the
        // outgoing end (and the rolled/fabricated incoming start) on 6:
        // b is split at 6, its 4..6 piece trimmed away, and the survivor
        // keeps b's label (web moveEdge identity) with no extra clip.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        assert_eq!(clips.len(), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 6.0);
        approx(clips[1].start_sec, 6.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[0].label, "a");
        assert_eq!(clips[1].label, "b");
        // Selected from the incoming side: b's left edge is its touching
        // cut edge, so J still extends a's end to the playhead.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(1),
            6.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        approx(clips[0].duration_sec, 6.0);
        approx(clips[1].start_sec, 6.0);
        approx(clips[1].duration_sec, 2.0);
    }

    #[test]
    fn split_edit_l_extends_incoming_start_into_previous_clip_region() {
        // a 0..4 | b 4..8; playhead 2 is inside a. L lands the incoming
        // start (and the outgoing end) on 2: a is split at 2 and its
        // 2..4 piece trimmed away, b's head extends back to 2.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(1),
            2.0,
            SplitEditDirection::L,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        assert_eq!(clips.len(), 2);
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 6.0);
        assert_eq!(clips[0].label, "a");
        assert_eq!(clips[1].label, "b");
        // Selected from the outgoing side, L still moves b's start to 2.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            2.0,
            SplitEditDirection::L,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 6.0);
    }

    #[test]
    fn split_edit_at_exact_edit_point_is_noop() {
        // Playhead exactly on the cut (4.0): both directions no-op, and
        // the clips are carried completely verbatim.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let before = clips.clone();
        assert_eq!(
            split_edit_extend_to(&mut clips, Some(0), 4.0, SplitEditDirection::J, true, &[]),
            SplitEditOutcome::NoOp
        );
        assert_eq!(
            split_edit_extend_to(&mut clips, Some(1), 4.0, SplitEditDirection::L, true, &[]),
            SplitEditOutcome::NoOp
        );
        assert_eq!(clips, before);
    }

    #[test]
    fn split_edit_locked_partner_refuses_atomically() {
        // Linked A/V outgoing pair (tracks 0/1, group av-1) ahead of the
        // next pair; the audio track is locked. The whole op must refuse
        // with the web locked message and mutate nothing — not even the
        // unlocked video side (stricter than split_linked_at's skip).
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio-b"),
        ];
        let before = clips.clone();
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            true,
            &[1],
        );
        assert_eq!(
            outcome,
            SplitEditOutcome::Refused(
                "Unlock the affected tracks before editing.".to_owned()
            )
        );
        assert_eq!(clips, before);
        // The selected clip's own track locked refuses the same way.
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            true,
            &[0],
        );
        assert_eq!(
            outcome,
            SplitEditOutcome::Refused(
                "Unlock the affected tracks before editing.".to_owned()
            )
        );
        assert_eq!(clips, before);
    }

    #[test]
    fn split_edit_linked_pair_both_extend_unlinked_single_does_not() {
        // Linked: selecting the video outgoing clip extends the cut on
        // BOTH tracks to 6 (web extendSelectedEdit("both") expansion).
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio-b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(
            outcome,
            SplitEditOutcome::Extended { indices: vec![0, 1, 2, 3] }
        );
        assert_eq!(clips.len(), 4);
        for index in [0usize, 1] {
            approx(clips[index].duration_sec, 6.0);
        }
        for index in [2usize, 3] {
            approx(clips[index].start_sec, 6.0);
            approx(clips[index].duration_sec, 2.0);
        }
        assert_eq!(clips[2].label, "video-b");
        assert_eq!(clips[3].label, "audio-b");

        // Unlinked (linked == false): only the selected clip's track
        // moves; its grouped partner and the partner's neighbour are
        // carried verbatim.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio-b"),
        ];
        let audio_a = clips[1].clone();
        let audio_b = clips[3].clone();
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            false,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 2] });
        approx(clips[0].duration_sec, 6.0);
        approx(clips[2].start_sec, 6.0);
        approx(clips[2].duration_sec, 2.0);
        assert_eq!(clips[1], audio_a);
        assert_eq!(clips[3], audio_b);

        // Ungrouped selected clip with linked on: still single-track —
        // two `None`-group clips never link.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
            labelled_clip(1, 0.0, 4.0, "x"),
            labelled_clip(1, 4.0, 4.0, "y"),
        ];
        let x = clips[2].clone();
        let y = clips[3].clone();
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            6.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        assert_eq!(clips[2], x);
        assert_eq!(clips[3], y);
    }

    #[test]
    fn split_edit_gap_extends_single_face_and_fabricates_across_gap() {
        // a 0..4, gap, b 6..10. Playhead in the gap: J extends only a's
        // end into the gap (web gap-wall behaviour); b is untouched.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 6.0, 4.0, "b"),
        ];
        let b = clips[1].clone();
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            5.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0] });
        approx(clips[0].duration_sec, 5.0);
        assert_eq!(clips[1], b);

        // Playhead inside b beyond the gap: J fabricates the cut at 8 in
        // b, trims b's intervening piece, and a's end rolls across the
        // gap to 8. Slice length and b's label are preserved.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 6.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            8.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        assert_eq!(clips.len(), 2);
        approx(clips[0].duration_sec, 8.0);
        approx(clips[1].start_sec, 8.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[1].label, "b");

        // L in the gap extends only b's head back into it.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 6.0, 4.0, "b"),
        ];
        let a = clips[0].clone();
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(1),
            5.0,
            SplitEditDirection::L,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![1] });
        assert_eq!(clips[0], a);
        approx(clips[1].start_sec, 5.0);
        approx(clips[1].duration_sec, 5.0);
    }

    #[test]
    fn split_edit_refusals_for_no_selection_stale_and_non_finite() {
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let before = clips.clone();
        assert_eq!(
            split_edit_extend_to(&mut clips, None, 6.0, SplitEditDirection::J, true, &[]),
            SplitEditOutcome::Refused("Select a clip to extend its edit.".to_owned())
        );
        assert_eq!(
            split_edit_extend_to(&mut clips, Some(9), 6.0, SplitEditDirection::L, true, &[]),
            SplitEditOutcome::Refused(
                "This timeline item is no longer available.".to_owned()
            )
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                split_edit_extend_to(
                    &mut clips,
                    Some(0),
                    bad,
                    SplitEditDirection::J,
                    true,
                    &[]
                ),
                SplitEditOutcome::Refused("The playhead position is invalid.".to_owned()),
                "at {bad}"
            );
        }
        assert_eq!(clips, before);
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert_eq!(
            split_edit_extend_to(&mut empty, Some(0), 6.0, SplitEditDirection::J, true, &[]),
            SplitEditOutcome::Refused(
                "This timeline item is no longer available.".to_owned()
            )
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn split_edit_adjacent_roll_away_from_neighbour_moves_both_faces() {
        // a 0..4 | b 4..8. J with the playhead inside a itself (2.0)
        // rolls the cut earlier: a shrinks to its end at 2 and b's head
        // extends back to 2 — both faces move, no split is fabricated.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(0),
            2.0,
            SplitEditDirection::J,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        assert_eq!(clips.len(), 2);
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 6.0);
        assert_eq!(clips[1].label, "b");

        // Mirror: L with the playhead inside b rolls the cut later.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        let outcome = split_edit_extend_to(
            &mut clips,
            Some(1),
            6.0,
            SplitEditDirection::L,
            true,
            &[],
        );
        assert_eq!(outcome, SplitEditOutcome::Extended { indices: vec![0, 1] });
        approx(clips[0].duration_sec, 6.0);
        approx(clips[1].start_sec, 6.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[1].label, "b");
    }

    // --- T3031: fixed-frame J/L split-edit cuts (Hybrid-A) -------------------

    fn split_edit_cut_av_fixture() -> Vec<TimelineClip> {
        // Linked outgoing A/V pair (tracks 0/1, group av-1) ahead of the
        // next pair at the 4s cut.
        vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio-b"),
        ]
    }

    #[test]
    fn split_edit_cut_l_moves_only_audio_twelve_frames_and_is_idempotent() {
        assert_eq!(DEFAULT_SPLIT_EDIT_FRAMES, 12);
        assert_eq!(MIN_SPLIT_EDIT_FRAMES, 1);
        assert_eq!(MAX_SPLIT_EDIT_FRAMES, 300);
        // L-cut @30fps: audio trails the 4s reference cut by 12f (0.4s)
        // to 4.4s; only the audio track moves (its adjacent neighbour
        // rolls), the video clips are verbatim. Playhead at 0 proves
        // the touching right edge wins even with the playhead far away.
        let mut clips = split_edit_cut_av_fixture();
        let video_a = clips[0].clone();
        let video_b = clips[2].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::L,
            12,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1, 3] });
        assert_eq!(clips.len(), 4, "slice length preserved");
        assert_eq!(clips[0], video_a, "reference never moves");
        assert_eq!(clips[2], video_b, "video neighbour never moves");
        approx(clips[1].start_sec, 0.0);
        approx(clips[1].duration_sec, 4.4);
        approx(clips[3].start_sec, 4.4);
        approx(clips[3].duration_sec, 3.6);
        assert_eq!(clips[1].label, "audio-a");
        assert_eq!(clips[3].label, "audio-b");

        // Idempotent: the offset re-measures from the reference edge,
        // so a repeat press at the target is a NoOp, verbatim clips.
        let after_cut = clips.clone();
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(0), 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::NoOp
        );
        assert_eq!(clips, after_cut);

        // Switching to J re-measures from the reference (4.0 - 0.4),
        // never accumulates from the L position (would land on 4.0).
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(0), 0.0, SplitEditCutKind::J, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::Cut { indices: vec![1, 3] }
        );
        approx(clips[1].duration_sec, 3.6);
        approx(clips[3].start_sec, 3.6);
        approx(clips[3].duration_sec, 4.4);
        let after_j = clips.clone();
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(0), 0.0, SplitEditCutKind::J, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::NoOp
        );
        assert_eq!(clips, after_j);
    }

    #[test]
    fn split_edit_cut_j_from_audio_selection_and_incoming_side() {
        // Selected from the audio side: the same outgoing cut moves.
        // J-cut: audio leads the next clip's head — the audio cut sits
        // 12f before the 4s reference cut, at 3.6s.
        let mut clips = split_edit_cut_av_fixture();
        let video_a = clips[0].clone();
        let video_b = clips[2].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(1),
            1.0,
            SplitEditCutKind::J,
            12,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1, 3] });
        assert_eq!(clips[0], video_a);
        assert_eq!(clips[2], video_b);
        approx(clips[1].duration_sec, 3.6);
        approx(clips[3].start_sec, 3.6);
        approx(clips[3].duration_sec, 4.4);

        // Incoming side: the linked pair is the *next* clips (group
        // av-2 at 4..8 on both tracks); the touching left edge is the
        // cut edge, so J targets reference start 4.0 - 0.4 = 3.6 and
        // the previous audio clip rolls back with it.
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "video-a"),
            labelled_clip(1, 0.0, 4.0, "audio-a"),
            labelled_grouped(0, 4.0, 4.0, "video-b", "av-2"),
            labelled_grouped(1, 4.0, 4.0, "audio-b", "av-2"),
        ];
        let video_a = clips[0].clone();
        let video_b = clips[2].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(2),
            7.0,
            SplitEditCutKind::J,
            12,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1, 3] });
        assert_eq!(clips[0], video_a, "reference side never moves");
        assert_eq!(clips[2], video_b);
        approx(clips[1].duration_sec, 3.6);
        approx(clips[3].start_sec, 3.6);
        approx(clips[3].duration_sec, 4.4);
    }

    #[test]
    fn split_edit_cut_refusals_linked_mandatory_and_atomic_locks() {
        let mut clips = split_edit_cut_av_fixture();
        let before = clips.clone();
        // No selection / stale selection: web-verbatim, untouched.
        assert_eq!(
            split_edit_cut_offset(&mut clips, None, 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::Refused("Select a clip at the cut first.".to_owned())
        );
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(9), 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::Refused("This timeline item is no longer available.".to_owned())
        );
        // Ungrouped selection (video-b): no linked audio partner.
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(2), 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::Refused(
                "A split edit needs linked video and audio clips. Separate the audio first."
                    .to_owned()
            )
        );
        assert_eq!(clips, before);

        // Audio-only group: moving members exist but no reference.
        let mut audio_only = vec![labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1")];
        assert_eq!(
            split_edit_cut_offset(&mut audio_only, Some(0), 0.0, SplitEditCutKind::J, 12, 30.0, &[1], &[]),
            SplitEditCutOutcome::Refused(
                "A split edit needs linked video and audio clips. Separate the audio first."
                    .to_owned()
            )
        );

        // Locked audio track: atomic refusal, clips verbatim.
        let mut clips = split_edit_cut_av_fixture();
        let before = clips.clone();
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(0), 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[1]),
            SplitEditCutOutcome::Refused("Unlock the affected tracks before editing.".to_owned())
        );
        assert_eq!(clips, before, "locked refusal mutates nothing");
        // A locked *reference* (video) track does not refuse: the
        // reference never moves, so nothing writes to that track.
        assert_eq!(
            split_edit_cut_offset(&mut clips, Some(0), 0.0, SplitEditCutKind::L, 12, 30.0, &[1], &[0]),
            SplitEditCutOutcome::Cut { indices: vec![1, 3] }
        );
        approx(clips[1].duration_sec, 4.4);
    }

    #[test]
    fn split_edit_cut_gap_clamps_at_wall_without_fabricating() {
        // Right edge across a gap: audio-a 0..4, gap, audio-b 6..10.
        // A 90f L-cut would target 7.0 — inside audio-b — but the cut
        // clamps at the gap wall (audio-b's start, 6.0); the neighbour
        // is never split or trimmed (no D3-style fabrication here).
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 6.0, 4.0, "audio-b"),
        ];
        let audio_b = clips[3].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::L,
            90,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1] });
        assert_eq!(clips.len(), 4);
        approx(clips[1].duration_sec, 6.0);
        assert_eq!(clips[3], audio_b, "gap neighbour untouched");

        // Within the gap the single face extends freely to the target
        // and the neighbour still does not move.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 6.0, 4.0, "audio-b"),
        ];
        let audio_b = clips[3].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::L,
            12,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1] });
        approx(clips[1].duration_sec, 4.4);
        assert_eq!(clips[3], audio_b);

        // Left edge across a gap (mirror): audio-a 0..2, gap,
        // audio-b 6..10 grouped with video-b 4..8. A 90f J-cut would
        // target 1.0; it clamps at the wall (audio-a's end, 2.0).
        let mut clips = vec![
            labelled_clip(0, 0.0, 4.0, "video-a"),
            labelled_clip(1, 0.0, 2.0, "audio-a"),
            labelled_grouped(0, 4.0, 4.0, "video-b", "av-2"),
            labelled_grouped(1, 6.0, 4.0, "audio-b", "av-2"),
        ];
        let audio_a = clips[1].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(2),
            7.0,
            SplitEditCutKind::J,
            90,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![3] });
        approx(clips[3].start_sec, 2.0);
        approx(clips[3].duration_sec, 8.0);
        assert_eq!(clips[1], audio_a, "gap neighbour untouched");
    }

    #[test]
    fn split_edit_cut_min_duration_floor_off_grid_and_fps_fallback() {
        // Minimum-length floor: the audio member is only 0.2s long
        // (3.8..4.0); a J-cut target of 3.6 would invert it, so the
        // face clamps to start + floor (0.1s) and the neighbour rolls
        // to the same clamped cut.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 3.8, 0.2, "audio-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio-b"),
        ];
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::J,
            12,
            30.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1, 3] });
        approx(clips[1].duration_sec, 0.1);
        approx(clips[3].start_sec, 3.9);
        approx(clips[3].duration_sec, 4.1);

        // Off-grid exactness: 12f @25fps is 0.48s — the audio cut
        // lands exactly there, never snapped to a frame boundary of
        // the source clips.
        let mut clips = split_edit_cut_av_fixture();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::L,
            12,
            25.0,
            &[1],
            &[],
        );
        assert_eq!(outcome, SplitEditCutOutcome::Cut { indices: vec![1, 3] });
        approx(clips[1].duration_sec, 4.48);
        approx(clips[3].start_sec, 4.48);

        // Frame-rate fallback: non-finite / non-positive rates read as
        // 30fps (web `frameRateOf`), giving the same 0.4s offset.
        for bad_rate in [0.0, -30.0, f64::NAN, f64::INFINITY] {
            let mut clips = split_edit_cut_av_fixture();
            let outcome = split_edit_cut_offset(
                &mut clips,
                Some(0),
                0.0,
                SplitEditCutKind::L,
                12,
                bad_rate,
                &[1],
                &[],
            );
            assert_eq!(
                outcome,
                SplitEditCutOutcome::Cut { indices: vec![1, 3] },
                "rate {bad_rate}"
            );
            approx(clips[1].duration_sec, 4.4);
        }
    }

    #[test]
    fn split_edit_cut_multiple_audio_members_all_move_reference_never_moves() {
        // Two audio tracks (1 and 2) grouped with the video reference:
        // every audio member's same-named edge moves to the target and
        // every adjacent audio neighbour rolls; the reference pair is
        // carried verbatim.
        let mut clips = vec![
            labelled_grouped(0, 0.0, 4.0, "video-a", "av-1"),
            labelled_grouped(1, 0.0, 4.0, "audio1-a", "av-1"),
            labelled_grouped(2, 0.0, 4.0, "audio2-a", "av-1"),
            labelled_clip(0, 4.0, 4.0, "video-b"),
            labelled_clip(1, 4.0, 4.0, "audio1-b"),
            labelled_clip(2, 4.0, 4.0, "audio2-b"),
        ];
        let video_a = clips[0].clone();
        let video_b = clips[3].clone();
        let outcome = split_edit_cut_offset(
            &mut clips,
            Some(0),
            0.0,
            SplitEditCutKind::L,
            12,
            30.0,
            &[1, 2],
            &[],
        );
        assert_eq!(
            outcome,
            SplitEditCutOutcome::Cut { indices: vec![1, 2, 4, 5] }
        );
        assert_eq!(clips[0], video_a, "reference never moves");
        assert_eq!(clips[3], video_b, "reference neighbour never moves");
        for index in [1usize, 2] {
            approx(clips[index].duration_sec, 4.4);
        }
        for index in [4usize, 5] {
            approx(clips[index].start_sec, 4.4);
            approx(clips[index].duration_sec, 3.6);
        }
    }

    #[test]
    fn split_edit_extend_direction_for_uses_nearest_edge_ties_right() {
        // T3031: web `chooseNudgeEdge` on the selected clip — the edge
        // nearest the playhead wins, ties to the right edge. No
        // touching-edge preference here (that is `pickCutEdge`, used
        // inside the ops themselves).
        let clips = vec![
            labelled_clip(0, 0.0, 4.0, "a"),
            labelled_clip(0, 4.0, 4.0, "b"),
        ];
        // Playhead in the second clip: right (outgoing/J) — including
        // the equidistant tie on b at 6.0.
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(1), 6.0),
            Some(SplitEditDirection::J)
        );
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(0), 6.0),
            Some(SplitEditDirection::J)
        );
        // Playhead nearer b's start: left (incoming/L).
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(1), 2.0),
            Some(SplitEditDirection::L)
        );
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(0), 0.0),
            Some(SplitEditDirection::L)
        );
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(0), 2.0),
            Some(SplitEditDirection::J),
            "equidistant on a ties to the right edge"
        );
        // No/stale selection and non-finite targets have no direction.
        assert_eq!(split_edit_extend_direction_for(&clips, None, 6.0), None);
        assert_eq!(split_edit_extend_direction_for(&clips, Some(9), 6.0), None);
        assert_eq!(
            split_edit_extend_direction_for(&clips, Some(0), f64::NAN),
            None
        );
    }
}
